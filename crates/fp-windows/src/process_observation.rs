use crate::runtime::{ProcessIdentity, ProcessWatch};
use fp_core::process_policy::{self, FRAME_CLASS};
use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs::OpenOptions;
use std::mem::{size_of, size_of_val};
use std::os::windows::ffi::OsStringExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Component, Path, PathBuf, Prefix};
use std::ptr::null_mut;
use windows_sys::Win32::Foundation::{
    ERROR_NO_MORE_FILES, ERROR_RESOURCE_DATA_NOT_FOUND, ERROR_RESOURCE_LANG_NOT_FOUND,
    ERROR_RESOURCE_NAME_NOT_FOUND, ERROR_RESOURCE_TYPE_NOT_FOUND, GetLastError, HWND,
    INVALID_HANDLE_VALUE, LPARAM, RECT, SetLastError,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ, GetFileVersionInfoSizeW, GetFileVersionInfoW,
    VerQueryValueW,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows_sys::Win32::System::StationsAndDesktops::{
    CloseDesktop, DESKTOP_ENUMERATE, DESKTOP_READOBJECTS, EnumDesktopWindows, HDESK, OpenDesktopW,
};
use windows_sys::Win32::System::Threading::{PROCESS_NAME_WIN32, QueryFullProcessImageNameW};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, EnumWindows, GW_OWNER, GWL_EXSTYLE, GetClassNameW, GetWindow,
    GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId, IsWindow, IsWindowVisible,
    WS_EX_APPWINDOW, WS_EX_TOOLWINDOW,
};
use windows_sys::core::w;

const MAX_PROCESSES: usize = 16_384;
const MAX_WINDOWS: usize = 8_192;
const MAX_VERSION_BYTES: usize = 1_048_576;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObservationError {
    Windows(u32),
    InvalidData,
    ChangedProcess,
    Limit,
    UnsupportedPath,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotProcess {
    pub pid: u32,
    pub parent_pid: u32,
    pub executable_name: String,
}

pub fn snapshot_processes() -> Result<Vec<SnapshotProcess>, ObservationError> {
    let raw = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if raw == INVALID_HANDLE_VALUE {
        return Err(last_error());
    }
    let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    if unsafe { Process32FirstW(handle.as_raw_handle(), &mut entry) } == 0 {
        return Err(last_error());
    }
    let mut rows = Vec::new();
    loop {
        if rows.len() == MAX_PROCESSES {
            return Err(ObservationError::Limit);
        }
        rows.push(SnapshotProcess {
            pid: entry.th32ProcessID,
            parent_pid: entry.th32ParentProcessID,
            executable_name: utf16_z(&entry.szExeFile)?,
        });
        if unsafe { Process32NextW(handle.as_raw_handle(), &mut entry) } == 0 {
            let error = unsafe { GetLastError() };
            if error == ERROR_NO_MORE_FILES {
                return Ok(rows);
            }
            return Err(ObservationError::Windows(error));
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct VersionIdentity {
    pub original_name: Option<String>,
    pub description: Option<String>,
    pub product: Option<String>,
}

impl std::fmt::Debug for VersionIdentity {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("VersionIdentity")
            .field("has_original", &self.original_name.is_some())
            .field("has_description", &self.description.is_some())
            .field("has_product", &self.product.is_some())
            .finish()
    }
}

#[derive(Clone)]
pub struct ProcessDetails {
    pub identity: ProcessIdentity,
    pub session_id: u32,
    pub image_path: PathBuf,
    pub version: Result<Option<VersionIdentity>, ObservationError>,
    /// Where the image is and whether it is Microsoft-signed (`crate::process_trust`).
    pub evidence: fp_core::process_trust::Evidence,
}

impl std::fmt::Debug for ProcessDetails {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ProcessDetails")
            .field("identity", &self.identity)
            .field("session_id", &self.session_id)
            .field("version", &self.version)
            .finish_non_exhaustive()
    }
}

pub fn inspect_process(snapshot: &SnapshotProcess) -> Result<ProcessDetails, ObservationError> {
    let process = ProcessWatch::open(snapshot.pid).map_err(map_io)?;
    let mut units = [0; 32_768];
    let mut length = units.len() as u32;
    if unsafe {
        QueryFullProcessImageNameW(
            process.raw_handle(),
            PROCESS_NAME_WIN32,
            units.as_mut_ptr(),
            &mut length,
        )
    } == 0
    {
        return Err(last_error());
    }
    if length == 0 || length as usize >= units.len() {
        return Err(ObservationError::InvalidData);
    }
    let image_path = PathBuf::from(OsString::from_wide(&units[..length as usize]));
    let image_name = image_path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or(ObservationError::InvalidData)?;
    if process_policy::normalize(image_name) != process_policy::normalize(&snapshot.executable_name)
    {
        return Err(ObservationError::ChangedProcess);
    }
    let mut session_id = 0;
    if unsafe { ProcessIdToSessionId(snapshot.pid, &mut session_id) } == 0 {
        return Err(last_error());
    }
    let version = version_identity(&image_path);
    let evidence = crate::process_trust::evidence_of(&image_path);
    if process.has_exited().map_err(map_io)? {
        return Err(ObservationError::ChangedProcess);
    }
    Ok(ProcessDetails {
        identity: process.identity(),
        session_id,
        image_path,
        version,
        evidence,
    })
}

fn map_io(error: std::io::Error) -> ObservationError {
    error
        .raw_os_error()
        .map_or(ObservationError::ChangedProcess, |code| {
            ObservationError::Windows(code as u32)
        })
}

fn version_identity(path: &Path) -> Result<Option<VersionIdentity>, ObservationError> {
    if !path.is_absolute()
        || !matches!(path.components().next(), Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
    {
        return Err(ObservationError::UnsupportedPath);
    }
    let file = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .map_err(map_io)?;
    crate::protected_file::reject_reparse(path).map_err(|_| ObservationError::UnsupportedPath)?;
    if !file.metadata().map_err(map_io)?.is_file() {
        return Err(ObservationError::InvalidData);
    }
    let path =
        crate::protected_file::wide(path.as_os_str()).map_err(|_| ObservationError::InvalidData)?;
    let bytes = unsafe { GetFileVersionInfoSizeW(path.as_ptr(), null_mut()) };
    if bytes == 0 {
        let error = unsafe { GetLastError() };
        return if matches!(
            error,
            ERROR_RESOURCE_DATA_NOT_FOUND
                | ERROR_RESOURCE_TYPE_NOT_FOUND
                | ERROR_RESOURCE_NAME_NOT_FOUND
                | ERROR_RESOURCE_LANG_NOT_FOUND
        ) {
            Ok(None)
        } else {
            Err(ObservationError::Windows(error))
        };
    }
    if bytes as usize > MAX_VERSION_BYTES {
        return Err(ObservationError::Limit);
    }
    let mut buffer = vec![0u32; (bytes as usize).div_ceil(4)];
    if unsafe { GetFileVersionInfoW(path.as_ptr(), 0, bytes, buffer.as_mut_ptr().cast()) } == 0 {
        return Err(last_error());
    }
    let mut translations = Vec::new();
    if let Some((pointer, length)) = version_query(&buffer, "\\VarFileInfo\\Translation")? {
        if !length.is_multiple_of(4) || length > 128 {
            return Err(ObservationError::InvalidData);
        }
        let data = checked_version_bytes(&buffer, pointer, length as usize)?;
        for entry in data.as_chunks::<4>().0 {
            translations.push((
                u16::from_le_bytes([entry[0], entry[1]]),
                u16::from_le_bytes([entry[2], entry[3]]),
            ));
        }
    }
    for fallback in [(0x0409, 0x04b0), (0x0409, 0x04e4)] {
        if !translations.contains(&fallback) {
            translations.push(fallback);
        }
    }
    let mut identity = VersionIdentity {
        original_name: None,
        description: None,
        product: None,
    };
    for (language, codepage) in translations {
        let prefix = format!("\\StringFileInfo\\{language:04x}{codepage:04x}\\");
        if identity.original_name.is_none() {
            let original = version_string(&buffer, &format!("{prefix}OriginalFilename"))?;
            let original = match original {
                Some(value) if !value.trim().is_empty() => Some(value),
                _ => version_string(&buffer, &format!("{prefix}InternalName"))?,
            };
            identity.original_name = original.and_then(|value| {
                Path::new(value.trim())
                    .file_stem()
                    .and_then(|stem| stem.to_str())
                    .filter(|name| !name.is_empty())
                    .map(str::to_owned)
            });
        }
        if identity.description.is_none() {
            identity.description = version_string(&buffer, &format!("{prefix}FileDescription"))?;
        }
        if identity.product.is_none() {
            identity.product = version_string(&buffer, &format!("{prefix}ProductName"))?;
        }
    }
    Ok(Some(identity))
}

fn version_query(buffer: &[u32], name: &str) -> Result<Option<(*const u8, u32)>, ObservationError> {
    let name: Vec<_> = name.encode_utf16().chain(Some(0)).collect();
    let mut pointer = null_mut();
    let mut length = 0;
    if unsafe {
        VerQueryValueW(
            buffer.as_ptr().cast(),
            name.as_ptr(),
            &mut pointer,
            &mut length,
        )
    } == 0
    {
        return Ok(None);
    }
    if pointer.is_null() {
        return Err(ObservationError::InvalidData);
    }
    Ok(Some((pointer.cast(), length)))
}

fn checked_version_bytes(
    buffer: &[u32],
    pointer: *const u8,
    length: usize,
) -> Result<&[u8], ObservationError> {
    let start = buffer.as_ptr() as usize;
    let offset = (pointer as usize)
        .checked_sub(start)
        .ok_or(ObservationError::InvalidData)?;
    if offset
        .checked_add(length)
        .is_none_or(|end| end > size_of_val(buffer))
    {
        return Err(ObservationError::InvalidData);
    }
    Ok(unsafe { std::slice::from_raw_parts(pointer, length) })
}

fn version_string(buffer: &[u32], name: &str) -> Result<Option<String>, ObservationError> {
    let Some((pointer, length)) = version_query(buffer, name)? else {
        return Ok(None);
    };
    if length == 0 {
        return Ok(None);
    }
    if length > 1_024 {
        return Err(ObservationError::Limit);
    }
    let bytes = checked_version_bytes(buffer, pointer, length as usize * 2)?;
    let units: Vec<_> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .collect();
    utf16_z(&units).map(Some)
}

fn utf16_z(units: &[u16]) -> Result<String, ObservationError> {
    let length = units
        .iter()
        .position(|unit| *unit == 0)
        .ok_or(ObservationError::InvalidData)?;
    String::from_utf16(&units[..length]).map_err(|_| ObservationError::InvalidData)
}

struct Desktop(HDESK);

impl Drop for Desktop {
    fn drop(&mut self) {
        unsafe {
            CloseDesktop(self.0);
        }
    }
}

#[derive(Default)]
struct WindowScan {
    visits: usize,
    pids: BTreeSet<u32>,
    error: Option<ObservationError>,
}

pub fn visible_window_owners(
    include_default_desktop: bool,
) -> Result<BTreeSet<u32>, ObservationError> {
    let mut state = WindowScan::default();
    unsafe {
        SetLastError(0);
    }
    if unsafe {
        EnumWindows(
            Some(window_callback),
            std::ptr::from_mut(&mut state) as LPARAM,
        )
    } == 0
    {
        return Err(state.error.unwrap_or_else(last_error));
    }
    if include_default_desktop {
        let handle =
            unsafe { OpenDesktopW(w!("Default"), 0, 0, DESKTOP_READOBJECTS | DESKTOP_ENUMERATE) };
        if handle.is_null() {
            return Err(last_error());
        }
        let desktop = Desktop(handle);
        if unsafe {
            EnumDesktopWindows(
                desktop.0,
                Some(window_callback),
                std::ptr::from_mut(&mut state) as LPARAM,
            )
        } == 0
        {
            return Err(state.error.unwrap_or_else(last_error));
        }
    }
    if let Some(error) = state.error {
        return Err(error);
    }
    Ok(state.pids)
}

unsafe extern "system" fn window_callback(hwnd: HWND, parameter: LPARAM) -> i32 {
    let state = unsafe { &mut *(parameter as *mut WindowScan) };
    let result = catch_unwind(AssertUnwindSafe(|| visit_window(hwnd, state)));
    match result {
        Ok(Ok(())) => 1,
        Ok(Err(error)) => {
            state.error = Some(error);
            0
        }
        Err(_) => {
            state.error = Some(ObservationError::InvalidData);
            0
        }
    }
}

fn visit_window(hwnd: HWND, state: &mut WindowScan) -> Result<(), ObservationError> {
    state.visits += 1;
    if state.visits > MAX_WINDOWS {
        return Err(ObservationError::Limit);
    }
    if !is_app_window(hwnd) {
        return Ok(());
    }
    let Some(pid) = window_pid(hwnd) else {
        return Ok(());
    };
    let class = window_class(hwnd)?;
    state.pids.insert(pid);
    if class != FRAME_CLASS {
        return Ok(());
    }
    let mut children = ChildScan {
        visits: 0,
        entries: Vec::new(),
        error: None,
    };
    unsafe {
        EnumChildWindows(
            hwnd,
            Some(child_callback),
            std::ptr::from_mut(&mut children) as LPARAM,
        );
    }
    if let Some(error) = children.error {
        return Err(error);
    }
    state.visits += children.visits;
    if state.visits > MAX_WINDOWS {
        return Err(ObservationError::Limit);
    }
    state.pids.extend(process_policy::window_owner_pids(
        pid,
        &class,
        &children.entries,
    ));
    Ok(())
}

struct ChildScan {
    visits: usize,
    entries: Vec<(u32, String)>,
    error: Option<ObservationError>,
}

unsafe extern "system" fn child_callback(hwnd: HWND, parameter: LPARAM) -> i32 {
    let state = unsafe { &mut *(parameter as *mut ChildScan) };
    let result = catch_unwind(AssertUnwindSafe(|| -> Result<(), ObservationError> {
        state.visits += 1;
        if state.visits > 512 {
            return Err(ObservationError::Limit);
        }
        if let Some(pid) = window_pid(hwnd) {
            state.entries.push((pid, window_class(hwnd)?));
        }
        Ok(())
    }));
    match result {
        Ok(Ok(())) => 1,
        Ok(Err(error)) => {
            state.error = Some(error);
            0
        }
        Err(_) => {
            state.error = Some(ObservationError::InvalidData);
            0
        }
    }
}

fn window_pid(hwnd: HWND) -> Option<u32> {
    let mut pid = 0;
    let thread = unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
    (thread != 0 && pid != 0).then_some(pid)
}

fn window_class(hwnd: HWND) -> Result<String, ObservationError> {
    let mut units = [0; 256];
    let length = unsafe { GetClassNameW(hwnd, units.as_mut_ptr(), units.len() as i32) };
    if length <= 0 {
        return if unsafe { IsWindow(hwnd) } == 0 {
            Ok(String::new())
        } else {
            Err(last_error())
        };
    }
    if length as usize >= units.len() - 1 {
        return Err(ObservationError::Limit);
    }
    String::from_utf16(&units[..length as usize]).map_err(|_| ObservationError::InvalidData)
}

pub(crate) fn is_app_window(hwnd: HWND) -> bool {
    if unsafe { IsWindowVisible(hwnd) } == 0 || !unsafe { GetWindow(hwnd, GW_OWNER) }.is_null() {
        return false;
    }
    let style = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) } as u32;
    if style & WS_EX_TOOLWINDOW != 0 && style & WS_EX_APPWINDOW == 0 {
        return false;
    }
    let mut rectangle = RECT::default();
    (unsafe { GetWindowRect(hwnd, &mut rectangle) }) != 0
        && rectangle.right > rectangle.left
        && rectangle.bottom > rectangle.top
}

fn last_error() -> ObservationError {
    ObservationError::Windows(unsafe { GetLastError() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand_core::{OsRng, RngCore};
    use windows_sys::Win32::System::StationsAndDesktops::{
        CreateDesktopW, DESKTOP_CREATEWINDOW, DESKTOP_WRITEOBJECTS, SetThreadDesktop,
    };
    use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, SW_HIDE, SetWindowLongPtrW, ShowWindow, WS_POPUP,
        WS_VISIBLE,
    };

    #[test]
    fn live_process_snapshot_and_metadata_use_the_same_creation_bound_handle() {
        let rows = snapshot_processes().unwrap();
        assert!(!rows.is_empty() && rows.len() <= MAX_PROCESSES);
        let current = rows
            .iter()
            .find(|row| row.pid == std::process::id())
            .unwrap();
        let details = inspect_process(current).unwrap();
        assert_eq!(
            details.identity,
            ProcessWatch::current().unwrap().identity()
        );
        assert!(details.image_path.is_absolute());
        let mut changed = current.clone();
        changed.executable_name = "different-process-name.exe".into();
        assert!(matches!(
            inspect_process(&changed),
            Err(ObservationError::ChangedProcess)
        ));
    }

    #[test]
    fn windows_command_processor_has_real_bounded_original_file_metadata() {
        let mut units = [0; 32_768];
        let length = unsafe { GetSystemDirectoryW(units.as_mut_ptr(), units.len() as u32) };
        assert!(length != 0 && (length as usize) < units.len());
        let path = PathBuf::from(OsString::from_wide(&units[..length as usize])).join("cmd.exe");
        let identity = version_identity(&path).unwrap().unwrap();
        assert_eq!(
            process_policy::normalize(identity.original_name.as_deref().unwrap()),
            "cmd"
        );
        assert!(identity.description.is_some());
        assert_eq!(
            version_identity(Path::new("relative.exe")),
            Err(ObservationError::UnsupportedPath)
        );
        assert_eq!(
            version_identity(Path::new(r"\\server\share\program.exe")),
            Err(ObservationError::UnsupportedPath)
        );
    }

    #[test]
    fn returned_resource_pointers_and_utf16_are_bounded_before_reading() {
        let buffer = [0x0000_0041u32; 4];
        let pointer = buffer.as_ptr().cast::<u8>();
        assert_eq!(
            checked_version_bytes(&buffer, pointer, 2).unwrap(),
            &[65, 0]
        );
        assert!(checked_version_bytes(&buffer, pointer, size_of_val(&buffer) + 1).is_err());
        assert!(checked_version_bytes(&buffer, pointer.wrapping_sub(1), 1).is_err());
        assert!(
            checked_version_bytes(&buffer, pointer.wrapping_add(size_of_val(&buffer)), 1).is_err()
        );
        assert!(checked_version_bytes(&buffer, pointer, usize::MAX).is_err());
        assert_eq!(utf16_z(&[65, 0]).unwrap(), "A");
        assert!(utf16_z(&[65]).is_err());
        assert!(utf16_z(&[0xd800, 0]).is_err());
        let details = ProcessDetails {
            identity: ProcessWatch::current().unwrap().identity(),
            session_id: 1,
            image_path: PathBuf::from(r"C:\Users\private-path-sentinel\app.exe"),
            version: Ok(Some(VersionIdentity {
                original_name: Some("private-resource-sentinel".into()),
                description: Some("private-resource-sentinel".into()),
                product: Some("private-resource-sentinel".into()),
            })),
            evidence: Default::default(),
        };
        let debug = format!("{details:?}");
        assert!(!debug.contains("private-path-sentinel"));
        assert!(!debug.contains("private-resource-sentinel"));
    }

    #[test]
    fn callbacks_abort_on_bounds_without_unwinding_into_windows() {
        let mut state = WindowScan {
            visits: MAX_WINDOWS,
            ..Default::default()
        };
        assert_eq!(
            unsafe { window_callback(null_mut(), std::ptr::from_mut(&mut state) as LPARAM) },
            0
        );
        assert_eq!(state.error, Some(ObservationError::Limit));
        let mut child = ChildScan {
            visits: 512,
            entries: Vec::new(),
            error: None,
        };
        assert_eq!(
            unsafe { child_callback(null_mut(), std::ptr::from_mut(&mut child) as LPARAM) },
            0
        );
        assert_eq!(child.error, Some(ObservationError::Limit));
    }

    #[test]
    fn visible_top_level_tool_and_hidden_windows_are_classified_on_private_desktop() {
        let name: Vec<_> = format!(
            "FairPlayProcessTest-{}-{}",
            std::process::id(),
            OsRng.next_u64()
        )
        .encode_utf16()
        .chain(Some(0))
        .collect();
        let handle = unsafe {
            CreateDesktopW(
                name.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                0,
                DESKTOP_CREATEWINDOW
                    | DESKTOP_ENUMERATE
                    | DESKTOP_READOBJECTS
                    | DESKTOP_WRITEOBJECTS,
                std::ptr::null(),
            )
        };
        assert!(!handle.is_null());
        let desktop = Desktop(handle);
        let handle = handle as usize;
        std::thread::spawn(move || {
            assert_ne!(unsafe { SetThreadDesktop(handle as _) }, 0);
            struct Window(HWND);
            impl Drop for Window {
                fn drop(&mut self) {
                    unsafe {
                        DestroyWindow(self.0);
                    }
                }
            }
            let raw = unsafe {
                CreateWindowExW(
                    0,
                    w!("STATIC"),
                    w!("FairPlay observation test"),
                    WS_POPUP | WS_VISIBLE,
                    0,
                    0,
                    200,
                    50,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    std::ptr::null(),
                )
            };
            assert!(!raw.is_null());
            let window = Window(raw);
            assert!(is_app_window(window.0));
            assert!(
                visible_window_owners(false)
                    .unwrap()
                    .contains(&std::process::id())
            );
            unsafe {
                SetWindowLongPtrW(window.0, GWL_EXSTYLE, WS_EX_TOOLWINDOW as isize);
            }
            assert!(!is_app_window(window.0));
            assert!(
                !visible_window_owners(false)
                    .unwrap()
                    .contains(&std::process::id())
            );
            unsafe {
                SetWindowLongPtrW(
                    window.0,
                    GWL_EXSTYLE,
                    (WS_EX_TOOLWINDOW | WS_EX_APPWINDOW) as isize,
                );
            }
            assert!(is_app_window(window.0));
            unsafe {
                ShowWindow(window.0, SW_HIDE);
            }
            assert!(!is_app_window(window.0));
        })
        .join()
        .unwrap();
        drop(desktop);
    }
}
