use crate::app_dialog;
use crate::shell::Shell;
use fp_app::api::{DialogButton, DialogKind, DialogResult, DialogSpec};
use fp_app::config::AppConfig;
use fp_app::win::WinReadinessCheck;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::*;

const POLL: usize = 0x5050;
const DIALOG: u64 = 1;

struct CheckWindow {
    shell: Rc<Shell>,
    check: Arc<WinReadinessCheck>,
    worker: RefCell<Option<JoinHandle<Option<String>>>>,
}

fn button(id: &str, label: &str) -> DialogButton {
    DialogButton {
        id: id.into(),
        label: label.into(),
        enabled: true,
    }
}

fn spec(body: String, complete: bool) -> DialogSpec {
    DialogSpec {
        kind: DialogKind::DeviceCheck,
        title: "FairPlay — Check this PC".into(),
        body,
        buttons: if complete {
            vec![
                button("again", "Check again"),
                button("copy", "Copy report"),
                button("close", "Close"),
            ]
        } else {
            vec![button("close", "Close")]
        },
        default_button: Some("close".into()),
        input: None,
        checks: Vec::new(),
        countdown_seconds: None,
    }
}

impl CheckWindow {
    fn show(self: &Rc<Self>, body: String, complete: bool) -> bool {
        let weak = Rc::downgrade(self);
        let then = Rc::new(move |result: DialogResult| {
            if let Some(window) = weak.upgrade() {
                if result.button.as_deref() == Some("again") {
                    window.start();
                } else {
                    window.check.cancel();
                    unsafe {
                        PostQuitMessage(0);
                    }
                }
            }
        });
        if let Err(error) =
            app_dialog::show_standalone(&self.shell, DIALOG, spec(body, complete), then)
        {
            eprintln!("The device check window could not open: {error}");
            self.check.cancel();
            unsafe {
                PostQuitMessage(1);
            }
            return false;
        }
        true
    }

    fn start(self: &Rc<Self>) {
        if self.worker.borrow().is_some() {
            return;
        }
        if !self.show(
            "Checking this PC… The separate exam screen check can take up to a minute.".into(),
            false,
        ) {
            return;
        }
        let check = self.check.clone();
        match std::thread::Builder::new()
            .name("fairplay-device-check".into())
            .spawn(move || check.run())
        {
            Ok(worker) => *self.worker.borrow_mut() = Some(worker),
            Err(error) => {
                self.show(
                    format!("[fail] The check could not start.\r\n{error}"),
                    true,
                );
            }
        }
    }

    fn poll(self: &Rc<Self>) {
        if self
            .worker
            .borrow()
            .as_ref()
            .is_none_or(|worker| !worker.is_finished())
        {
            return;
        }
        let worker = self.worker.borrow_mut().take().expect("finished worker");
        let body = match worker.join() {
            Ok(Some(body)) => body,
            Ok(None) => return,
            Err(_) => "[fail] The check itself failed. Run the check again.".into(),
        };
        self.show(body, true);
    }

    fn shutdown(&self) {
        self.check.cancel();
        app_dialog::close(DIALOG);
        if let Some(worker) = self.worker.borrow_mut().take() {
            let deadline = Instant::now() + Duration::from_secs(4);
            while !worker.is_finished() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(20));
            }
            if worker.is_finished() {
                let _ = worker.join();
            }
        }
        self.shell.close_everything();
        unsafe {
            let _ = KillTimer(Some(self.shell.hwnd), POLL);
            let _ = DestroyWindow(self.shell.hwnd);
        }
    }
}

pub(crate) fn run(config: Arc<AppConfig>) -> i32 {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let shell = match Shell::native_owner(crate::prod::make_brain()) {
        Ok(shell) => shell,
        Err(error) => {
            eprintln!("The device check window could not open: {error}");
            return 1;
        }
    };
    let check = match WinReadinessCheck::new(config) {
        Ok(check) => Arc::new(check),
        Err(error) => {
            eprintln!("The device check could not start: {error}");
            unsafe {
                let _ = DestroyWindow(shell.hwnd);
            }
            return 1;
        }
    };
    let window = Rc::new(CheckWindow {
        shell,
        check,
        worker: RefCell::new(None),
    });
    if unsafe { SetTimer(Some(window.shell.hwnd), POLL, 100, None) } == 0 {
        window.shutdown();
        return 1;
    }
    window.start();
    let mut message = MSG::default();
    let code = loop {
        let status = unsafe { GetMessageW(&mut message, None, 0, 0).0 };
        if status == -1 {
            break 1;
        }
        if status == 0 {
            break message.wParam.0 as i32;
        }
        if message.message == WM_TIMER
            && message.hwnd == window.shell.hwnd
            && message.wParam.0 == POLL
        {
            window.poll();
            continue;
        }
        if app_dialog::pre_translate(&message) {
            continue;
        }
        unsafe {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    };
    window.shutdown();
    code
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    #[test]
    fn failed_window_creation_does_not_launch_a_device_check() {
        let config = Arc::new(
            AppConfig::development(|key| match key {
                "FAIRPLAY_SERVER" => Some("http://127.0.0.1:1".into()),
                "FAIRPLAY_APP_KEY" => Some("device-check-local-test-0123456789".into()),
                _ => None,
            })
            .unwrap(),
        );
        let check = Arc::new(
            WinReadinessCheck::with_screen_probe(config, |_| {
                panic!("failed window must not start the screen probe")
            })
            .unwrap(),
        );
        let shell = Shell::native_owner(crate::prod::make_brain()).unwrap();
        unsafe {
            DestroyWindow(shell.hwnd).unwrap();
            let mut message = MSG::default();
            while PeekMessageW(&mut message, None, WM_QUIT, WM_QUIT, PM_REMOVE).as_bool() {}
        }
        let window = Rc::new(CheckWindow {
            shell,
            check,
            worker: RefCell::new(None),
        });
        window.start();
        assert!(window.worker.borrow().is_none());
        assert!(app_dialog::test_report(DIALOG).is_none());
        unsafe {
            let mut message = MSG::default();
            assert!(PeekMessageW(&mut message, None, WM_QUIT, WM_QUIT, PM_REMOVE).as_bool());
            assert_eq!(message.wParam.0, 1);
        }
    }

    #[test]
    fn standalone_native_window_checks_rechecks_and_closes_without_an_application_host() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        let config = Arc::new(
            AppConfig::development(|key| match key {
                "FAIRPLAY_SERVER" => Some(address.clone()),
                "FAIRPLAY_APP_KEY" => Some("device-check-local-test-0123456789".into()),
                _ => None,
            })
            .unwrap(),
        );
        let stop = Arc::new(AtomicBool::new(false));
        let requests = Arc::new(AtomicUsize::new(0));
        let server_stop = stop.clone();
        let server_requests = requests.clone();
        let seen = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let server_seen = seen.clone();
        let server = std::thread::spawn(move || {
            while !server_stop.load(Ordering::Acquire) {
                if let Ok((mut connection, _)) = listener.accept() {
                    connection.set_nonblocking(false).unwrap();
                    connection
                        .set_read_timeout(Some(Duration::from_secs(1)))
                        .unwrap();
                    let mut request = [0; 2048];
                    let read = connection.read(&mut request).unwrap_or(0);
                    let first_line = String::from_utf8_lossy(&request[..read])
                        .lines()
                        .next()
                        .unwrap_or_default()
                        .to_owned();
                    server_seen.lock().unwrap().push(first_line.clone());
                    assert!(
                        first_line.starts_with("GET /api/health "),
                        "unexpected request {first_line:?}"
                    );
                    server_requests.fetch_add(1, Ordering::AcqRel);
                    let body = "{\"min_app_version\":\"99.0.0\"}";
                    let reply = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    connection.write_all(reply.as_bytes()).unwrap();
                } else {
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
        });
        let shell = Shell::native_owner(crate::prod::make_brain()).unwrap();
        let check = Arc::new(
            WinReadinessCheck::with_screen_probe(config, |_| {
                Some((
                    false,
                    "Synthetic screen probe for the native check-window fixture".into(),
                ))
            })
            .unwrap(),
        );
        let window = Rc::new(CheckWindow {
            shell,
            check,
            worker: RefCell::new(None),
        });
        for attempt in 0..2 {
            if attempt == 0 {
                window.start();
            } else {
                app_dialog::test_answer(DIALOG, "again");
            }
            let first = app_dialog::test_report(DIALOG).expect("a check dialog is open");
            assert!(
                first.body.starts_with("Checking this PC"),
                "attempt {attempt}: {}",
                first.body
            );
            let until = Instant::now() + Duration::from_secs(60);
            while window.worker.borrow().is_some() && Instant::now() < until {
                window.poll();
                let mut message = MSG::default();
                unsafe {
                    while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                        let _ = TranslateMessage(&message);
                        DispatchMessageW(&message);
                    }
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            assert!(
                window.worker.borrow().is_none(),
                "attempt {attempt}: the check did not finish in 60 s; requests seen: {:?}",
                seen.lock()
            );
            let report = app_dialog::test_report(DIALOG).unwrap();
            assert!(
                report.body.contains("Exam server reachable"),
                "{}",
                report.body
            );
            assert!(report.body.contains("[fail] FairPlay"));
            assert!(report.buttons.iter().any(|button| button.id == "copy"));
        }
        app_dialog::test_answer(DIALOG, "close");
        assert!(app_dialog::test_report(DIALOG).is_none());
        window.shutdown();
        stop.store(true, Ordering::Release);
        server
            .join()
            .unwrap_or_else(|_| panic!("server thread failed; requests seen: {:?}", seen.lock()));
        assert_eq!(
            requests.load(Ordering::Acquire),
            2,
            "requests seen: {:?}",
            seen.lock().unwrap()
        );
    }
}
