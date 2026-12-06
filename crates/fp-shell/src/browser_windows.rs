use std::collections::BTreeSet;
use windows::Win32::Foundation::{HWND, LPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, EnumWindows, GetClassNameW, GetWindowThreadProcessId, IsWindowVisible,
};
use windows::core::BOOL;

pub struct BrowserWindow {
    pub handle: isize,
    pub class: String,
    pub children: Vec<String>,
}

struct Scan<'a> {
    processes: &'a BTreeSet<u32>,
    windows: Vec<BrowserWindow>,
}

fn class_name(hwnd: HWND) -> String {
    let mut text = [0u16; 256];
    let count = unsafe { GetClassNameW(hwnd, &mut text) };
    String::from_utf16_lossy(&text[..count.max(0) as usize])
}

unsafe extern "system" fn child(hwnd: HWND, data: LPARAM) -> BOOL {
    let classes = unsafe { &mut *(data.0 as *mut Vec<String>) };
    if classes.len() < 128 {
        classes.push(class_name(hwnd));
        BOOL(1)
    } else {
        BOOL(0)
    }
}

unsafe extern "system" fn top(hwnd: HWND, data: LPARAM) -> BOOL {
    let scan = unsafe { &mut *(data.0 as *mut Scan<'_>) };
    if scan.windows.len() >= 128 {
        return BOOL(0);
    }
    let mut process = 0;
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut process));
    }
    if scan.processes.contains(&process) && unsafe { IsWindowVisible(hwnd).as_bool() } {
        let mut children = Vec::new();
        unsafe {
            let _ = EnumChildWindows(
                Some(hwnd),
                Some(child),
                LPARAM((&mut children as *mut Vec<String>) as isize),
            );
        }
        scan.windows.push(BrowserWindow {
            handle: hwnd.0 as isize,
            class: class_name(hwnd),
            children,
        });
    }
    BOOL(1)
}

pub fn observe(processes: &BTreeSet<u32>) -> Vec<BrowserWindow> {
    let mut scan = Scan {
        processes,
        windows: Vec::new(),
    };
    unsafe {
        let _ = EnumWindows(Some(top), LPARAM((&mut scan as *mut Scan<'_>) as isize));
    }
    scan.windows
}
