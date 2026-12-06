//! Physical-pixel screen measurement and placement (C# `ScreenRects`).
//!
//! The process is PerMonitorV2-aware, so on any thread that keeps the process default these
//! calls measure and place in physical pixels.

use fp_core::screen::{self as geometry, Rect};
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::null_mut;
use windows_sys::Win32::Foundation::{HWND, POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    ClientToScreen, EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTONEAREST,
    MONITORINFO, MonitorFromWindow,
};
use windows_sys::Win32::UI::HiDpi::{
    GetAwarenessFromDpiAwarenessContext, GetDpiForWindow, GetThreadDpiAwarenessContext,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetClientRect, GetSystemMetrics, GetWindowRect, HWND_TOPMOST, SM_CXVIRTUALSCREEN,
    SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SWP_FRAMECHANGED, SWP_NOACTIVATE,
    SWP_NOOWNERZORDER, SWP_NOZORDER, SWP_SHOWWINDOW, SetWindowPos,
};

pub(crate) fn hwnd(h: isize) -> HWND {
    h as HWND
}

/// A rectangle from Win32 edges; `None` when the numbers cannot be a rectangle.
fn rect(r: &RECT) -> Option<Rect> {
    Rect::from_ltrb(r.left, r.top, r.right, r.bottom).ok()
}

/// The whole virtual screen (all monitors).
pub fn virtual_screen() -> Rect {
    unsafe {
        Rect::new(
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        )
        .unwrap_or_default()
    }
}

unsafe extern "system" fn collect_monitor(
    _monitor: HMONITOR,
    _dc: HDC,
    area: *mut RECT,
    data: isize,
) -> i32 {
    if !area.is_null() && data != 0 {
        let list = unsafe { &mut *(data as *mut Vec<Rect>) };
        if let Some(area) = rect(unsafe { &*area }) {
            list.push(area);
        }
    }
    1
}

/// Every monitor Windows enumerates now (full areas, physical pixels), negative origins included.
pub fn all_monitors() -> Vec<Rect> {
    let mut list: Vec<Rect> = Vec::new();
    unsafe {
        EnumDisplayMonitors(
            null_mut(),
            std::ptr::null(),
            Some(collect_monitor),
            &mut list as *mut Vec<Rect> as isize,
        );
    }
    list
}

/// The window's client area in screen pixels.
pub fn client_screen_rect(window: isize) -> Option<Rect> {
    let mut client = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    let mut origin = POINT { x: 0, y: 0 };
    unsafe {
        if GetClientRect(hwnd(window), &mut client) == 0
            || ClientToScreen(hwnd(window), &mut origin) == 0
        {
            return None;
        }
    }
    Rect::new(
        origin.x,
        origin.y,
        client.right.checked_sub(client.left)?,
        client.bottom.checked_sub(client.top)?,
    )
    .ok()
}

/// The monitor nearest to the window: `(full area, work area)`.
pub fn monitor_of(window: isize) -> Option<(Rect, Rect)> {
    unsafe {
        let monitor = MonitorFromWindow(hwnd(window), MONITOR_DEFAULTTONEAREST);
        if monitor.is_null() {
            return None;
        }
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(monitor, &mut info) == 0 {
            return None;
        }
        Some((rect(&info.rcMonitor)?, rect(&info.rcWork)?))
    }
}

/// The window's DPI (96 = 100 %); 96 when unknown.
pub fn dpi_of(window: isize) -> u32 {
    match unsafe { GetDpiForWindow(hwnd(window)) } {
        0 => 96,
        dpi => dpi,
    }
}

/// The window's current outer rectangle.
pub fn window_rect(window: isize) -> Option<Rect> {
    let mut r: RECT = unsafe { std::mem::zeroed() };
    if unsafe { GetWindowRect(hwnd(window), &mut r) } == 0 {
        return None;
    }
    rect(&r)
}

/// Move/size the window in physical pixels. `topmost`: `HWND_TOPMOST` (and frame recompute and
/// show); otherwise keep the z-order.
pub fn place(window: isize, target: Rect, topmost: bool) -> bool {
    if window == 0 || target.is_empty() {
        return false;
    }
    let flags = SWP_NOACTIVATE
        | if topmost {
            SWP_FRAMECHANGED | SWP_SHOWWINDOW
        } else {
            SWP_NOZORDER | SWP_NOOWNERZORDER
        };
    let after: HWND = if topmost { HWND_TOPMOST } else { null_mut() };
    unsafe {
        SetWindowPos(
            hwnd(window),
            after,
            target.left(),
            target.top(),
            target.width(),
            target.height(),
            flags,
        ) != 0
    }
}

/// The calling thread's DPI awareness: 0 unaware, 1 system, 2 per-monitor; -1 when unknown.
pub fn thread_dpi_awareness() -> i32 {
    unsafe {
        let context: *mut c_void = GetThreadDpiAwarenessContext();
        if context.is_null() {
            return -1;
        }
        GetAwarenessFromDpiAwarenessContext(context)
    }
}

/// The rectangle a lock or preview window must cover, in physical pixels.
pub fn cover_target(window: isize) -> Rect {
    let own = if window == 0 {
        None
    } else {
        monitor_of(window).map(|(monitor, _)| monitor)
    };
    let virtual_screen = Some(virtual_screen()).filter(|area| !area.is_empty());
    geometry::cover_target(virtual_screen, &all_monitors(), own).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metrics_are_positive() {
        // A headless runner may have no display; then everything must degrade, not panic.
        let virtual_area = virtual_screen();
        let monitors = all_monitors();
        if !monitors.is_empty() {
            assert!(!virtual_area.is_empty() || monitors.iter().any(|m| !m.is_empty()));
            assert!(!cover_target(0).is_empty());
        }
        assert!(monitor_of(0).is_none() || !monitors.is_empty());
    }

    #[test]
    fn invalid_window_degrades_safely() {
        assert!(window_rect(0).is_none());
        assert!(client_screen_rect(0).is_none());
        assert_eq!(dpi_of(0), 96);
        assert!(!place(0, Rect::new(0, 0, 10, 10).unwrap(), true));
        assert!(!place(1, Rect::default(), false));
        assert!(thread_dpi_awareness() >= -1);
    }
}
