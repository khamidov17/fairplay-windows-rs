//! Window, taskbar, foreground and geometry operations (C# `WindowHider`, `ShellGuard`,
//! `ProcessGuard` window helpers and `ForegroundGuard.ForceForeground`).

use super::screen::{self, hwnd};
use crate::ports::{DesktopHost, ForegroundInfo, Hwnd, WindowEntry};
use fp_core::screen::Rect;
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{HWND, LPARAM, RECT};
use windows_sys::Win32::System::Com::{
    CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
};
use windows_sys::Win32::System::StationsAndDesktops::{
    CloseDesktop, EnumDesktopWindows, GetThreadDesktop, GetUserObjectInformationW, OpenDesktopW,
    UOI_NAME,
};
use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, EnumChildWindows, EnumWindows, FindWindowExW, GW_OWNER, GWL_EXSTYLE,
    GetClassNameW, GetForegroundWindow, GetWindow, GetWindowLongPtrW, GetWindowRect,
    GetWindowThreadProcessId, HWND_TOPMOST, IsWindow, IsWindowVisible, PostMessageW, SW_HIDE,
    SW_RESTORE, SW_SHOW, SW_SHOWNA, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW,
    SetForegroundWindow, SetWindowPos, ShowWindow, SwitchToThisWindow, WM_CLOSE, WS_EX_APPWINDOW,
    WS_EX_TOOLWINDOW,
};

pub const EXAM_DESKTOP_NAME: &str = "FairPlayExam";
pub const FRAME_CLASS: &str = "ApplicationFrameWindow";
pub const CORE_WINDOW_CLASS: &str = "Windows.UI.Core.CoreWindow";
const MAX_TASKBARS: usize = 64;

/// C# `AppWindowOwners.PidsFor`: the pids a top-level window stands for. A UWP app's window is an
/// `ApplicationFrameWindow` owned by `ApplicationFrameHost`; the app's own process only owns the
/// `CoreWindow` child.
pub fn owner_pids(top_pid: u32, top_class: &str, children: &[(u32, String)]) -> Vec<u32> {
    let mut pids = vec![top_pid];
    if top_class == FRAME_CLASS {
        for (pid, class) in children {
            if class == CORE_WINDOW_CLASS && *pid != top_pid {
                pids.push(*pid);
            }
        }
    }
    pids
}

fn class_of(window: HWND) -> String {
    let mut buffer = [0u16; 256];
    let n = unsafe { GetClassNameW(window, buffer.as_mut_ptr(), buffer.len() as i32) };
    if n > 0 {
        String::from_utf16_lossy(&buffer[..n as usize])
    } else {
        String::new()
    }
}

fn pid_of(window: HWND) -> u32 {
    let mut pid = 0;
    unsafe {
        GetWindowThreadProcessId(window, &mut pid);
    }
    pid
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn has_area(window: HWND) -> bool {
    let mut r = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    unsafe { GetWindowRect(window, &mut r) != 0 && r.right - r.left > 0 && r.bottom - r.top > 0 }
}

unsafe extern "system" fn collect_window(window: HWND, data: LPARAM) -> i32 {
    if data != 0 {
        unsafe { &mut *(data as *mut Vec<isize>) }.push(window as isize);
    }
    1
}

unsafe extern "system" fn collect_child(window: HWND, data: LPARAM) -> i32 {
    if data != 0 {
        let pid = pid_of(window);
        if pid != 0 {
            unsafe { &mut *(data as *mut Vec<(u32, String)>) }.push((pid, class_of(window)));
        }
    }
    1
}

/// The `Default` desktop, opened for reading and kept open for the life of the process. A window of a desktop
/// can only be queried (visible? owner? style?) while the process holds that desktop open: after the handle is
/// closed the same window handles answer as invisible, so the windows of the normal desktop looked empty
/// to the process guard and an app started there was never seen as having a window.
fn default_desktop() -> *mut c_void {
    use std::sync::atomic::{AtomicIsize, Ordering};
    static OPENED: AtomicIsize = AtomicIsize::new(0);
    let held = OPENED.load(Ordering::Acquire);
    if held != 0 {
        return held as *mut c_void;
    }
    let name = wide("Default");
    // DESKTOP_READOBJECTS | DESKTOP_ENUMERATE
    let desk = unsafe { OpenDesktopW(name.as_ptr(), 0, 0, 0x0001 | 0x0040) };
    if desk.is_null() {
        return null_mut();
    }
    match OPENED.compare_exchange(0, desk as isize, Ordering::AcqRel, Ordering::Acquire) {
        Ok(_) => desk,
        Err(existing) => {
            unsafe { CloseDesktop(desk) };
            existing as *mut c_void
        }
    }
}

/// Name of the calling thread's desktop (`Default` normally), or empty when unknown.
pub fn current_thread_desktop_name() -> String {
    unsafe {
        let desk = GetThreadDesktop(GetCurrentThreadId());
        if desk.is_null() {
            return String::new();
        }
        let mut buffer = [0u16; 256];
        let mut needed = 0u32;
        if GetUserObjectInformationW(
            desk,
            UOI_NAME,
            buffer.as_mut_ptr().cast::<c_void>(),
            (buffer.len() * 2) as u32,
            &mut needed,
        ) == 0
        {
            return String::new();
        }
        let units = (needed as usize / 2).min(buffer.len());
        String::from_utf16_lossy(&buffer[..units])
            .trim_end_matches('\0')
            .to_owned()
    }
}

// ---- IVirtualDesktopManager (public COM interface; a process may move its OWN windows) ------

#[repr(C)]
#[derive(Clone, Copy)]
struct Guid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

const CLSID_VIRTUAL_DESKTOP_MANAGER: Guid = Guid {
    data1: 0xaa50_9086,
    data2: 0x5ca9,
    data3: 0x4c25,
    data4: [0x8f, 0x95, 0x58, 0x9d, 0x3c, 0x07, 0xb4, 0x8a],
};
const IID_VIRTUAL_DESKTOP_MANAGER: Guid = Guid {
    data1: 0xa5cd_92ff,
    data2: 0x29be,
    data3: 0x454c,
    data4: [0x8d, 0x04, 0xd8, 0x28, 0x79, 0xfb, 0x3f, 0x1b],
};

#[repr(C)]
struct VdmVtable {
    query_interface: usize,
    add_ref: usize,
    release: unsafe extern "system" fn(*mut VdmObject) -> u32,
    is_window_on_current: unsafe extern "system" fn(*mut VdmObject, HWND, *mut i32) -> i32,
    get_window_desktop_id: unsafe extern "system" fn(*mut VdmObject, HWND, *mut Guid) -> i32,
    move_window_to_desktop: unsafe extern "system" fn(*mut VdmObject, HWND, *const Guid) -> i32,
}

#[repr(C)]
struct VdmObject {
    vtable: *const VdmVtable,
}

struct Vdm(*mut VdmObject);

impl Drop for Vdm {
    fn drop(&mut self) {
        unsafe {
            ((*(*self.0).vtable).release)(self.0);
        }
    }
}

enum VdmState {
    Untried,
    Unavailable,
    Ready(Vdm),
}

thread_local! {
    // COM interface pointers of an STA are only valid on the thread that created them, so the
    // manager lives per thread. The shell guard calls from one dedicated thread.
    static VDM: RefCell<VdmState> = const { RefCell::new(VdmState::Untried) };
}

fn create_vdm() -> VdmState {
    unsafe {
        // S_OK, S_FALSE (already initialised) and RPC_E_CHANGED_MODE (MTA thread) all leave COM
        // usable on this thread; the call is not balanced because the thread lives on.
        CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32);
        let mut object: *mut c_void = null_mut();
        let hr = CoCreateInstance(
            (&CLSID_VIRTUAL_DESKTOP_MANAGER as *const Guid).cast(),
            null_mut(),
            CLSCTX_ALL,
            (&IID_VIRTUAL_DESKTOP_MANAGER as *const Guid).cast(),
            &mut object,
        );
        if hr < 0 || object.is_null() {
            VdmState::Unavailable
        } else {
            VdmState::Ready(Vdm(object.cast()))
        }
    }
}

/// The real desktop host. Cheap to construct and `Send + Sync`: all state is per call or
/// per thread.
#[derive(Clone, Copy, Debug)]
pub struct WindowsDesktopHost {
    own_desktop_is_exam: bool,
}

impl WindowsDesktopHost {
    /// `own_desktop_is_exam`: this process runs on the separate exam desktop, so app windows of
    /// the normal `Default` desktop are enumerated as well.
    pub fn new(own_desktop_is_exam: bool) -> Self {
        Self {
            own_desktop_is_exam,
        }
    }

    /// Detects the desktop of the calling thread.
    pub fn detect() -> Self {
        Self::new(current_thread_desktop_name().eq_ignore_ascii_case(EXAM_DESKTOP_NAME))
    }

    /// Every top-level window of this desktop and, on the exam desktop, of `Default` too.
    fn all_windows(&self) -> Vec<isize> {
        let mut list: Vec<isize> = Vec::new();
        unsafe {
            EnumWindows(Some(collect_window), &mut list as *mut Vec<isize> as LPARAM);
            if self.own_desktop_is_exam {
                let desk = default_desktop();
                if !desk.is_null() {
                    EnumDesktopWindows(
                        desk,
                        Some(collect_window),
                        &mut list as *mut Vec<isize> as LPARAM,
                    );
                }
            }
        }
        list
    }

    fn owner_pids_of(window: HWND) -> Vec<u32> {
        let class = class_of(window);
        let top_pid = pid_of(window);
        let mut children: Vec<(u32, String)> = Vec::new();
        if class == FRAME_CLASS {
            unsafe {
                EnumChildWindows(
                    window,
                    Some(collect_child),
                    &mut children as *mut Vec<(u32, String)> as LPARAM,
                );
            }
        }
        owner_pids(top_pid, &class, &children)
    }

    fn app_window(window: HWND) -> bool {
        unsafe {
            if IsWindowVisible(window) == 0 || !GetWindow(window, GW_OWNER).is_null() {
                return false;
            }
            let ex = GetWindowLongPtrW(window, GWL_EXSTYLE) as u32;
            if ex & WS_EX_TOOLWINDOW != 0 && ex & WS_EX_APPWINDOW == 0 {
                return false;
            }
        }
        has_area(window)
    }
}

impl DesktopHost for WindowsDesktopHost {
    fn top_level_windows(&self) -> Vec<WindowEntry> {
        let mut handles: Vec<isize> = Vec::new();
        unsafe {
            EnumWindows(
                Some(collect_window),
                &mut handles as *mut Vec<isize> as LPARAM,
            );
        }
        handles
            .into_iter()
            .map(|h| {
                let w = hwnd(h);
                WindowEntry {
                    hwnd: h,
                    pid: pid_of(w),
                    class: class_of(w),
                    visible: unsafe { IsWindowVisible(w) } != 0,
                    has_area: has_area(w),
                }
            })
            .collect()
    }

    fn diagnose(&self) -> String {
        let own = current_thread_desktop_name();
        let mut text = format!("thread desktop={own:?} flag={}", self.own_desktop_is_exam);
        unsafe {
            let mut here: Vec<isize> = Vec::new();
            EnumWindows(Some(collect_window), &mut here as *mut Vec<isize> as LPARAM);
            let apps_here = here.iter().filter(|h| Self::app_window(hwnd(**h))).count();
            text.push_str(&format!(" enum_windows={} app={apps_here}", here.len()));
            let desk = default_desktop();
            if desk.is_null() {
                text.push_str(&format!(
                    " open_default_failed={}",
                    windows_sys::Win32::Foundation::GetLastError()
                ));
            } else {
                let mut there: Vec<isize> = Vec::new();
                let ok = EnumDesktopWindows(
                    desk,
                    Some(collect_window),
                    &mut there as *mut Vec<isize> as LPARAM,
                );
                let apps_there = there.iter().filter(|h| Self::app_window(hwnd(**h))).count();
                let pids: Vec<String> = there
                    .iter()
                    .filter(|h| Self::app_window(hwnd(**h)))
                    .map(|h| format!("{}:{}", pid_of(hwnd(*h)), class_of(hwnd(*h))))
                    .collect();
                text.push_str(&format!(
                    " default_ok={ok} default_windows={} default_app={apps_there} [{}]",
                    there.len(),
                    pids.join(" ")
                ));
            }
        }
        text.push_str(&format!(
            " all_windows={} inner_pids={:?}",
            self.all_windows().len(),
            self.app_window_pids()
        ));
        text
    }

    fn app_window_pids(&self) -> BTreeSet<u32> {
        let mut pids = BTreeSet::new();
        for h in self.all_windows() {
            let w = hwnd(h);
            if !Self::app_window(w) || pid_of(w) == 0 {
                continue;
            }
            pids.extend(Self::owner_pids_of(w));
        }
        pids
    }

    fn app_windows_of(&self, pid: u32, include_hidden: bool) -> Vec<Hwnd> {
        let mut list = Vec::new();
        for h in self.all_windows() {
            let w = hwnd(h);
            let owner = pid_of(w);
            if owner == 0 {
                continue;
            }
            if owner == pid {
                if (Self::app_window(w) || include_hidden)
                    && unsafe { GetWindow(w, GW_OWNER) }.is_null()
                {
                    list.push(h);
                }
                continue;
            }
            // A UWP app: the frame is owned by ApplicationFrameHost; WM_CLOSE goes to the frame.
            if Self::app_window(w) && Self::owner_pids_of(w).contains(&pid) {
                list.push(h);
            }
        }
        list
    }

    fn is_app_window(&self, window: Hwnd) -> bool {
        Self::app_window(hwnd(window))
    }

    fn is_window(&self, window: Hwnd) -> bool {
        unsafe { IsWindow(hwnd(window)) != 0 }
    }

    fn is_visible(&self, window: Hwnd) -> bool {
        unsafe { IsWindowVisible(hwnd(window)) != 0 }
    }

    fn hide(&self, window: Hwnd) {
        unsafe {
            ShowWindow(hwnd(window), SW_HIDE);
        }
    }

    fn show_no_activate(&self, window: Hwnd) {
        unsafe {
            ShowWindow(hwnd(window), SW_SHOWNA);
        }
    }

    fn show(&self, window: Hwnd) {
        unsafe {
            ShowWindow(hwnd(window), SW_SHOW);
        }
    }

    fn post_close(&self, window: Hwnd) {
        unsafe {
            PostMessageW(hwnd(window), WM_CLOSE, 0, 0);
        }
    }

    fn taskbar_windows(&self) -> Vec<Hwnd> {
        let mut found = Vec::new();
        for class in ["Shell_TrayWnd", "Shell_SecondaryTrayWnd"] {
            let name = wide(class);
            let mut current: HWND = null_mut();
            for _ in 0..MAX_TASKBARS {
                current = unsafe { FindWindowExW(null_mut(), current, name.as_ptr(), null()) };
                if current.is_null() {
                    break;
                }
                found.push(current as isize);
            }
        }
        found
    }

    fn foreground(&self) -> Option<ForegroundInfo> {
        let window = unsafe { GetForegroundWindow() };
        if window.is_null() {
            return None;
        }
        Some(ForegroundInfo {
            hwnd: window as isize,
            pid: pid_of(window),
            class: class_of(window),
        })
    }

    /// H4: a bare `SetForegroundWindow` from a worker thread usually fails Windows'
    /// foreground-lock rules. Attach to the foreground thread's input queue, raise, detach,
    /// verify and retry once (falling back to `SwitchToThisWindow`).
    fn force_foreground(&self, window: Hwnd) -> bool {
        let target = hwnd(window);
        unsafe {
            for _ in 0..2 {
                let fg = GetForegroundWindow();
                if fg == target {
                    return true;
                }
                let mine = GetCurrentThreadId();
                let theirs = if fg.is_null() {
                    0
                } else {
                    GetWindowThreadProcessId(fg, null_mut())
                };
                let attached =
                    theirs != 0 && theirs != mine && AttachThreadInput(mine, theirs, 1) != 0;
                BringWindowToTop(target);
                SetForegroundWindow(target);
                SetWindowPos(
                    target,
                    HWND_TOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
                );
                if attached {
                    AttachThreadInput(mine, theirs, 0);
                }
                if GetForegroundWindow() == target {
                    return true;
                }
                SwitchToThisWindow(target, 1);
            }
            GetForegroundWindow() == target
        }
    }

    fn restore(&self, window: Hwnd) {
        unsafe {
            ShowWindow(hwnd(window), SW_RESTORE);
        }
    }

    fn cover_target(&self, window: Hwnd) -> Rect {
        screen::cover_target(window)
    }

    fn window_rect(&self, window: Hwnd) -> Option<Rect> {
        screen::window_rect(window)
    }

    fn place_topmost(&self, window: Hwnd, rect: Rect) -> bool {
        if window == 0 || rect.is_empty() {
            return false;
        }
        unsafe {
            SetWindowPos(
                hwnd(window),
                HWND_TOPMOST,
                rect.left(),
                rect.top(),
                rect.width(),
                rect.height(),
                SWP_SHOWWINDOW | SWP_NOACTIVATE,
            ) != 0
        }
    }

    fn follow_current_virtual_desktop(&self, window: Hwnd) -> Option<i32> {
        if window == 0 || self.own_desktop_is_exam {
            return None; // Explorer's virtual desktops do not exist on the exam desktop
        }
        VDM.with(|cell| {
            if matches!(*cell.borrow(), VdmState::Untried) {
                *cell.borrow_mut() = create_vdm();
            }
            let state = cell.borrow();
            let VdmState::Ready(vdm) = &*state else {
                return None;
            };
            let me = hwnd(window);
            unsafe {
                let table = &*(*vdm.0).vtable;
                let mut on_current = 0i32;
                if (table.is_window_on_current)(vdm.0, me, &mut on_current) != 0 || on_current != 0
                {
                    return None;
                }
                // The user switched desktops: take the desktop id of the foreground window and
                // move our own window there.
                let fg = GetForegroundWindow();
                if fg.is_null() {
                    return None;
                }
                let mut id = Guid {
                    data1: 0,
                    data2: 0,
                    data3: 0,
                    data4: [0; 8],
                };
                if (table.get_window_desktop_id)(vdm.0, fg, &mut id) != 0
                    || (id.data1 == 0 && id.data2 == 0 && id.data3 == 0 && id.data4 == [0; 8])
                {
                    return None;
                }
                Some((table.move_window_to_desktop)(vdm.0, me, &id))
            }
        })
    }

    fn send_self_escape(&self) -> u64 {
        u64::from(fp_windows::keyboard::send_self_escape().is_ok())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn child(pid: u32, class: &str) -> (u32, String) {
        (pid, class.to_owned())
    }

    #[test]
    fn plain_window_stands_for_its_own_pid() {
        assert_eq!(
            owner_pids(7, "Notepad", &[child(9, CORE_WINDOW_CLASS)]),
            vec![7]
        );
    }

    #[test]
    fn frame_window_adds_core_window_children_of_other_processes() {
        let kids = [
            child(7, CORE_WINDOW_CLASS),
            child(42, CORE_WINDOW_CLASS),
            child(43, "Other"),
        ];
        assert_eq!(owner_pids(7, FRAME_CLASS, &kids), vec![7, 42]);
        assert_eq!(owner_pids(7, FRAME_CLASS, &[]), vec![7]);
    }

    #[test]
    fn class_match_is_exact() {
        assert_eq!(
            owner_pids(7, "applicationframewindow", &[child(42, CORE_WINDOW_CLASS)]),
            vec![7]
        );
    }

    #[test]
    fn enumeration_does_not_panic_and_is_consistent() {
        let host = WindowsDesktopHost::detect();
        let windows = host.top_level_windows();
        for entry in windows.iter().take(50) {
            assert_eq!(
                host.is_visible(entry.hwnd),
                entry.visible || !host.is_window(entry.hwnd)
            );
        }
        let _ = host.app_window_pids();
        let _ = host.taskbar_windows();
        let _ = host.foreground();
        let _ = host.window_rect(0);
        assert!(host.app_windows_of(0, true).is_empty());
    }

    #[test]
    fn invalid_window_operations_are_harmless() {
        let host = WindowsDesktopHost::new(false);
        assert!(!host.is_window(0));
        assert!(!host.is_app_window(0));
        assert!(!host.place_topmost(0, Rect::new(0, 0, 10, 10).unwrap()));
        assert!(host.follow_current_virtual_desktop(0).is_none());
        host.hide(0);
        host.show(0);
        host.show_no_activate(0);
        host.restore(0);
        host.post_close(0);
    }

    #[test]
    fn exam_desktop_host_has_no_virtual_desktops() {
        assert!(
            WindowsDesktopHost::new(true)
                .follow_current_virtual_desktop(1)
                .is_none()
        );
    }

    #[test]
    fn thread_desktop_name_is_readable() {
        let name = current_thread_desktop_name();
        assert!(!name.contains('\0'));
    }
}
