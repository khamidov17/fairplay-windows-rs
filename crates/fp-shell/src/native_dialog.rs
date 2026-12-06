use crate::dialog::{Choice, Sheet};
use std::cell::Cell;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::time::Instant;
use windows::Win32::Foundation::{E_FAIL, E_INVALIDARG, HINSTANCE, HWND, LPARAM, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemServices::SS_NOPREFIX;
use windows::Win32::System::Threading::{GetCurrentProcessId, GetCurrentThreadId};
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, GetFocus, SetFocus};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Error, HSTRING, Result};

const FIRST_BUTTON: usize = 100;
const COUNTDOWN_TIMER: usize = 1;

struct Context<'a> {
    sheet: &'a Sheet,
    started: Cell<Instant>,
    choice: Cell<Option<Choice>>,
    displayed_remaining: Cell<Option<u64>>,
    #[cfg(test)]
    script: Option<tests::Script>,
}

pub fn show(owner: HWND, sheet: &Sheet) -> Result<Choice> {
    show_with(owner, sheet, |_| {})
}

fn show_with(
    owner: HWND,
    sheet: &Sheet,
    configure: impl FnOnce(&mut Context<'_>),
) -> Result<Choice> {
    let mut process = 0;
    let thread = unsafe { GetWindowThreadProcessId(owner, Some(&mut process)) };
    if owner.0.is_null()
        || thread != unsafe { GetCurrentThreadId() }
        || process != unsafe { GetCurrentProcessId() }
    {
        return Err(Error::from(E_INVALIDARG));
    }
    present(Some(owner), sheet, configure)
}

fn present(
    owner: Option<HWND>,
    sheet: &Sheet,
    configure: impl FnOnce(&mut Context<'_>),
) -> Result<Choice> {
    let template = template(sheet);
    let mut context = Context {
        sheet,
        started: Cell::new(Instant::now()),
        choice: Cell::new(None),
        displayed_remaining: Cell::new(None),
        #[cfg(test)]
        script: None,
    };
    configure(&mut context);
    let result = unsafe {
        DialogBoxIndirectParamW(
            Some(HINSTANCE(GetModuleHandleW(None)?.0)),
            template.as_ptr().cast(),
            owner,
            Some(dialog_proc),
            LPARAM((&mut context as *mut Context<'_>) as isize),
        )
    };
    if result == -1 || result == 0 {
        Err(Error::from(E_FAIL))
    } else {
        context.choice.get().ok_or_else(|| Error::from(E_FAIL))
    }
}

unsafe extern "system" fn dialog_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> isize {
    let result = catch_unwind(AssertUnwindSafe(|| unsafe {
        handle(hwnd, message, wparam, lparam)
    }));
    match result {
        Ok(Ok(value)) => value,
        Ok(Err(_)) | Err(_) => {
            unsafe {
                let _ = EndDialog(hwnd, -1);
            }
            1
        }
    }
}

unsafe fn handle(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> Result<isize> {
    unsafe {
        if message == WM_INITDIALOG {
            if GetWindowLongPtrW(hwnd, GWLP_USERDATA) != 0 {
                return Ok(0);
            }
            if lparam.0 == 0 {
                return Err(Error::from(E_INVALIDARG));
            }
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, lparam.0);
            let context = &*(lparam.0 as *const Context<'_>);
            context.started.set(Instant::now());
            refresh(hwnd, context)?;
            if context.sheet.remaining(context.started.get().elapsed()) > 0
                && SetTimer(Some(hwnd), COUNTDOWN_TIMER, 100, None) == 0
            {
                return Err(Error::from_thread());
            }
            SendMessageW(hwnd, DM_SETDEFID, Some(WPARAM(FIRST_BUTTON)), None);
            let first = GetDlgItem(Some(hwnd), FIRST_BUTTON as i32)?;
            let _ = SetFocus(Some(first));
            if GetFocus() != first {
                return Err(Error::from(E_FAIL));
            }
            #[cfg(test)]
            if context.script.is_some() {
                if SetTimer(Some(hwnd), tests::SAFETY_TIMER, 15_000, None) == 0 {
                    return Err(Error::from_thread());
                }
                PostMessageW(Some(hwnd), tests::RUN_SCRIPT, WPARAM(0), LPARAM(0))?;
            }
            return Ok(0);
        }
        let pointer = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
        if pointer == 0 {
            return Ok(0);
        }
        if message == WM_NCDESTROY {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            return Ok(0);
        }
        let context = &*(pointer as *const Context<'_>);
        if context.choice.get().is_some() {
            return Ok(1);
        }
        #[cfg(test)]
        if tests::handle(hwnd, message, wparam, context)? {
            return Ok(1);
        }
        match message {
            WM_TIMER if wparam.0 == COUNTDOWN_TIMER => {
                refresh(hwnd, context)?;
                if context.sheet.remaining(context.started.get().elapsed()) == 0 {
                    KillTimer(Some(hwnd), COUNTDOWN_TIMER)?;
                }
                Ok(1)
            }
            WM_COMMAND => {
                let id = wparam.0 & 0xffff;
                if wparam.0 >> 16 != BN_CLICKED as usize {
                    return Ok(0);
                }
                if id == IDCANCEL.0 as usize {
                    context.choice.set(Some(context.sheet.safe_choice()));
                    EndDialog(hwnd, 1)?;
                } else if let Some(index) = id.checked_sub(FIRST_BUTTON)
                    && let Some(choice) =
                        context.sheet.choose(index, context.started.get().elapsed())
                {
                    context.choice.set(Some(choice));
                    EndDialog(hwnd, 1)?;
                }
                Ok(1)
            }
            WM_CLOSE => {
                context.choice.set(Some(context.sheet.safe_choice()));
                EndDialog(hwnd, 1)?;
                Ok(1)
            }
            _ => Ok(0),
        }
    }
}

fn refresh(hwnd: HWND, context: &Context<'_>) -> Result<()> {
    let elapsed = context.started.get().elapsed();
    let remaining = context.sheet.remaining(elapsed);
    if context.displayed_remaining.replace(Some(remaining)) == Some(remaining) {
        return Ok(());
    }
    for (index, button) in context.sheet.buttons().iter().enumerate() {
        if button.choice() == Choice::Leave {
            unsafe {
                let control = GetDlgItem(Some(hwnd), (FIRST_BUTTON + index) as i32)?;
                let _ = EnableWindow(control, context.sheet.choose(index, elapsed).is_some());
                SetWindowTextW(
                    control,
                    &HSTRING::from(context.sheet.label(index, elapsed).unwrap()),
                )?;
            }
        }
    }
    Ok(())
}

fn template(sheet: &Sheet) -> Vec<u32> {
    let mut bytes = Vec::new();
    let has_apps = !sheet.apps().is_empty();
    let height = if has_apps { 220 } else { 135 };
    dword(
        &mut bytes,
        WS_POPUP.0
            | WS_CAPTION.0
            | WS_SYSMENU.0
            | DS_MODALFRAME as u32
            | DS_SETFONT as u32
            | DS_CENTER as u32,
    );
    dword(&mut bytes, WS_EX_DLGMODALFRAME.0 | WS_EX_TOPMOST.0);
    word(
        &mut bytes,
        (1 + usize::from(has_apps) + sheet.buttons().len()) as u16,
    );
    for value in [0, 0, 360, height] {
        word(&mut bytes, value);
    }
    word(&mut bytes, 0);
    word(&mut bytes, 0);
    string(&mut bytes, sheet.title());
    word(&mut bytes, 10);
    string(&mut bytes, "Segoe UI");
    item(
        &mut bytes,
        0x82,
        200,
        WS_CHILD.0 | WS_VISIBLE.0 | SS_NOPREFIX.0,
        [12, 12, 336, 85],
        sheet.text(),
    );
    if has_apps {
        item(
            &mut bytes,
            0x81,
            201,
            WS_CHILD.0
                | WS_VISIBLE.0
                | WS_BORDER.0
                | WS_TABSTOP.0
                | WS_VSCROLL.0
                | ES_MULTILINE as u32
                | ES_READONLY as u32
                | ES_AUTOVSCROLL as u32,
            [12, 100, 336, 78],
            &sheet.apps().join("\r\n"),
        );
    }
    let count = sheet.buttons().len() as u16;
    let width = (336 - (count - 1) * 6) / count;
    for (index, button) in sheet.buttons().iter().enumerate() {
        item(
            &mut bytes,
            0x80,
            (FIRST_BUTTON + index) as u16,
            WS_CHILD.0
                | WS_VISIBLE.0
                | WS_TABSTOP.0
                | if index == 0 {
                    BS_DEFPUSHBUTTON as u32 | WS_GROUP.0
                } else {
                    BS_PUSHBUTTON as u32
                },
            [12 + index as u16 * (width + 6), height - 30, width, 20],
            button.text(),
        );
    }
    align(&mut bytes);
    bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| u32::from_le_bytes(*b))
        .collect()
}

fn item(bytes: &mut Vec<u8>, class: u16, id: u16, style: u32, bounds: [u16; 4], text: &str) {
    align(bytes);
    dword(bytes, style);
    dword(bytes, 0);
    for value in bounds {
        word(bytes, value);
    }
    word(bytes, id);
    word(bytes, 0xffff);
    word(bytes, class);
    string(bytes, text);
    word(bytes, 0);
}

fn align(bytes: &mut Vec<u8>) {
    while !bytes.len().is_multiple_of(4) {
        bytes.push(0);
    }
}

fn word(bytes: &mut Vec<u8>, value: u16) {
    bytes.extend(value.to_le_bytes());
}
fn dword(bytes: &mut Vec<u8>, value: u32) {
    bytes.extend(value.to_le_bytes());
}
fn string(bytes: &mut Vec<u8>, value: &str) {
    for value in value.encode_utf16().chain(Some(0)) {
        word(bytes, value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fp_core::connect::exit::{ExitDecision, REFUSAL};
    use fp_core::connect::generic::Setup;
    use std::sync::atomic::{AtomicU64, Ordering};
    use windows::Win32::System::StationsAndDesktops::*;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetFocus, IsWindowEnabled, VK_ESCAPE, VK_RETURN,
    };
    use windows::core::PCWSTR;

    pub(super) const SAFETY_TIMER: usize = 99;
    pub(super) const RUN_SCRIPT: u32 = WM_APP + 19;

    #[derive(Clone, Copy)]
    pub(super) enum Script {
        Escape,
        Enter,
        Close,
        Click(usize),
        BlockedLeave,
        WaitLeave,
    }

    pub(super) unsafe fn handle(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        context: &Context<'_>,
    ) -> Result<bool> {
        unsafe {
            if message == WM_TIMER && wparam.0 == SAFETY_TIMER {
                EndDialog(hwnd, -1)?;
                return Ok(true);
            }
            if message == WM_TIMER
                && wparam.0 == COUNTDOWN_TIMER
                && matches!(context.script, Some(Script::WaitLeave))
                && context.sheet.remaining(context.started.get().elapsed()) == 0
            {
                refresh(hwnd, context)?;
                let leave = GetDlgItem(Some(hwnd), (FIRST_BUTTON + 1) as i32)?;
                assert!(IsWindowEnabled(leave).as_bool());
                assert_eq!(GetFocus(), GetDlgItem(Some(hwnd), FIRST_BUTTON as i32)?);
                PostMessageW(
                    Some(hwnd),
                    WM_COMMAND,
                    WPARAM(FIRST_BUTTON + 1),
                    LPARAM(leave.0 as isize),
                )?;
                return Ok(false);
            }
            if message != RUN_SCRIPT {
                return Ok(false);
            }
            let first = GetDlgItem(Some(hwnd), FIRST_BUTTON as i32)?;
            let original_context = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
            SendMessageW(hwnd, WM_INITDIALOG, None, Some(LPARAM(1)));
            assert_eq!(GetWindowLongPtrW(hwnd, GWLP_USERDATA), original_context);
            let owner = GetWindow(hwnd, GW_OWNER)?;
            assert!(!IsWindowEnabled(owner).as_bool());
            assert_eq!(GetFocus(), first);
            assert_eq!(
                SendMessageW(hwnd, DM_GETDEFID, None, None).0 as usize & 0xffff,
                FIRST_BUTTON
            );
            match context.script.unwrap() {
                Script::Escape | Script::Enter => {
                    let key = if matches!(context.script, Some(Script::Escape)) {
                        VK_ESCAPE
                    } else {
                        VK_RETURN
                    };
                    PostMessageW(Some(first), WM_KEYDOWN, WPARAM(key.0 as usize), LPARAM(0))?;
                }
                Script::Close => PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0))?,
                Script::Click(index) => {
                    let control = GetDlgItem(Some(hwnd), (FIRST_BUTTON + index) as i32)?;
                    assert!(IsWindowEnabled(control).as_bool());
                    PostMessageW(
                        Some(hwnd),
                        WM_COMMAND,
                        WPARAM(FIRST_BUTTON + index),
                        LPARAM(control.0 as isize),
                    )?;
                }
                Script::BlockedLeave => {
                    let leave = GetDlgItem(Some(hwnd), (FIRST_BUTTON + 1) as i32)?;
                    assert!(!IsWindowEnabled(leave).as_bool());
                    SendMessageW(
                        hwnd,
                        WM_COMMAND,
                        Some(WPARAM(FIRST_BUTTON + 1)),
                        Some(LPARAM(leave.0 as isize)),
                    );
                    assert!(context.choice.get().is_none());
                    PostMessageW(
                        Some(hwnd),
                        WM_COMMAND,
                        WPARAM(IDCANCEL.0 as usize),
                        LPARAM(0),
                    )?;
                }
                Script::WaitLeave => {
                    let leave = GetDlgItem(Some(hwnd), (FIRST_BUTTON + 1) as i32)?;
                    assert!(!IsWindowEnabled(leave).as_bool());
                    assert_eq!(GetNextDlgTabItem(hwnd, Some(first), false)?, first);
                }
            }
            Ok(true)
        }
    }

    struct Desktop {
        current: HDESK,
        previous: HDESK,
    }
    impl Desktop {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            unsafe {
                let previous = GetThreadDesktop(GetCurrentThreadId()).unwrap();
                let name = HSTRING::from(format!(
                    "FairPlayDialogTest-{}-{}",
                    GetCurrentProcessId(),
                    NEXT.fetch_add(1, Ordering::Relaxed)
                ));
                let current = CreateDesktopW(
                    &name,
                    PCWSTR::null(),
                    None,
                    DESKTOP_CONTROL_FLAGS(0),
                    DESKTOP_CREATEWINDOW.0 | DESKTOP_READOBJECTS.0 | DESKTOP_WRITEOBJECTS.0,
                    None,
                )
                .unwrap();
                SetThreadDesktop(current).unwrap();
                Self { current, previous }
            }
        }
    }
    impl Drop for Desktop {
        fn drop(&mut self) {
            unsafe {
                let _ = SetThreadDesktop(self.previous);
                let _ = CloseDesktop(self.current);
            }
        }
    }

    fn run(sheet: Sheet, script: Script) -> Choice {
        std::thread::spawn(move || {
            let _desktop = Desktop::new();
            let owner = unsafe {
                CreateWindowExW(
                    WINDOW_EX_STYLE::default(),
                    windows::core::w!("STATIC"),
                    windows::core::w!("Owned dialog test"),
                    WS_OVERLAPPEDWINDOW,
                    0,
                    0,
                    800,
                    600,
                    None,
                    None,
                    Some(HINSTANCE(GetModuleHandleW(None).unwrap().0)),
                    None,
                )
                .unwrap()
            };
            struct Owner(HWND);
            impl Drop for Owner {
                fn drop(&mut self) {
                    unsafe {
                        let _ = DestroyWindow(self.0);
                    }
                }
            }
            let owner = Owner(owner);
            assert!(unsafe { IsWindowEnabled(owner.0) }.as_bool());
            let result =
                show_with(owner.0, &sheet, |context| context.script = Some(script)).unwrap();
            assert!(unsafe { IsWindowEnabled(owner.0) }.as_bool());
            result
        })
        .join()
        .unwrap()
    }

    #[test]
    fn native_escape_enter_and_window_close_choose_safe_default() {
        for script in [Script::Escape, Script::Enter, Script::Close] {
            assert_eq!(
                run(Sheet::prelock("exam.example", &["Editor"]).unwrap(), script),
                Choice::Cancel
            );
            assert_eq!(
                run(Sheet::generic(Setup::STRICT_RECOVERY).unwrap(), script),
                Choice::KeepWorking
            );
        }
    }

    #[test]
    fn native_prelock_and_teacher_buttons_return_only_explicit_intent() {
        assert_eq!(
            run(
                Sheet::prelock("exam.example", &["Editor"]).unwrap(),
                Script::Click(1)
            ),
            Choice::LockWithoutClosing
        );
        assert_eq!(
            run(
                Sheet::prelock("exam.example", &["Editor"]).unwrap(),
                Script::Click(2)
            ),
            Choice::CloseListedApps
        );
        assert_eq!(
            run(
                Sheet::generic(Setup::STRICT_RECOVERY).unwrap(),
                Script::Click(1)
            ),
            Choice::EnterExitCode
        );
        assert_eq!(
            run(
                Sheet::connect(ExitDecision::Refuse(REFUSAL)).unwrap(),
                Script::Enter
            ),
            Choice::KeepWorking
        );
    }

    #[test]
    fn native_disabled_leave_refuses_even_a_direct_command_and_timer_preserves_focus() {
        assert_eq!(
            run(
                Sheet::generic(Setup::SELF_STARTED).unwrap(),
                Script::BlockedLeave
            ),
            Choice::KeepWorking
        );
        assert_eq!(
            run(
                Sheet::generic(Setup::SELF_STARTED).unwrap(),
                Script::WaitLeave
            ),
            Choice::Leave
        );
    }

    #[test]
    fn public_dialog_refuses_an_absent_owner() {
        assert!(
            show(
                HWND::default(),
                &Sheet::generic(Setup::SELF_STARTED).unwrap()
            )
            .is_err()
        );
    }
}
