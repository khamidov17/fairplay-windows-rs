//! HTML dialogs: the exit-code entry and plain notices. Each is a small owned window holding one pane that shows an
//! embedded page; the owner stays disabled while it is open. The dialog decides nothing: it forwards what the page
//! sends to the brain and draws what the brain answers.

use crate::gui::hide;
use crate::navigation::OfflineNavigation;
use crate::pages::{self, ExitDialogModel, ExitMsg, NoticeMsg};
use crate::pane::{Filter, Pane, PaneEvent, PaneParams, PaneSpec};
use crate::policy::HostedPagePolicy;
use crate::shell::{DIALOG_BASE, Shell, current};
use fp_session::exit::ExitOutcome;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, SetFocus};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, w};

const WM_TEARDOWN: u32 = WM_APP + 30;
const CLASS: windows::core::PCWSTR = w!("FairPlayDialog");

#[derive(Clone)]
enum Kind {
    Notice {
        title: String,
        message: String,
        danger: bool,
    },
    Exit(ExitDialogModel),
}

pub struct HtmlDialog {
    key: u32,
    hwnd: HWND,
    owner: HWND,
    shell: std::rc::Weak<Shell>,
    kind: Kind,
    pane: RefCell<Option<Rc<Pane>>>,
    closing: Cell<bool>,
    torn_down: Cell<bool>,
}

impl HtmlDialog {
    fn is_exit(&self) -> bool {
        matches!(self.kind, Kind::Exit(_))
    }

    /// Tears the dialog down at once: pane, window, and the owner is enabled again.
    pub fn destroy(&self) {
        if self.torn_down.replace(true) {
            return;
        }
        self.closing.set(true);
        let pane = self.pane.borrow_mut().take();
        if let Some(pane) = pane {
            if let Some(shell) = self.shell.upgrade() {
                shell.wipe_pane(&pane);
            } else {
                let _ = pane.close();
            }
        }
        unsafe {
            let _ = EnableWindow(self.owner, true);
            let _ = DestroyWindow(self.hwnd);
        }
    }

    /// Hides the dialog and tears it down on the next message, so a pane is never closed inside its own event.
    fn close_later(&self) {
        if self.closing.replace(true) {
            return;
        }
        hide(self.hwnd);
        unsafe {
            let _ = EnableWindow(self.owner, true);
            let _ = PostMessageW(Some(self.hwnd), WM_TEARDOWN, WPARAM(0), LPARAM(0));
        }
    }

    fn resize(&self) {
        let mut rc = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd, &mut rc);
        }
        if let Some(pane) = self.pane.borrow().as_ref() {
            pane.set_bounds(rc);
        }
    }
}

fn register(shell: &Shell) -> bool {
    use std::sync::atomic::{AtomicBool, Ordering};
    static DONE: AtomicBool = AtomicBool::new(false);
    if DONE.swap(true, Ordering::SeqCst) {
        return true;
    }
    unsafe {
        let class = WNDCLASSW {
            lpfnWndProc: Some(dialog_proc),
            hInstance: shell.instance(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: windows::Win32::Graphics::Gdi::HBRUSH(
                (windows::Win32::Graphics::Gdi::COLOR_WINDOW.0 as usize + 1) as *mut _,
            ),
            lpszClassName: CLASS,
            ..Default::default()
        };
        RegisterClassW(&class) != 0
    }
}

fn open(shell: &Rc<Shell>, kind: Kind, title: &str, width: i32, height: i32) {
    if !register(shell) {
        return;
    }
    let key = DIALOG_BASE + shell.next_dialog.get();
    shell.next_dialog.set(shell.next_dialog.get() + 1);
    let owner = shell.hwnd;
    let hwnd = unsafe {
        let mut rc = RECT::default();
        let _ = GetWindowRect(owner, &mut rc);
        let x = rc.left + ((rc.right - rc.left) - width) / 2;
        let y = rc.top + ((rc.bottom - rc.top) - height) / 2;
        let instance = windows::Win32::Foundation::HINSTANCE(
            GetModuleHandleW(None).map(|m| m.0).unwrap_or_default(),
        );
        match CreateWindowExW(
            WS_EX_DLGMODALFRAME,
            CLASS,
            &HSTRING::from(title),
            WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN,
            x.max(0),
            y.max(0),
            width,
            height,
            Some(owner),
            None,
            Some(instance),
            None,
        ) {
            Ok(h) => h,
            Err(_) => return,
        }
    };
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, key as isize);
    }
    let dialog = Rc::new(HtmlDialog {
        key,
        hwnd,
        owner,
        shell: Rc::downgrade(shell),
        kind: kind.clone(),
        pane: RefCell::new(None),
        closing: Cell::new(false),
        torn_down: Cell::new(false),
    });
    shell.dialogs.borrow_mut().push(dialog.clone());
    unsafe {
        let _ = EnableWindow(owner, false);
        let _ = ShowWindow(hwnd, SW_SHOW);
    }
    let nav = Rc::new(RefCell::new(OfflineNavigation::default()));
    let spec = PaneSpec {
        params: PaneParams {
            view: key,
            filter: Filter::None,
            messages: true,
            private: true,
            block_clipboard: false,
            challenge_gate: false,
        },
        policy: Box::new(HostedPagePolicy::new(nav.clone())),
        profile: "fpd".to_owned(),
    };
    let html = match kind {
        Kind::Notice { .. } => pages::NOTICE_HTML,
        Kind::Exit(_) => pages::EXIT_HTML,
    };
    shell.create_pane(
        hwnd,
        spec,
        Box::new(move |shell, created| match created {
            Ok(pane) => {
                if dialog.closing.get() {
                    let _ = pane.close();
                    return;
                }
                nav.borrow_mut().arm();
                let _ = pane.navigate_to_string(html);
                *dialog.pane.borrow_mut() = Some(pane.clone());
                dialog.resize();
                pane.set_visible(true);
                pane.focus();
            }
            Err(_) => {
                dialog.close_later();
                if dialog.is_exit() {
                    shell.ask(|b| b.exit_code_cancelled());
                }
            }
        }),
    );
}

pub fn open_notice(shell: &Rc<Shell>, title: &str, message: &str, danger: bool) {
    open(
        shell,
        Kind::Notice {
            title: title.to_owned(),
            message: message.to_owned(),
            danger,
        },
        title,
        560,
        460,
    );
}

pub fn open_exit(shell: &Rc<Shell>, model: ExitDialogModel) {
    if shell.dialogs.borrow().iter().any(|d| d.is_exit()) {
        return;
    }
    let heading = model.heading.clone();
    open(shell, Kind::Exit(model), &heading, 520, 520);
}

pub fn close_exit(shell: &Rc<Shell>) {
    let list: Vec<_> = shell
        .dialogs
        .borrow()
        .iter()
        .filter(|d| d.is_exit())
        .cloned()
        .collect();
    for d in list {
        d.close_later();
    }
}

pub fn exit_result(shell: &Rc<Shell>, outcome: &ExitOutcome) {
    let found = shell.dialogs.borrow().iter().find(|d| d.is_exit()).cloned();
    if let Some(d) = found
        && let Some(pane) = d.pane.borrow().as_ref()
    {
        pane.execute_script(&pages::exit_result_script(outcome));
    }
}

/// An event of a dialog's pane.
pub fn pane_event(shell: &Rc<Shell>, pane: &Rc<Pane>, event: PaneEvent) {
    let found = shell
        .dialogs
        .borrow()
        .iter()
        .find(|d| d.key == pane.view)
        .cloned();
    let Some(dialog) = found else { return };
    if dialog.closing.get() {
        return;
    }
    match event {
        PaneEvent::Message { source, json } => {
            if source != "about:blank" {
                return;
            }
            match &dialog.kind {
                Kind::Notice {
                    title,
                    message,
                    danger,
                } => match pages::parse_notice_message(&json) {
                    Some(NoticeMsg::Ready) => {
                        pane.execute_script(&pages::notice_script(title, message, "OK", *danger));
                    }
                    Some(NoticeMsg::Close) => dialog.close_later(),
                    None => {}
                },
                Kind::Exit(model) => match pages::parse_exit_message(&json, model) {
                    Some(ExitMsg::Ready) => pane.execute_script(&pages::exit_init_script(model)),
                    Some(ExitMsg::Submit(code)) => shell.ask(|b| b.exit_code_submitted(&code)),
                    Some(ExitMsg::Offline) => shell.ask(|b| b.exit_code_offline()),
                    Some(ExitMsg::Cancel) => shell.ask(|b| b.exit_code_cancelled()),
                    None => {}
                },
            }
        }
        PaneEvent::Failed | PaneEvent::ProcessExited => {
            dialog.close_later();
            if dialog.is_exit() {
                shell.ask(|b| b.exit_code_cancelled());
            }
        }
        _ => {}
    }
}

unsafe extern "system" fn dialog_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let key = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as u32;
    if key >= DIALOG_BASE
        && let Some(shell) = current()
    {
        let dialog = shell
            .dialogs
            .borrow()
            .iter()
            .find(|d| d.key == key)
            .cloned();
        if let Some(dialog) = dialog {
            match message {
                WM_SIZE => {
                    dialog.resize();
                    return LRESULT(0);
                }
                WM_SETFOCUS => {
                    if let Some(pane) = dialog.pane.borrow().as_ref() {
                        pane.focus();
                    }
                    return LRESULT(0);
                }
                WM_CLOSE => {
                    if dialog.is_exit() {
                        shell.ask(|b| b.exit_code_cancelled());
                        dialog.close_later();
                    } else {
                        dialog.close_later();
                    }
                    return LRESULT(0);
                }
                WM_TEARDOWN => {
                    shell.dialogs.borrow_mut().retain(|d| d.key != key);
                    dialog.destroy();
                    unsafe {
                        let _ = SetFocus(Some(shell.hwnd));
                    }
                    return LRESULT(0);
                }
                _ => {}
            }
        }
    }
    unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
}
