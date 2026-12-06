use crate::gui::{child, get_text, set_text};
use crate::shell::{Shell, current};
use fp_app::api::{DialogKind, DialogResult, DialogSpec, Event};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Controls::{
    ICC_PROGRESS_CLASS, INITCOMMONCONTROLSEX, InitCommonControlsEx, PBM_SETMARQUEE, PBM_SETPOS,
    PBM_SETRANGE32, PBS_MARQUEE,
};
use windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, Result, w};

const CLASS: windows::core::PCWSTR = w!("FairPlayApplicationDialog");
const BUTTON_BASE: u16 = 2000;
const EM_LIMITTEXT: u32 = 0x00C5;
const EM_SETSEL: u32 = 0x00B1;
const COUNTDOWN_TIMER: usize = 1;

thread_local! {
    static DIALOGS: RefCell<Vec<Rc<AppDialog>>> = const { RefCell::new(Vec::new()) };
    static MENU: Cell<Option<u64>> = const { Cell::new(None) };
}

struct PendingWindow(HWND);

impl Drop for PendingWindow {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.0);
        }
    }
}

struct AppDialog {
    id: u64,
    hwnd: HWND,
    owner: HWND,
    spec: DialogSpec,
    body: HWND,
    input: Option<HWND>,
    checks: Vec<(String, HWND)>,
    countdown: Option<HWND>,
    progress: Option<HWND>,
    opened: Instant,
    then: Option<Rc<dyn Fn(DialogResult)>>,
}

pub fn show(shell: &Rc<Shell>, id: u64, spec: DialogSpec) -> Result<()> {
    show_with_callback(shell, id, spec, None)
}

pub(crate) fn show_standalone(
    shell: &Rc<Shell>,
    id: u64,
    spec: DialogSpec,
    then: Rc<dyn Fn(DialogResult)>,
) -> Result<()> {
    show_with_callback(shell, id, spec, Some(then))
}

fn show_with_callback(
    shell: &Rc<Shell>,
    id: u64,
    spec: DialogSpec,
    then: Option<Rc<dyn Fn(DialogResult)>>,
) -> Result<()> {
    if spec.buttons.is_empty() || spec.buttons.len() > 12 || spec.checks.len() > 24 {
        return Err(windows::core::Error::from(
            windows::Win32::Foundation::E_INVALIDARG,
        ));
    }
    close(id);
    unsafe {
        let class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: shell.instance(),
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            hbrBackground: windows::Win32::Graphics::Gdi::HBRUSH(
                (windows::Win32::Graphics::Gdi::COLOR_WINDOW.0 as usize + 1) as *mut _,
            ),
            lpszClassName: CLASS,
            ..Default::default()
        };
        RegisterClassW(&class);
        let report = spec.kind == DialogKind::DeviceCheck;
        let body_height = if report { 360 } else { 150 };
        let height = if report { 510 } else { 300 }
            + i32::try_from(spec.checks.len()).unwrap_or(0).min(24) * 28
            + if spec.input.is_some() { 60 } else { 0 }
            + if spec.kind == DialogKind::UpdateDownload {
                32
            } else {
                0
            };
        let hwnd = CreateWindowExW(
            WS_EX_DLGMODALFRAME
                | if then.is_some() {
                    WS_EX_APPWINDOW
                } else {
                    WINDOW_EX_STYLE::default()
                },
            CLASS,
            &HSTRING::from(&spec.title),
            WS_POPUP | WS_CAPTION | WS_SYSMENU,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            620,
            height,
            Some(shell.hwnd),
            None,
            Some(shell.instance()),
            None,
        )?;
        let pending_window = PendingWindow(hwnd);
        let font = shell.font();
        let body = child(
            hwnd,
            shell.instance(),
            w!("EDIT"),
            &spec.body,
            WS_VISIBLE
                | WS_TABSTOP
                | WS_VSCROLL
                | WINDOW_STYLE((ES_MULTILINE | ES_READONLY | ES_AUTOVSCROLL) as u32),
            WINDOW_EX_STYLE::default(),
            0,
            font,
        )?;
        SetWindowPos(body, None, 20, 20, 570, body_height, SWP_NOZORDER)?;
        let mut y = body_height + 30;
        let input = if let Some(input) = &spec.input {
            let label = child(
                hwnd,
                shell.instance(),
                w!("STATIC"),
                &input.label,
                WS_VISIBLE,
                WINDOW_EX_STYLE::default(),
                0,
                font,
            )?;
            SetWindowPos(label, None, 20, y, 570, 20, SWP_NOZORDER)?;
            y += 22;
            let style = WS_VISIBLE
                | WS_TABSTOP
                | WINDOW_STYLE(
                    ES_AUTOHSCROLL as u32 | if input.secret { ES_PASSWORD as u32 } else { 0 },
                );
            let edit = child(
                hwnd,
                shell.instance(),
                w!("EDIT"),
                "",
                style,
                WS_EX_CLIENTEDGE,
                100,
                font,
            )?;
            SetWindowPos(edit, None, 20, y, 570, 28, SWP_NOZORDER)?;
            SendMessageW(
                edit,
                EM_LIMITTEXT,
                Some(WPARAM(input.max_len.min(4096))),
                None,
            );
            y += 38;
            Some(edit)
        } else {
            None
        };
        let mut checks = Vec::new();
        for (index, check) in spec.checks.iter().take(24).enumerate() {
            let control = child(
                hwnd,
                shell.instance(),
                w!("BUTTON"),
                &check.label,
                WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_AUTOCHECKBOX as u32),
                WINDOW_EX_STYLE::default(),
                3000 + index as u16,
                font,
            )?;
            SetWindowPos(control, None, 20, y, 570, 24, SWP_NOZORDER)?;
            SendMessageW(
                control,
                BM_SETCHECK,
                Some(WPARAM(usize::from(check.checked))),
                None,
            );
            checks.push((check.id.clone(), control));
            y += 28;
        }
        let countdown = if let Some(seconds) = spec.countdown_seconds {
            let control = child(
                hwnd,
                shell.instance(),
                w!("STATIC"),
                &countdown_text(seconds, Duration::ZERO),
                WS_VISIBLE,
                WINDOW_EX_STYLE::default(),
                0,
                font,
            )?;
            SetWindowPos(control, None, 20, y, 570, 24, SWP_NOZORDER)?;
            y += 28;
            Some(control)
        } else {
            None
        };
        let progress = if spec.kind == DialogKind::UpdateDownload {
            if !InitCommonControlsEx(&INITCOMMONCONTROLSEX {
                dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
                dwICC: ICC_PROGRESS_CLASS,
            })
            .as_bool()
            {
                return Err(windows::core::Error::from(
                    windows::Win32::Foundation::E_FAIL,
                ));
            }
            let control = child(
                hwnd,
                shell.instance(),
                w!("msctls_progress32"),
                "",
                WS_VISIBLE | WINDOW_STYLE(PBS_MARQUEE),
                WINDOW_EX_STYLE::default(),
                0,
                font,
            )?;
            SetWindowPos(control, None, 20, y, 570, 20, SWP_NOZORDER)?;
            SendMessageW(control, PBM_SETRANGE32, Some(WPARAM(0)), Some(LPARAM(1000)));
            SendMessageW(control, PBM_SETMARQUEE, Some(WPARAM(1)), Some(LPARAM(40)));
            y += 32;
            Some(control)
        } else {
            None
        };
        for (index, button) in spec.buttons.iter().take(12).enumerate() {
            let style = if spec.default_button.as_deref() == Some(&button.id) {
                BS_DEFPUSHBUTTON
            } else {
                BS_PUSHBUTTON
            };
            let control = child(
                hwnd,
                shell.instance(),
                w!("BUTTON"),
                &button.label,
                WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(style as u32),
                WINDOW_EX_STYLE::default(),
                BUTTON_BASE + index as u16,
                font,
            )?;
            let width = (570 / spec.buttons.len().clamp(1, 12) as i32).max(40);
            SetWindowPos(
                control,
                None,
                20 + index as i32 * width,
                y + 12,
                width - 8,
                32,
                SWP_NOZORDER,
            )?;
            let _ = EnableWindow(control, button.enabled);
        }
        let dialog = Rc::new(AppDialog {
            id,
            hwnd,
            owner: shell.hwnd,
            spec,
            body,
            input,
            checks,
            countdown,
            progress,
            opened: Instant::now(),
            then,
        });
        DIALOGS.with(|dialogs| dialogs.borrow_mut().push(dialog));
        std::mem::forget(pending_window);
        if countdown.is_some() {
            SetTimer(Some(hwnd), COUNTDOWN_TIMER, 200, None);
        }
        let _ = EnableWindow(shell.hwnd, false);
        let _ = ShowWindow(hwnd, SW_SHOW);
    }
    Ok(())
}

pub(crate) fn menu(
    shell: &Rc<Shell>,
    id: u64,
    title: &str,
    items: &[fp_app::api::DialogButton],
) -> Option<String> {
    if items.is_empty() || items.len() > 64 || MENU.with(|menu| menu.get().is_some()) {
        return None;
    }
    struct Menu(HMENU);
    impl Drop for Menu {
        fn drop(&mut self) {
            unsafe {
                let _ = DestroyMenu(self.0);
            }
            MENU.with(|menu| menu.set(None));
        }
    }
    unsafe {
        let menu = Menu(CreatePopupMenu().ok()?);
        let label = |value: &str| {
            value
                .chars()
                .filter(|ch| !ch.is_control())
                .take(200)
                .collect::<String>()
                .replace('&', "&&")
        };
        AppendMenuW(
            menu.0,
            MF_STRING | MF_DISABLED,
            0,
            &HSTRING::from(label(title)),
        )
        .ok()?;
        AppendMenuW(menu.0, MF_SEPARATOR, 0, None).ok()?;
        for (index, item) in items.iter().enumerate() {
            AppendMenuW(
                menu.0,
                MF_STRING
                    | if item.enabled {
                        MF_ENABLED
                    } else {
                        MF_DISABLED
                    },
                index + 1,
                &HSTRING::from(label(&item.label)),
            )
            .ok()?;
        }
        let mut point = windows::Win32::Foundation::POINT::default();
        GetCursorPos(&mut point).ok()?;
        MENU.with(|menu| menu.set(Some(id)));
        let selected = TrackPopupMenu(
            menu.0,
            TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
            point.x,
            point.y,
            None,
            shell.hwnd,
            None,
        )
        .0;
        if selected <= 0 {
            return None;
        }
        items
            .get(selected as usize - 1)
            .filter(|item| item.enabled)
            .map(|item| item.id.clone())
    }
}

pub(crate) fn update_download_progress(id: u64, downloaded: u64, total: u64) {
    DIALOGS.with(|dialogs| {
        if let Some(dialog) = dialogs
            .borrow()
            .iter()
            .find(|dialog| dialog.id == id && dialog.spec.kind == DialogKind::UpdateDownload)
        {
            if let Some(control) = dialog.progress {
                unsafe {
                    let style = GetWindowLongW(control, GWL_STYLE);
                    if total == 0 {
                        SetWindowLongW(control, GWL_STYLE, style | PBS_MARQUEE as i32);
                        SendMessageW(control, PBM_SETMARQUEE, Some(WPARAM(1)), Some(LPARAM(40)));
                    } else {
                        SendMessageW(control, PBM_SETMARQUEE, Some(WPARAM(0)), None);
                        SetWindowLongW(control, GWL_STYLE, style & !(PBS_MARQUEE as i32));
                        let position =
                            (u128::from(downloaded.min(total)) * 1000 / u128::from(total)) as usize;
                        SendMessageW(control, PBM_SETPOS, Some(WPARAM(position)), None);
                    }
                }
            }
            let progress = if total == 0 {
                format!("Downloaded {} KiB", downloaded / 1024)
            } else {
                let downloaded = downloaded.min(total);
                let percent = u128::from(downloaded) * 100 / u128::from(total);
                format!(
                    "{percent}% — {} of {} KiB",
                    downloaded / 1024,
                    total.div_ceil(1024)
                )
            };
            set_text(
                dialog.body,
                &format!("{}\r\n\r\n{progress}", dialog.spec.body),
            );
        }
    });
}

pub fn close(id: u64) {
    if MENU.with(|menu| menu.get() == Some(id)) {
        unsafe {
            let _ = EndMenu();
        }
    }
    let removed = DIALOGS.with(|dialogs| {
        let mut dialogs = dialogs.borrow_mut();
        dialogs
            .iter()
            .position(|d| d.id == id)
            .map(|index| dialogs.remove(index))
    });
    if let Some(dialog) = removed {
        unsafe {
            let another = DIALOGS.with(|dialogs| {
                dialogs
                    .borrow()
                    .iter()
                    .any(|other| other.owner == dialog.owner)
            });
            let _ = EnableWindow(dialog.owner, !another);
            let _ = KillTimer(Some(dialog.hwnd), COUNTDOWN_TIMER);
            let _ = DestroyWindow(dialog.hwnd);
        }
    }
}

pub fn close_device_checks() {
    let dialogs: Vec<_> = DIALOGS.with(|dialogs| {
        dialogs
            .borrow()
            .iter()
            .filter(|dialog| dialog.spec.kind == DialogKind::DeviceCheck)
            .cloned()
            .collect()
    });
    for dialog in dialogs {
        answer(&dialog, None);
    }
}

pub fn close_all() {
    if MENU.with(|menu| menu.get().is_some()) {
        unsafe {
            let _ = EndMenu();
        }
    }
    let ids: Vec<_> = DIALOGS.with(|dialogs| dialogs.borrow().iter().map(|d| d.id).collect());
    for id in ids {
        close(id);
    }
}

fn answer(dialog: &AppDialog, button: Option<String>) {
    if dialog.spec.kind == DialogKind::DeviceCheck && button.as_deref() == Some("copy") {
        unsafe {
            SendMessageW(dialog.body, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
            SendMessageW(dialog.body, WM_COPY, None, None);
            SendMessageW(
                dialog.body,
                EM_SETSEL,
                Some(WPARAM(usize::MAX)),
                Some(LPARAM(-1)),
            );
        }
        return;
    }
    let result = collect_result(dialog, button);
    close(dialog.id);
    if let Some(then) = &dialog.then {
        then(result);
    } else if let Some(shell) = current() {
        shell.application_event(Event::DialogResult {
            id: dialog.id,
            result,
        });
    }
}

fn collect_result(dialog: &AppDialog, button: Option<String>) -> DialogResult {
    DialogResult {
        button,
        text: dialog.input.map(get_text),
        checked: dialog
            .checks
            .iter()
            .filter_map(|(id, hwnd)| unsafe {
                (SendMessageW(*hwnd, BM_GETCHECK, None, None).0 == 1).then(|| id.clone())
            })
            .collect(),
    }
}

fn countdown_text(seconds: u32, elapsed: Duration) -> String {
    let remaining = Duration::from_secs(seconds.into()).saturating_sub(elapsed);
    let seconds = remaining.as_secs() + u64::from(remaining.subsec_nanos() != 0);
    let unit = if seconds == 1 { "second" } else { "seconds" };
    format!("{seconds} {unit} remaining")
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let dialog = DIALOGS.with(|dialogs| dialogs.borrow().iter().find(|d| d.hwnd == hwnd).cloned());
    if let Some(dialog) = dialog {
        match message {
            WM_TIMER if wparam.0 == COUNTDOWN_TIMER => {
                if let (Some(control), Some(seconds)) =
                    (dialog.countdown, dialog.spec.countdown_seconds)
                {
                    set_text(control, &countdown_text(seconds, dialog.opened.elapsed()));
                }
                return LRESULT(0);
            }
            WM_CLOSE => {
                answer(&dialog, None);
                return LRESULT(0);
            }
            WM_COMMAND => {
                let id = (wparam.0 & 0xffff) as u16;
                if let Some(button) = id
                    .checked_sub(BUTTON_BASE)
                    .and_then(|index| dialog.spec.buttons.get(index as usize))
                    .filter(|button| button.enabled)
                {
                    answer(&dialog, Some(button.id.clone()));
                    return LRESULT(0);
                }
            }
            _ => {}
        }
    }
    unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
}

pub fn pre_translate(message: &MSG) -> bool {
    let dialog = DIALOGS.with(|dialogs| dialogs.borrow().last().cloned());
    let Some(dialog) = dialog else {
        return false;
    };
    if message.message == WM_KEYDOWN {
        if message.wParam.0 == 27 {
            answer(&dialog, None);
            return true;
        }
        if message.wParam.0 == 13 {
            if let Some(button) = dialog.spec.buttons.iter().find(|button| {
                button.enabled && dialog.spec.default_button.as_ref() == Some(&button.id)
            }) {
                answer(&dialog, Some(button.id.clone()));
            }
            return true;
        }
    }
    unsafe { IsDialogMessageW(dialog.hwnd, message).as_bool() }
}

#[cfg(test)]
pub(crate) fn test_report(id: u64) -> Option<DialogSpec> {
    DIALOGS.with(|dialogs| {
        dialogs
            .borrow()
            .iter()
            .find(|dialog| dialog.id == id)
            .map(|dialog| dialog.spec.clone())
    })
}

#[cfg(test)]
pub(crate) fn test_answer(id: u64, button: &str) {
    let dialog = DIALOGS
        .with(|dialogs| {
            dialogs
                .borrow()
                .iter()
                .find(|dialog| dialog.id == id)
                .cloned()
        })
        .unwrap();
    answer(&dialog, Some(button.into()));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brain::StandaloneBrain;
    use crate::shell::RunMode;
    use fp_app::api::{DialogButton, DialogCheck, DialogInput, DialogKind};
    use fp_session::top_sites::MemoryTopSitesStore;
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};

    #[test]
    fn countdown_uses_elapsed_time_without_authorizing_an_action() {
        assert_eq!(countdown_text(10, Duration::ZERO), "10 seconds remaining");
        assert_eq!(
            countdown_text(10, Duration::from_millis(9_999)),
            "1 second remaining"
        );
        assert_eq!(
            countdown_text(10, Duration::from_secs(10)),
            "0 seconds remaining"
        );
        assert_eq!(countdown_text(10, Duration::MAX), "0 seconds remaining");
    }

    #[test]
    fn report_copy_preserves_unicode_and_dialog_on_a_private_window_station() {
        const CHILD: &str = "FAIRPLAY_REPORT_CLIPBOARD_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let mut child = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "app_dialog::tests::report_copy_preserves_unicode_and_dialog_on_a_private_window_station", "--nocapture"])
                .env(CHILD, "1")
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::inherit())
                .spawn().unwrap();
            let deadline = Instant::now() + Duration::from_secs(20);
            loop {
                if let Some(status) = child.try_wait().unwrap() {
                    assert!(status.success());
                    return;
                }
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    panic!("report clipboard subprocess timed out");
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        use fp_core::clipboard::ClipboardStore;
        use windows::Win32::System::StationsAndDesktops::*;
        unsafe {
            let name = HSTRING::from(format!("FairPlayReportClipboard-{}", std::process::id()));
            let station = CreateWindowStationW(&name, 0, 0x000f_037f, None).unwrap();
            SetProcessWindowStation(station).unwrap();
            assert_eq!(GetProcessWindowStation().unwrap(), station);
            let desktop = CreateDesktopW(
                w!("ReportClipboard"),
                windows::core::PCWSTR::null(),
                None,
                DESKTOP_CONTROL_FLAGS(0),
                0x000f_01ff,
                None,
            )
            .unwrap();
            SetThreadDesktop(desktop).unwrap();
        }
        let shell = Shell::native_owner(crate::prod::make_brain()).unwrap();
        let text = "FairPlay — 学生\r\n[ok] Report copy";
        show(
            &shell,
            99,
            DialogSpec {
                kind: DialogKind::DeviceCheck,
                title: "Check this PC".into(),
                body: text.into(),
                buttons: vec![DialogButton {
                    id: "copy".into(),
                    label: "Copy report".into(),
                    enabled: true,
                }],
                default_button: Some("copy".into()),
                input: None,
                checks: Vec::new(),
                countdown_seconds: None,
            },
        )
        .unwrap();
        test_answer(99, "copy");
        let mut clipboard = fp_windows::clipboard::WindowsClipboard::new(shell.hwnd.0).unwrap();
        let snapshot = clipboard.read().unwrap();
        let bytes = snapshot
            .formats()
            .iter()
            .find(|format| format.id() == 13)
            .unwrap()
            .bytes();
        let words: Vec<_> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .take_while(|word| *word != 0)
            .collect();
        assert_eq!(String::from_utf16(&words).unwrap(), text);
        assert!(test_report(99).is_some());
        close(99);
        shell.close_everything();
        unsafe {
            let _ = DestroyWindow(shell.hwnd);
        }
    }

    #[test]
    fn update_progress_targets_only_its_live_download_dialog_and_preserves_cancel() {
        let shell = Shell::create(
            Box::new(StandaloneBrain::new(
                MemoryTopSitesStore::default(),
                Box::new(|| 0),
            )),
            RunMode::Normal,
            Arc::new(Mutex::new(VecDeque::new())),
            false,
        )
        .unwrap();
        let spec = DialogSpec {
            kind: DialogKind::UpdateDownload,
            title: "FairPlay update".into(),
            body: "Downloading the verified update.".into(),
            buttons: vec![DialogButton {
                id: "cancel".into(),
                label: "Cancel".into(),
                enabled: true,
            }],
            default_button: Some("cancel".into()),
            input: None,
            checks: Vec::new(),
            countdown_seconds: None,
        };
        let cancelled = Rc::new(RefCell::new(None));
        let returned = cancelled.clone();
        show_standalone(
            &shell,
            89,
            spec.clone(),
            Rc::new(move |result| *returned.borrow_mut() = Some(result)),
        )
        .unwrap();
        let dialog = DIALOGS.with(|dialogs| dialogs.borrow().last().unwrap().clone());
        update_download_progress(90, 1024, 2048);
        assert_eq!(get_text(dialog.body), spec.body);
        update_download_progress(89, 1024, 2048);
        assert!(get_text(dialog.body).ends_with("50% — 1 of 2 KiB"));
        assert_eq!(
            unsafe {
                SendMessageW(
                    dialog.progress.unwrap(),
                    windows::Win32::UI::Controls::PBM_GETPOS,
                    None,
                    None,
                )
                .0
            },
            500
        );
        update_download_progress(89, u64::MAX, 1024);
        assert!(get_text(dialog.body).ends_with("100% — 1 of 1 KiB"));
        update_download_progress(89, 4096, 0);
        assert!(get_text(dialog.body).ends_with("Downloaded 4 KiB"));
        unsafe {
            SendMessageW(
                dialog.hwnd,
                WM_COMMAND,
                Some(WPARAM(BUTTON_BASE as usize)),
                None,
            );
        }
        assert_eq!(
            cancelled.borrow().as_ref().unwrap().button.as_deref(),
            Some("cancel")
        );
        assert!(DIALOGS.with(|dialogs| dialogs.borrow().is_empty()));
        update_download_progress(89, 1024, 2048);
        let mut notice = spec;
        notice.kind = DialogKind::Notice;
        show(&shell, 89, notice.clone()).unwrap();
        let dialog = DIALOGS.with(|dialogs| dialogs.borrow().last().unwrap().clone());
        update_download_progress(89, 1024, 2048);
        assert_eq!(get_text(dialog.body), notice.body);
        close(89);
        shell.close_everything();
        unsafe {
            let _ = DestroyWindow(shell.hwnd);
        }
    }

    #[test]
    fn device_report_is_readable_and_closed_when_exam_lock_begins() {
        let shell = Shell::create(
            Box::new(StandaloneBrain::new(
                MemoryTopSitesStore::default(),
                Box::new(|| 0),
            )),
            RunMode::Normal,
            Arc::new(Mutex::new(VecDeque::new())),
            false,
        )
        .unwrap();
        let spec = DialogSpec {
            kind: DialogKind::DeviceCheck,
            title: "Check this PC".into(),
            body: "FairPlay — 学生\r\n[fail] Device is not ready".into(),
            buttons: vec![
                DialogButton {
                    id: "copy".into(),
                    label: "Copy report".into(),
                    enabled: true,
                },
                DialogButton {
                    id: "close".into(),
                    label: "Close".into(),
                    enabled: true,
                },
            ],
            default_button: Some("close".into()),
            input: None,
            checks: Vec::new(),
            countdown_seconds: None,
        };
        show(&shell, 88, spec.clone()).unwrap();
        let dialog = DIALOGS.with(|dialogs| dialogs.borrow().last().unwrap().clone());
        assert_eq!(get_text(dialog.body), spec.body);
        assert!(dialog.input.is_none());
        close_device_checks();
        assert!(DIALOGS.with(|dialogs| dialogs.borrow().is_empty()));
        shell.close_everything();
        unsafe {
            let _ = DestroyWindow(shell.hwnd);
        }
    }

    #[test]
    fn native_input_checks_disabled_buttons_and_enter_use_the_app_specification() {
        let shell = Shell::create(
            Box::new(StandaloneBrain::new(
                MemoryTopSitesStore::default(),
                Box::new(|| 0),
            )),
            RunMode::Normal,
            Arc::new(Mutex::new(VecDeque::new())),
            false,
        )
        .unwrap();
        let spec = DialogSpec {
            kind: DialogKind::ExitCode,
            title: "Test exit".into(),
            body: "Enter the test code".into(),
            buttons: vec![
                DialogButton {
                    id: "wait".into(),
                    label: "Unavailable".into(),
                    enabled: false,
                },
                DialogButton {
                    id: "submit".into(),
                    label: "Continue".into(),
                    enabled: true,
                },
            ],
            default_button: Some("submit".into()),
            input: Some(DialogInput {
                label: "Code".into(),
                secret: true,
                max_len: 8,
            }),
            checks: vec![DialogCheck {
                id: "consent".into(),
                label: "Listed apps".into(),
                checked: true,
            }],
            countdown_seconds: Some(10),
        };
        show(&shell, 42, spec).unwrap();
        let dialog = DIALOGS.with(|dialogs| dialogs.borrow().last().unwrap().clone());
        assert_eq!(get_text(dialog.countdown.unwrap()), "10 seconds remaining");
        unsafe {
            SetWindowTextW(dialog.input.unwrap(), w!("12345678")).unwrap();
            SendMessageW(
                dialog.hwnd,
                WM_COMMAND,
                Some(WPARAM(BUTTON_BASE as usize)),
                None,
            );
        }
        assert!(DIALOGS.with(|dialogs| dialogs.borrow().iter().any(|d| d.id == 42)));
        let result = collect_result(&dialog, Some("submit".into()));
        assert_eq!(result.text.as_deref(), Some("12345678"));
        assert_eq!(result.checked, vec!["consent"]);
        let message = MSG {
            hwnd: dialog.input.unwrap(),
            message: WM_KEYDOWN,
            wParam: WPARAM(13),
            ..Default::default()
        };
        assert!(pre_translate(&message));
        assert!(DIALOGS.with(|dialogs| dialogs.borrow().is_empty()));
        shell.close_everything();
        unsafe {
            let _ = DestroyWindow(shell.hwnd);
        }
    }
}
