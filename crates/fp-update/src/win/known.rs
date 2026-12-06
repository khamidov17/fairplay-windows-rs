use crate::paths::KnownFolders;
use std::ffi::OsString;
use std::io;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::UI::Shell::{
    FOLDERID_Desktop, FOLDERID_LocalAppData, FOLDERID_Programs, SHGetKnownFolderPath,
};
use windows_sys::core::GUID;

fn folder(id: &GUID) -> io::Result<PathBuf> {
    let mut raw: *mut u16 = std::ptr::null_mut();
    // SAFETY: SHGetKnownFolderPath fills `raw` with a CoTaskMem string that is freed below.
    let hr = unsafe { SHGetKnownFolderPath(id, 0, std::ptr::null_mut(), &mut raw) };
    if hr != 0 || raw.is_null() {
        if !raw.is_null() {
            unsafe { CoTaskMemFree(raw.cast()) };
        }
        return Err(io::Error::other(format!(
            "known folder lookup failed: 0x{:08x}",
            hr as u32
        )));
    }
    let mut len = 0usize;
    // SAFETY: the string is NUL-terminated.
    while unsafe { *raw.add(len) } != 0 {
        len += 1;
        if len > 32_768 {
            unsafe { CoTaskMemFree(raw.cast()) };
            return Err(io::Error::other("known folder path is too long"));
        }
    }
    let path = PathBuf::from(OsString::from_wide(unsafe {
        std::slice::from_raw_parts(raw, len)
    }));
    unsafe { CoTaskMemFree(raw.cast()) };
    if !path.is_absolute() {
        return Err(io::Error::other("known folder is not absolute"));
    }
    Ok(path)
}

pub fn known_folders() -> io::Result<KnownFolders> {
    Ok(KnownFolders {
        local_app_data: folder(&FOLDERID_LocalAppData)?,
        start_menu_programs: folder(&FOLDERID_Programs)?,
        desktop: folder(&FOLDERID_Desktop)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_are_absolute_and_distinct() {
        let k = known_folders().unwrap();
        assert!(k.local_app_data.is_dir());
        assert_ne!(k.local_app_data, k.desktop);
        assert!(
            k.start_menu_programs
                .to_string_lossy()
                .to_lowercase()
                .contains("start menu")
        );
    }
}
