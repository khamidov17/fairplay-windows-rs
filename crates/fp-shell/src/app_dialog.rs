use crate::gui::{child, get_text, set_text};
use crate::shell::{Shell, current};
use fp_app::api::{DialogResult, DialogSpec, Event};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, Result, w};

const CLASS: windows::core::PCWSTR = w!("FairPlayApplicationDialog");
const BUTTON_BASE: u16 = 2000;
const EM_LIMITTEXT: u32 = 0x00C5;
const COUNTDOWN_TIMER: usize = 1;

thread_local! {
    static DIALOGS: RefCell<Vec<Rc<AppDialog>>> = const { RefCell::new(Vec::new()) };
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
    input: Option<HWND>,
    checks: Vec<(String, HWND)>,
    countdown: Option<HWND>,
    opened: Instant,
}

pub fn show(shell: &Rc<Shell>, id: u64, spec: DialogSpec) -> Result<()> {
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
        let height = 300
            + i32::try_from(spec.checks.len()).unwrap_or(0).min(24) * 28
            + if spec.input.is_some() { 60 } else { 0 };
        let hwnd = CreateWindowExW(
            WS_EX_DLGMODALFRAME,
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
        SetWindowPos(body, None, 20, 20, 570, 150, SWP_NOZORDER)?;
        let mut y = 180;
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
            input,
            checks,
            countdown,
            opened: Instant::now(),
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

pub fn close(id: u64) {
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

pub fn close_all() {
    let ids: Vec<_> = DIALOGS.with(|dialogs| dialogs.borrow().iter().map(|d| d.id).collect());
    for id in ids {
        close(id);
    }
}

fn answer(dialog: &AppDialog, button: Option<String>) {
    let result = collect_result(dialog, button);
    close(dialog.id);
    if let Some(shell) = current() {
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
