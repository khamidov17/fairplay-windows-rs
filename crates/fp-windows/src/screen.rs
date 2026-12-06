use fp_core::screen::{self, GeometryError, Rect};
use std::marker::PhantomData;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;
use windows_sys::Win32::Foundation::{GetLastError, HWND, LPARAM, POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    ClientToScreen, EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTONEAREST,
    MONITORINFO, MonitorFromWindow,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcessId, GetCurrentThreadId};
use windows_sys::Win32::UI::HiDpi::{
    AreDpiAwarenessContextsEqual, DPI_AWARENESS_CONTEXT,
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow, GetThreadDpiAwarenessContext,
    GetWindowDpiAwarenessContext, SetThreadDpiAwarenessContext,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetClientRect, GetSystemMetrics, GetWindowRect, GetWindowThreadProcessId, IsWindow,
    SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScreenError {
    Windows(u32),
    Geometry(GeometryError),
    InvalidWindow,
    Limit,
    NoMonitors,
    DpiContext,
    DpiRestoration,
}
impl From<GeometryError> for ScreenError {
    fn from(value: GeometryError) -> Self {
        Self::Geometry(value)
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Monitor {
    pub bounds: Rect,
    pub work: Rect,
    pub primary: bool,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Window {
    pub bounds: Rect,
    pub client: Rect,
    pub monitor: Monitor,
    pub dpi: u32,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Measurement {
    pub virtual_screen: Option<Rect>,
    pub monitors: Vec<Monitor>,
    pub window: Option<Window>,
    pub cover: Rect,
}

struct DpiScope {
    previous: Option<DPI_AWARENESS_CONTEXT>,
    thread_bound: PhantomData<Rc<()>>,
}
impl DpiScope {
    fn enter() -> Result<Self, ScreenError> {
        let previous =
            unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        if previous.is_null() {
            return Err(ScreenError::DpiContext);
        }
        let scope = Self {
            previous: Some(previous),
            thread_bound: PhantomData,
        };
        if unsafe {
            AreDpiAwarenessContextsEqual(
                GetThreadDpiAwarenessContext(),
                DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
            )
        } == 0
        {
            return Err(ScreenError::DpiContext);
        }
        Ok(scope)
    }
    fn restore(&mut self) -> Result<(), ScreenError> {
        let Some(previous) = self.previous else {
            return Ok(());
        };
        if unsafe { SetThreadDpiAwarenessContext(previous) }.is_null()
            || unsafe { AreDpiAwarenessContextsEqual(GetThreadDpiAwarenessContext(), previous) }
                == 0
        {
            return Err(ScreenError::DpiRestoration);
        }
        self.previous = None;
        Ok(())
    }
}
impl Drop for DpiScope {
    fn drop(&mut self) {
        let _ = self.restore();
    }
}

pub fn measure(window: Option<usize>) -> Result<Measurement, ScreenError> {
    let mut scope = DpiScope::enter()?;
    let result = measure_inner(window);
    scope.restore()?;
    result
}

fn measure_inner(window: Option<usize>) -> Result<Measurement, ScreenError> {
    let virtual_rect = Rect::new(
        unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) },
        unsafe { GetSystemMetrics(SM_YVIRTUALSCREEN) },
        unsafe { GetSystemMetrics(SM_CXVIRTUALSCREEN) },
        unsafe { GetSystemMetrics(SM_CYVIRTUALSCREEN) },
    )?;
    let virtual_screen = (!virtual_rect.is_empty()).then_some(virtual_rect);
    let mut state = MonitorScan {
        monitors: Vec::new(),
        error: None,
    };
    if unsafe {
        EnumDisplayMonitors(
            std::ptr::null_mut(),
            std::ptr::null(),
            Some(monitor_callback),
            std::ptr::from_mut(&mut state) as LPARAM,
        )
    } == 0
    {
        return Err(state.error.unwrap_or_else(last_error));
    }
    if let Some(error) = state.error {
        return Err(error);
    }
    if state.monitors.is_empty() {
        return Err(ScreenError::NoMonitors);
    }
    let window = window
        .map(|value| window_measure(value as HWND))
        .transpose()?;
    let monitors: Vec<_> = state
        .monitors
        .iter()
        .map(|monitor| monitor.bounds)
        .collect();
    let cover = screen::cover_target(
        virtual_screen,
        &monitors,
        window.as_ref().map(|window| window.monitor.bounds),
    )?;
    Ok(Measurement {
        virtual_screen,
        monitors: state.monitors,
        window,
        cover,
    })
}

fn window_measure(hwnd: HWND) -> Result<Window, ScreenError> {
    owned_window(hwnd)?;
    let mut bounds = RECT::default();
    let mut client = RECT::default();
    let mut origin = POINT::default();
    if unsafe { GetWindowRect(hwnd, &mut bounds) } == 0
        || unsafe { GetClientRect(hwnd, &mut client) } == 0
        || unsafe { ClientToScreen(hwnd, &mut origin) } == 0
    {
        return Err(last_error());
    }
    let bounds = rect(bounds)?;
    let client = rect(client)?;
    let client = Rect::new(origin.x, origin.y, client.width(), client.height())?;
    let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    if monitor.is_null() {
        return Err(last_error());
    }
    let monitor = monitor_info(monitor)?;
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    if !(48..=960).contains(&dpi) || bounds.is_empty() || client.is_empty() {
        return Err(ScreenError::InvalidWindow);
    }
    owned_window(hwnd)?;
    Ok(Window {
        bounds,
        client,
        monitor,
        dpi,
    })
}
fn owned_window(hwnd: HWND) -> Result<(), ScreenError> {
    let mut pid = 0;
    if hwnd.is_null()
        || unsafe { IsWindow(hwnd) } == 0
        || unsafe { GetWindowThreadProcessId(hwnd, &mut pid) } != unsafe { GetCurrentThreadId() }
        || pid != unsafe { GetCurrentProcessId() }
    {
        return Err(ScreenError::InvalidWindow);
    }
    if unsafe {
        AreDpiAwarenessContextsEqual(
            GetWindowDpiAwarenessContext(hwnd),
            DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        )
    } == 0
    {
        return Err(ScreenError::DpiContext);
    }
    Ok(())
}
fn rect(value: RECT) -> Result<Rect, ScreenError> {
    Ok(Rect::from_ltrb(
        value.left,
        value.top,
        value.right,
        value.bottom,
    )?)
}
fn monitor_info(handle: HMONITOR) -> Result<Monitor, ScreenError> {
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if unsafe { GetMonitorInfoW(handle, &mut info) } == 0 {
        return Err(last_error());
    }
    let bounds = rect(info.rcMonitor)?;
    let work = rect(info.rcWork)?;
    if bounds.is_empty() || work.is_empty() || !bounds.contains(work) {
        return Err(ScreenError::Geometry(GeometryError::Invalid));
    }
    Ok(Monitor {
        bounds,
        work,
        primary: info.dwFlags & 1 != 0,
    })
}
struct MonitorScan {
    monitors: Vec<Monitor>,
    error: Option<ScreenError>,
}
unsafe extern "system" fn monitor_callback(
    handle: HMONITOR,
    _: HDC,
    _: *mut RECT,
    parameter: LPARAM,
) -> i32 {
    let state = unsafe { &mut *(parameter as *mut MonitorScan) };
    let result = catch_unwind(AssertUnwindSafe(|| {
        if state.monitors.len() >= 64 {
            return Err(ScreenError::Limit);
        }
        state.monitors.push(monitor_info(handle)?);
        Ok(())
    }));
    match result {
        Ok(Ok(())) => 1,
        Ok(Err(error)) => {
            state.error = Some(error);
            0
        }
        Err(_) => {
            state.error = Some(ScreenError::Limit);
            0
        }
    }
}
fn last_error() -> ScreenError {
    ScreenError::Windows(unsafe { GetLastError() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand_core::{OsRng, RngCore};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::StationsAndDesktops::{
        CloseDesktop, CreateDesktopW, DESKTOP_CREATEWINDOW, DESKTOP_READOBJECTS,
        DESKTOP_WRITEOBJECTS, SetThreadDesktop,
    };
    use windows_sys::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_UNAWARE;
    use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WS_POPUP};
    use windows_sys::core::w;

    #[test]
    fn actual_monitors_are_measured_and_original_thread_dpi_is_restored_on_both_paths() {
        std::thread::spawn(|| {
            assert!(
                !unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_UNAWARE) }.is_null()
            );
            let measured = measure(None).unwrap();
            assert!(!measured.monitors.is_empty());
            for monitor in measured.monitors {
                assert!(measured.cover.contains(monitor.bounds));
                assert!(monitor.bounds.contains(monitor.work));
            }
            assert_ne!(
                unsafe {
                    AreDpiAwarenessContextsEqual(
                        GetThreadDpiAwarenessContext(),
                        DPI_AWARENESS_CONTEXT_UNAWARE,
                    )
                },
                0
            );
            assert_eq!(measure(Some(0)), Err(ScreenError::InvalidWindow));
            assert_ne!(
                unsafe {
                    AreDpiAwarenessContextsEqual(
                        GetThreadDpiAwarenessContext(),
                        DPI_AWARENESS_CONTEXT_UNAWARE,
                    )
                },
                0
            );
        })
        .join()
        .unwrap();
    }

    #[test]
    fn private_non_input_desktop_window_reports_actual_outer_client_monitor_and_dpi() {
        let name: Vec<u16> = format!("FairPlayScreen-{}-{}", std::process::id(), OsRng.next_u64())
            .encode_utf16()
            .chain(Some(0))
            .collect();
        let desktop = unsafe {
            CreateDesktopW(
                name.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                0,
                DESKTOP_CREATEWINDOW | DESKTOP_READOBJECTS | DESKTOP_WRITEOBJECTS,
                std::ptr::null(),
            )
        };
        assert!(!desktop.is_null());
        let raw = desktop as usize;
        let outcome = std::thread::spawn(move || {
            assert_ne!(unsafe { SetThreadDesktop(raw as _) }, 0);
            let create = || unsafe {
                CreateWindowExW(
                    0,
                    w!("STATIC"),
                    w!("Owned physical measurement"),
                    WS_POPUP,
                    23,
                    31,
                    640,
                    480,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    GetModuleHandleW(std::ptr::null()),
                    std::ptr::null(),
                )
            };
            assert!(
                !unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_UNAWARE) }.is_null()
            );
            let unaware = create();
            assert!(!unaware.is_null());
            assert_eq!(
                measure(Some(unaware as usize)),
                Err(ScreenError::DpiContext)
            );
            unsafe { DestroyWindow(unaware) };
            let mut dpi = DpiScope::enter().unwrap();
            let hwnd = create();
            assert!(!hwnd.is_null());
            let measured = measure(Some(hwnd as usize));
            unsafe { DestroyWindow(hwnd) };
            let measured = measured.unwrap();
            let window = measured.window.unwrap();
            assert!(measured.cover.contains(window.monitor.bounds));
            assert!(window.bounds.contains(window.client));
            assert!(window.dpi >= 48);
            assert!(!window.bounds.is_empty());
            dpi.restore().unwrap();
        })
        .join();
        unsafe { CloseDesktop(desktop) };
        outcome.unwrap();
    }

    #[test]
    fn malformed_rects_and_enumeration_boundaries_cannot_become_coverage() {
        assert!(
            rect(RECT {
                left: i32::MIN,
                top: 0,
                right: i32::MAX,
                bottom: 1
            })
            .is_err()
        );
        let entry = Monitor {
            bounds: Rect::new(0, 0, 1, 1).unwrap(),
            work: Rect::new(0, 0, 1, 1).unwrap(),
            primary: false,
        };
        let mut scan = MonitorScan {
            monitors: vec![entry; 64],
            error: None,
        };
        assert_eq!(
            unsafe {
                monitor_callback(
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::from_mut(&mut scan) as LPARAM,
                )
            },
            0
        );
        assert_eq!(scan.error, Some(ScreenError::Limit));
    }
}
