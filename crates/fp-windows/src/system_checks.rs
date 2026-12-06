use std::{
    fmt,
    mem::size_of_val,
    ptr::{null, null_mut},
};

use fp_core::checks;
use windows_sys::{
    Win32::{
        Devices::Display::{
            DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO, GetDisplayConfigBufferSizes,
            QDC_ONLY_ACTIVE_PATHS, QueryDisplayConfig,
        },
        Foundation::{
            ERROR_FILE_NOT_FOUND, ERROR_INSUFFICIENT_BUFFER, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS,
            GetLastError,
        },
        Graphics::Gdi::DISPLAYCONFIG_PATH_ACTIVE,
        NetworkManagement::{
            IpHelper::{FreeMibTable, GetIfTable2, IF_TYPE_SOFTWARE_LOOPBACK, MIB_IF_TABLE2},
            Ndis::IfOperStatusUp,
        },
        System::{
            Environment::ExpandEnvironmentStringsW,
            Registry::{
                HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_ENUMERATE_SUB_KEYS,
                KEY_QUERY_VALUE, KEY_WOW64_64KEY, REG_EXPAND_SZ, REG_MULTI_SZ, REG_SZ,
                RRF_RT_REG_MULTI_SZ, RRF_RT_REG_SZ, RRF_SUBKEY_WOW6464KEY, RegCloseKey,
                RegEnumKeyExW, RegEnumValueW, RegGetValueW, RegOpenKeyExW,
            },
            RemoteDesktop::{ProcessIdToSessionId, WTSGetActiveConsoleSessionId},
            StationsAndDesktops::{
                CloseDesktop, DESKTOP_READOBJECTS, GetThreadDesktop, GetUserObjectInformationW,
                HDESK, OpenInputDesktop, UOI_NAME,
            },
            SystemInformation::GetWindowsDirectoryW,
            Threading::{GetCurrentProcessId, GetCurrentThreadId},
        },
        UI::WindowsAndMessaging::{GetSystemMetrics, SM_CMONITORS, SM_REMOTESESSION},
    },
    core::w,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeError {
    Unavailable(u32),
    InvalidData,
    Limit,
}

impl fmt::Display for ProbeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unavailable(code) => write!(f, "system observation unavailable ({code})"),
            Self::InvalidData => f.write_str("system observation invalid"),
            Self::Limit => f.write_str("system observation exceeded bounds"),
        }
    }
}

impl std::error::Error for ProbeError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisplayObservation {
    pub count: Result<u32, ProbeError>,
    pub remote: bool,
    pub mirrored: Result<bool, ProbeError>,
}

pub fn displays() -> DisplayObservation {
    let count = unsafe { GetSystemMetrics(SM_CMONITORS) };
    DisplayObservation {
        count: u32::try_from(count)
            .ok()
            .filter(|count| *count > 0)
            .ok_or(ProbeError::InvalidData),
        remote: unsafe { GetSystemMetrics(SM_REMOTESESSION) != 0 },
        mirrored: mirrored_display(),
    }
}

fn mirrored_display() -> Result<bool, ProbeError> {
    for _ in 0..3 {
        let (mut paths_len, mut modes_len) = (0, 0);
        let result = unsafe {
            GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut paths_len, &mut modes_len)
        };
        if result != ERROR_SUCCESS {
            return Err(ProbeError::Unavailable(result));
        }
        if paths_len > 256 || modes_len > 1_024 {
            return Err(ProbeError::Limit);
        }
        if paths_len == 0 {
            return Err(ProbeError::InvalidData);
        }
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); paths_len as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); modes_len as usize];
        let result = unsafe {
            QueryDisplayConfig(
                QDC_ONLY_ACTIVE_PATHS,
                &mut paths_len,
                paths.as_mut_ptr(),
                &mut modes_len,
                modes.as_mut_ptr(),
                null_mut(),
            )
        };
        if result == ERROR_INSUFFICIENT_BUFFER {
            continue;
        }
        if result != ERROR_SUCCESS {
            return Err(ProbeError::Unavailable(result));
        }
        if paths_len as usize > paths.len() || modes_len as usize > modes.len() {
            return Err(ProbeError::InvalidData);
        }
        let sources: Vec<_> = paths[..paths_len as usize]
            .iter()
            .filter(|p| p.flags & DISPLAYCONFIG_PATH_ACTIVE != 0)
            .map(|p| {
                (
                    p.sourceInfo.adapterId.LowPart,
                    p.sourceInfo.adapterId.HighPart,
                    p.sourceInfo.id,
                )
            })
            .collect();
        if sources.is_empty() {
            return Err(ProbeError::InvalidData);
        }
        return Ok(checks::mirrored_sources(&sources));
    }
    Err(ProbeError::Unavailable(ERROR_INSUFFICIENT_BUFFER))
}

pub fn on_console_session() -> Result<bool, ProbeError> {
    let active = unsafe { WTSGetActiveConsoleSessionId() };
    if active == u32::MAX {
        return Err(ProbeError::InvalidData);
    }
    let mut ours = 0;
    if unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut ours) } == 0 {
        return Err(ProbeError::Unavailable(unsafe { GetLastError() }));
    }
    Ok(active == ours && unsafe { GetSystemMetrics(SM_REMOTESESSION) == 0 })
}

#[derive(Clone)]
pub struct DesktopIdentity {
    name: String,
}

impl DesktopIdentity {
    pub fn capture_current_thread() -> Result<Self, ProbeError> {
        let desktop = unsafe { GetThreadDesktop(GetCurrentThreadId()) };
        Ok(Self {
            name: desktop_name(desktop)?,
        })
    }

    pub fn is_input_desktop(&self) -> Result<bool, ProbeError> {
        let handle = unsafe { OpenInputDesktop(0, 0, DESKTOP_READOBJECTS) };
        if handle.is_null() {
            return Err(ProbeError::Unavailable(unsafe { GetLastError() }));
        }
        let desktop = InputDesktop(handle);
        let current = desktop_name(desktop.0)?;
        Ok(self.name.to_lowercase() == current.to_lowercase())
    }
}

struct InputDesktop(HDESK);

impl Drop for InputDesktop {
    fn drop(&mut self) {
        unsafe { CloseDesktop(self.0) };
    }
}

fn desktop_name(desktop: HDESK) -> Result<String, ProbeError> {
    if desktop.is_null() {
        return Err(ProbeError::InvalidData);
    }
    let mut buffer = [0u16; 512];
    let mut bytes = 0;
    let ok = unsafe {
        GetUserObjectInformationW(
            desktop,
            UOI_NAME,
            buffer.as_mut_ptr().cast(),
            size_of_val(&buffer) as u32,
            &mut bytes,
        )
    };
    if ok == 0 {
        return Err(ProbeError::Unavailable(unsafe { GetLastError() }));
    }
    if bytes < 4 || bytes as usize > size_of_val(&buffer) || !bytes.is_multiple_of(2) {
        return Err(ProbeError::InvalidData);
    }
    terminated_utf16(&buffer[..bytes as usize / 2])
}

fn terminated_utf16(value: &[u16]) -> Result<String, ProbeError> {
    let end = value
        .iter()
        .position(|c| *c == 0)
        .ok_or(ProbeError::InvalidData)?;
    String::from_utf16(&value[..end]).map_err(|_| ProbeError::InvalidData)
}

fn registry_strings(root: HKEY, path: &str, name: &str) -> Result<Vec<String>, ProbeError> {
    let path: Vec<_> = path.encode_utf16().chain(Some(0)).collect();
    let name: Vec<_> = name.encode_utf16().chain(Some(0)).collect();
    let mut data = [0u16; 4_096];
    let mut bytes = size_of_val(&data) as u32;
    let mut kind = 0;
    let result = unsafe {
        RegGetValueW(
            root,
            path.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_SZ | RRF_RT_REG_MULTI_SZ | RRF_SUBKEY_WOW6464KEY,
            &mut kind,
            data.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    if result == ERROR_FILE_NOT_FOUND {
        return Ok(Vec::new());
    }
    if result != ERROR_SUCCESS {
        return Err(ProbeError::Unavailable(result));
    }
    if !bytes.is_multiple_of(2) || bytes as usize > size_of_val(&data) {
        return Err(ProbeError::InvalidData);
    }
    decode_registry_strings(kind, &data[..bytes as usize / 2])
}

fn decode_registry_strings(kind: u32, data: &[u16]) -> Result<Vec<String>, ProbeError> {
    if kind == REG_SZ {
        let end = data
            .iter()
            .position(|unit| *unit == 0)
            .ok_or(ProbeError::InvalidData)?;
        if data[end..].iter().any(|unit| *unit != 0) {
            return Err(ProbeError::InvalidData);
        }
        return Ok(vec![terminated_utf16(data)?]);
    }
    if kind != REG_MULTI_SZ || !data.ends_with(&[0, 0]) {
        return Err(ProbeError::InvalidData);
    }
    data[..data.len() - 2]
        .split(|unit| *unit == 0)
        .map(|part| String::from_utf16(part).map_err(|_| ProbeError::InvalidData))
        .collect()
}

struct RegistryKey(HKEY);

impl Drop for RegistryKey {
    fn drop(&mut self) {
        unsafe { RegCloseKey(self.0) };
    }
}

pub fn custom_cursors() -> Result<Option<String>, ProbeError> {
    let mut root = [0u16; 32_768];
    let length = unsafe { GetWindowsDirectoryW(root.as_mut_ptr(), root.len() as u32) };
    if length == 0 {
        return Err(ProbeError::Unavailable(unsafe { GetLastError() }));
    }
    if length as usize >= root.len() {
        return Err(ProbeError::Limit);
    }
    let root = String::from_utf16(&root[..length as usize]).map_err(|_| ProbeError::InvalidData)?;
    cursor_values("Control Panel\\Cursors", &root)
}

fn cursor_values(subkey: &str, windows: &str) -> Result<Option<String>, ProbeError> {
    let path: Vec<_> = subkey.encode_utf16().chain(Some(0)).collect();
    let mut key = null_mut();
    let status = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            path.as_ptr(),
            0,
            KEY_QUERY_VALUE | KEY_WOW64_64KEY,
            &mut key,
        )
    };
    if status == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    if status != ERROR_SUCCESS {
        return Err(ProbeError::Unavailable(status));
    }
    let key = RegistryKey(key);
    let mut odd = Vec::new();
    for index in 0..4_096 {
        let mut name = [0u16; 16_384];
        let mut value = [0u16; 4_096];
        let mut name_len = name.len() as u32;
        let mut value_len = size_of_val(&value) as u32;
        let mut kind = 0;
        let status = unsafe {
            RegEnumValueW(
                key.0,
                index,
                name.as_mut_ptr(),
                &mut name_len,
                null(),
                &mut kind,
                value.as_mut_ptr().cast(),
                &mut value_len,
            )
        };
        if status == ERROR_NO_MORE_ITEMS {
            return Ok((!odd.is_empty()).then(|| odd.join(",")));
        }
        if status != ERROR_SUCCESS {
            return Err(ProbeError::Unavailable(status));
        }
        if kind != REG_SZ && kind != REG_EXPAND_SZ {
            continue;
        }
        if name_len as usize >= name.len()
            || value_len as usize > size_of_val(&value)
            || !value_len.is_multiple_of(2)
        {
            return Err(ProbeError::InvalidData);
        }
        let value = decode_registry_strings(REG_SZ, &value[..value_len as usize / 2])?;
        let value = value.first().ok_or(ProbeError::InvalidData)?;
        if value.trim().is_empty() || !value.contains('.') {
            continue;
        }
        let expanded = expand_cursor_path(value)?;
        if !standard_cursor(&expanded, windows) && odd.len() < 5 {
            let name = String::from_utf16(&name[..name_len as usize])
                .map_err(|_| ProbeError::InvalidData)?;
            let filename = expanded.rsplit(['\\', '/']).next().unwrap_or(&expanded);
            odd.push(format!(
                "{}={}",
                name.chars().take(128).collect::<String>(),
                filename.chars().take(128).collect::<String>()
            ));
        }
    }
    Err(ProbeError::Limit)
}

fn expand_cursor_path(value: &str) -> Result<String, ProbeError> {
    let source: Vec<_> = value.encode_utf16().chain(Some(0)).collect();
    let mut expanded = [0u16; 4_096];
    let length = unsafe {
        ExpandEnvironmentStringsW(
            source.as_ptr(),
            expanded.as_mut_ptr(),
            expanded.len() as u32,
        )
    };
    if length == 0 {
        return Err(ProbeError::Unavailable(unsafe { GetLastError() }));
    }
    if length as usize > expanded.len() {
        return Err(ProbeError::Limit);
    }
    String::from_utf16(&expanded[..length as usize - 1]).map_err(|_| ProbeError::InvalidData)
}

fn standard_cursor(path: &str, windows: &str) -> bool {
    let path = path.replace('/', "\\").to_lowercase();
    let prefix = format!(
        "{}\\cursors\\",
        windows
            .trim_end_matches(['\\', '/'])
            .replace('/', "\\")
            .to_lowercase()
    );
    path.strip_prefix(&prefix).is_some_and(|remaining| {
        !remaining.is_empty()
            && remaining
                .split('\\')
                .all(|part| !matches!(part, ".." | ".") && !part.contains(':'))
    })
}

fn virtual_pci() -> Result<Option<String>, ProbeError> {
    let mut key = null_mut();
    let status = unsafe {
        RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            w!("SYSTEM\\CurrentControlSet\\Enum\\PCI"),
            0,
            KEY_ENUMERATE_SUB_KEYS | KEY_WOW64_64KEY,
            &mut key,
        )
    };
    if status == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    if status != ERROR_SUCCESS {
        return Err(ProbeError::Unavailable(status));
    }
    let key = RegistryKey(key);
    for index in 0..4_096 {
        let mut name = [0u16; 256];
        let mut len = name.len() as u32;
        let status = unsafe {
            RegEnumKeyExW(
                key.0,
                index,
                name.as_mut_ptr(),
                &mut len,
                null(),
                null_mut(),
                null_mut(),
                null_mut(),
            )
        };
        if status == ERROR_NO_MORE_ITEMS {
            return Ok(None);
        }
        if status != ERROR_SUCCESS {
            return Err(ProbeError::Unavailable(status));
        }
        if len as usize >= name.len() {
            return Err(ProbeError::Limit);
        }
        let name =
            String::from_utf16(&name[..len as usize]).map_err(|_| ProbeError::InvalidData)?;
        if let Some(marker) = checks::vm_pci(&name) {
            return Ok(Some(format!("pci:{marker}")));
        }
    }
    Err(ProbeError::Limit)
}

struct InterfaceTable(*mut MIB_IF_TABLE2);

impl Drop for InterfaceTable {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { FreeMibTable(self.0.cast()) };
        }
    }
}

fn virtual_mac() -> Result<Option<String>, ProbeError> {
    let mut pointer = null_mut();
    let status = unsafe { GetIfTable2(&mut pointer) };
    let table = InterfaceTable(pointer);
    if status != ERROR_SUCCESS {
        return Err(ProbeError::Unavailable(status));
    }
    if table.0.is_null() {
        return Err(ProbeError::InvalidData);
    }
    let count = unsafe { (*table.0).NumEntries } as usize;
    if count > 4_096 {
        return Err(ProbeError::Limit);
    }
    let rows =
        unsafe { std::slice::from_raw_parts(std::ptr::addr_of!((*table.0).Table).cast(), count) };
    scan_interface_rows(rows)
}

fn scan_interface_rows(
    rows: &[windows_sys::Win32::NetworkManagement::IpHelper::MIB_IF_ROW2],
) -> Result<Option<String>, ProbeError> {
    for row in rows {
        if row.PhysicalAddressLength as usize > row.PhysicalAddress.len() {
            return Err(ProbeError::InvalidData);
        }
        let description = terminated_utf16(&row.Description)?;
        if let Some(marker) = checks::vm_mac(
            row.OperStatus == IfOperStatusUp,
            row.Type == IF_TYPE_SOFTWARE_LOOPBACK,
            &description,
            &row.PhysicalAddress[..row.PhysicalAddressLength as usize],
        ) {
            return Ok(Some(format!("mac:{marker}")));
        }
    }
    Ok(None)
}

pub fn virtual_machine() -> Result<Option<String>, ProbeError> {
    let mut values = Vec::new();
    let mut unavailable = None;
    for (path, name) in [
        ("HARDWARE\\DESCRIPTION\\System\\BIOS", "SystemManufacturer"),
        ("HARDWARE\\DESCRIPTION\\System\\BIOS", "SystemProductName"),
        ("HARDWARE\\DESCRIPTION\\System\\BIOS", "BIOSVendor"),
        ("HARDWARE\\DESCRIPTION\\System", "SystemBiosVersion"),
        ("HARDWARE\\DESCRIPTION\\System", "VideoBiosVersion"),
        ("SYSTEM\\CurrentControlSet\\Services\\Disk\\Enum", "0"),
    ] {
        match registry_strings(HKEY_LOCAL_MACHINE, path, name) {
            Ok(mut strings) => values.append(&mut strings),
            Err(error) => {
                unavailable = Some(error);
            }
        }
    }
    if let Some(marker) = checks::vm_vendor(&values) {
        return Ok(Some(marker.into()));
    }
    for probe in [virtual_pci, virtual_mac] {
        match probe() {
            Ok(Some(marker)) => return Ok(Some(marker)),
            Ok(None) => {}
            Err(error) => {
                unavailable = Some(error);
            }
        }
    }
    unavailable.map_or(Ok(None), Err)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand_core::{OsRng, RngCore};
    use windows_sys::Win32::NetworkManagement::IpHelper::MIB_IF_ROW2;
    use windows_sys::Win32::System::Registry::{
        HKEY_CURRENT_USER, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, RegCreateKeyExW, RegDeleteTreeW,
        RegSetValueExW,
    };

    struct RegistryFixture(Vec<u16>);

    impl Drop for RegistryFixture {
        fn drop(&mut self) {
            unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, self.0.as_ptr()) };
        }
    }

    #[test]
    fn cursor_paths_use_actual_windows_directory_and_reject_prefix_tricks() {
        assert!(standard_cursor(
            r"D:\Windows\Cursors\arrow.cur",
            r"D:\Windows"
        ));
        assert!(standard_cursor(
            "d:/WINDOWS/cursors/arrow.cur",
            r"D:\Windows"
        ));
        for path in [
            r"C:\Windows\Cursors\arrow.cur",
            r"D:\Windows\CursorsElsewhere\notes.cur",
            r"D:\Windows\Cursors\..\notes.cur",
            r"D:\Windows\Cursors\arrow.cur:notes",
            r"D:\Windows\Cursors\",
        ] {
            assert!(!standard_cursor(path, r"D:\Windows"), "{path}");
        }
    }

    #[test]
    fn native_cursor_registry_enumerates_new_roles_and_ignores_scheme_names() {
        let path = format!(
            "Software\\FairPlayRustTests\\Cursors\\{}-{}",
            std::process::id(),
            OsRng.next_u64()
        );
        let fixture = RegistryFixture(path.encode_utf16().chain(Some(0)).collect());
        let mut key = null_mut();
        assert_eq!(
            unsafe {
                RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    fixture.0.as_ptr(),
                    0,
                    null(),
                    REG_OPTION_NON_VOLATILE,
                    KEY_SET_VALUE | KEY_WOW64_64KEY,
                    null(),
                    &mut key,
                    null_mut(),
                )
            },
            ERROR_SUCCESS
        );
        let key = RegistryKey(key);
        for (name, value) in [
            ("Arrow", r"D:\Windows\Cursors\arrow.cur"),
            ("", "Windows Default"),
            ("Pin", r"C:\Users\student\notes.cur"),
            ("NewRole", r"D:\Windows\CursorsElsewhere\cheat.ani"),
        ] {
            let name: Vec<_> = name.encode_utf16().chain(Some(0)).collect();
            let value: Vec<_> = value.encode_utf16().chain(Some(0)).collect();
            assert_eq!(
                unsafe {
                    RegSetValueExW(
                        key.0,
                        name.as_ptr(),
                        0,
                        REG_SZ,
                        value.as_ptr().cast(),
                        size_of_val(value.as_slice()) as u32,
                    )
                },
                ERROR_SUCCESS
            );
        }
        let custom = cursor_values(&path, r"D:\Windows").unwrap().unwrap();
        assert!(custom.contains("Pin=notes.cur"));
        assert!(custom.contains("NewRole=cheat.ani"));
        assert!(!custom.contains("Arrow="));
        assert!(!custom.contains("Default"));
    }

    #[test]
    fn native_registry_observation_reads_both_string_formats_and_bounds_values() {
        let path = format!(
            "Software\\FairPlayRustTests\\SystemChecks\\{}-{}",
            std::process::id(),
            OsRng.next_u64()
        );
        let wide: Vec<_> = path.encode_utf16().chain(Some(0)).collect();
        let fixture = RegistryFixture(wide);
        let mut key = null_mut();
        assert_eq!(
            unsafe {
                RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    fixture.0.as_ptr(),
                    0,
                    null(),
                    REG_OPTION_NON_VOLATILE,
                    KEY_SET_VALUE | KEY_WOW64_64KEY,
                    null(),
                    &mut key,
                    null_mut(),
                )
            },
            ERROR_SUCCESS
        );
        let key = RegistryKey(key);
        for (kind, value, expected) in [
            (REG_SZ, "ACME\0", vec!["ACME"]),
            (REG_MULTI_SZ, "ACME\0VMware\0\0", vec!["ACME", "VMware"]),
        ] {
            let units: Vec<_> = value.encode_utf16().collect();
            assert_eq!(
                unsafe {
                    RegSetValueExW(
                        key.0,
                        w!("sample"),
                        0,
                        kind,
                        units.as_ptr().cast(),
                        size_of_val(units.as_slice()) as u32,
                    )
                },
                ERROR_SUCCESS
            );
            assert_eq!(
                registry_strings(HKEY_CURRENT_USER, &path, "sample").unwrap(),
                expected
            );
        }
        let large = vec![65u16; 8_000];
        assert_eq!(
            unsafe {
                RegSetValueExW(
                    key.0,
                    w!("sample"),
                    0,
                    REG_SZ,
                    large.as_ptr().cast(),
                    size_of_val(large.as_slice()) as u32,
                )
            },
            ERROR_SUCCESS
        );
        assert!(registry_strings(HKEY_CURRENT_USER, &path, "sample").is_err());
        assert_eq!(
            registry_strings(HKEY_CURRENT_USER, &path, "absent").unwrap(),
            Vec::<String>::new()
        );
    }

    #[test]
    fn registry_codec_preserves_multistrings_and_refuses_corruption() {
        let text: Vec<_> = "ACME\0VMware\0\0".encode_utf16().collect();
        assert_eq!(
            decode_registry_strings(REG_MULTI_SZ, &text).unwrap(),
            ["ACME", "VMware"]
        );
        assert_eq!(decode_registry_strings(REG_SZ, &[65, 0]).unwrap(), ["A"]);
        assert!(decode_registry_strings(REG_MULTI_SZ, &[65, 0]).is_err());
        assert!(decode_registry_strings(REG_SZ, &[65]).is_err());
        assert!(decode_registry_strings(REG_SZ, &[65, 0, 66, 0]).is_err());
        assert!(decode_registry_strings(REG_SZ, &[0xD800, 0]).is_err());
        assert!(decode_registry_strings(3, &[65, 0]).is_err());
    }

    #[test]
    fn native_interface_rows_bound_lengths_and_exclude_host_adapters() {
        let mut row = MIB_IF_ROW2 {
            OperStatus: IfOperStatusUp,
            PhysicalAddressLength: 6,
            ..Default::default()
        };
        row.PhysicalAddress[..3].copy_from_slice(&[0, 0x0c, 0x29]);
        assert_eq!(
            scan_interface_rows(&[row]).unwrap(),
            Some("mac:000C29".into())
        );
        for (i, unit) in "VMnet8".encode_utf16().enumerate() {
            row.Description[i] = unit;
        }
        assert_eq!(scan_interface_rows(&[row]).unwrap(), None);
        row.PhysicalAddressLength = 33;
        assert_eq!(scan_interface_rows(&[row]), Err(ProbeError::InvalidData));
    }

    #[test]
    fn current_thread_desktop_is_captured_without_ownership_transfer() {
        let first = DesktopIdentity::capture_current_thread().unwrap();
        let second = DesktopIdentity::capture_current_thread().unwrap();
        assert!(!first.name.is_empty());
        assert_eq!(first.name, second.name);
        assert!(desktop_name(null_mut()).is_err());
        let _ = first.is_input_desktop();
    }

    #[test]
    fn native_read_only_probes_do_not_require_an_interactive_console() {
        let _ = virtual_machine();
        let _ = on_console_session();
        let observed = displays();
        if let Ok(count) = observed.count {
            assert!(count > 0);
        }
        let interfaces = virtual_mac();
        assert!(interfaces.is_ok(), "{interfaces:?}");
    }
}
