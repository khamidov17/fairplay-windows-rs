use fp_core::clipboard::{
    ClipboardError, ClipboardFormat, ClipboardSnapshot, ClipboardStore, MAX_FORMAT_BYTES,
    MAX_SNAPSHOT_BYTES,
};
use std::{marker::PhantomData, ptr::null_mut, rc::Rc, time::Duration};
use windows_sys::Win32::{
    Foundation::{GetLastError, GlobalFree, HGLOBAL, HWND, SetLastError},
    System::{
        DataExchange::{
            CloseClipboard, EmptyClipboard, EnumClipboardFormats, GetClipboardData,
            GetClipboardFormatNameW, GetClipboardSequenceNumber, OpenClipboard, SetClipboardData,
        },
        Memory::{GMEM_MOVEABLE, GMEM_ZEROINIT, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock},
        Threading::{GetCurrentProcessId, GetCurrentThreadId},
    },
    UI::WindowsAndMessaging::{GetWindowThreadProcessId, IsWindow},
};
use zeroize::Zeroize;

pub struct WindowsClipboard {
    owner: HWND,
    thread_bound: PhantomData<Rc<()>>,
}

impl WindowsClipboard {
    pub fn new(owner: HWND) -> Result<Self, ClipboardError> {
        valid_owner(owner)?;
        Ok(Self {
            owner,
            thread_bound: PhantomData,
        })
    }

    /// The clipboard with no owner window (`OpenClipboard(NULL)`), as the exam lock's guard
    /// thread uses it: it has no window of its own. Clearing it makes the clipboard ownerless,
    /// exactly like the C# `ClipboardGuard.Empty`. Create it on the thread that uses it.
    pub fn unowned() -> Self {
        Self {
            owner: null_mut(),
            thread_bound: PhantomData,
        }
    }

    fn check_owner(&self) -> Result<(), ClipboardError> {
        if self.owner.is_null() {
            Ok(())
        } else {
            valid_owner(self.owner)
        }
    }

    fn open(&self) -> Result<OpenedClipboard, ClipboardError> {
        self.check_owner()?;
        for attempt in 0..5 {
            if unsafe { OpenClipboard(self.owner) } != 0 {
                return Ok(OpenedClipboard(true));
            }
            if attempt < 4 {
                std::thread::sleep(Duration::from_millis(40));
            }
        }
        Err(ClipboardError::Unavailable)
    }
}

fn valid_owner(owner: HWND) -> Result<(), ClipboardError> {
    let mut process = 0;
    if owner.is_null()
        || unsafe { IsWindow(owner) } == 0
        || unsafe { GetWindowThreadProcessId(owner, &mut process) }
            != unsafe { GetCurrentThreadId() }
        || process != unsafe { GetCurrentProcessId() }
    {
        return Err(ClipboardError::Invalid);
    }
    Ok(())
}

struct OpenedClipboard(bool);

impl OpenedClipboard {
    fn close(mut self) -> Result<(), ClipboardError> {
        if unsafe { CloseClipboard() } == 0 {
            return Err(ClipboardError::Unavailable);
        }
        self.0 = false;
        Ok(())
    }
}

impl Drop for OpenedClipboard {
    fn drop(&mut self) {
        if self.0 {
            unsafe {
                CloseClipboard();
            }
        }
    }
}

#[derive(Clone, Copy)]
enum Encoding {
    Utf16,
    Bytes,
}

fn encoding(format: u32) -> Option<Encoding> {
    match format {
        13 => Some(Encoding::Utf16),
        1 | 7 => Some(Encoding::Bytes),
        0xc000..=0xffff => {
            let mut name = [0u16; 128];
            let length =
                unsafe { GetClipboardFormatNameW(format, name.as_mut_ptr(), name.len() as i32) };
            if length <= 0 || length as usize >= name.len() - 1 {
                return None;
            }
            let name = String::from_utf16(&name[..length as usize]).ok()?;
            matches!(name.as_str(), "Rich Text Format" | "HTML Format" | "Csv")
                .then_some(Encoding::Bytes)
        }
        _ => None,
    }
}

fn text_length(bytes: &[u8], encoding: Encoding) -> Result<usize, ClipboardError> {
    match encoding {
        Encoding::Bytes => bytes
            .iter()
            .position(|byte| *byte == 0)
            .map(|index| index + 1)
            .ok_or(ClipboardError::Invalid),
        Encoding::Utf16 => {
            if !bytes.len().is_multiple_of(2) {
                return Err(ClipboardError::Invalid);
            }
            let length = bytes
                .as_chunks::<2>()
                .0
                .iter()
                .position(|pair| *pair == [0, 0])
                .map(|index| (index + 1) * 2)
                .ok_or(ClipboardError::Invalid)?;
            if char::decode_utf16(
                bytes[..length - 2]
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|pair| u16::from_le_bytes([pair[0], pair[1]])),
            )
            .any(|unit| unit.is_err())
            {
                return Err(ClipboardError::Invalid);
            }
            Ok(length)
        }
    }
}

struct LockedGlobal(HGLOBAL);

impl Drop for LockedGlobal {
    fn drop(&mut self) {
        unsafe {
            GlobalUnlock(self.0);
        }
    }
}

fn copy_global(handle: HGLOBAL, encoding: Encoding) -> Result<Vec<u8>, ClipboardError> {
    if handle.is_null() {
        return Err(ClipboardError::Unavailable);
    }
    let length = unsafe { GlobalSize(handle) };
    if length == 0 || length > MAX_FORMAT_BYTES {
        return Err(if length == 0 {
            ClipboardError::Invalid
        } else {
            ClipboardError::TooLarge
        });
    }
    let pointer = unsafe { GlobalLock(handle) };
    if pointer.is_null() {
        return Err(ClipboardError::Unavailable);
    }
    let _lock = LockedGlobal(handle);
    let bytes = unsafe { std::slice::from_raw_parts(pointer.cast::<u8>(), length) };
    let actual = text_length(bytes, encoding)?;
    Ok(bytes[..actual].to_vec())
}

struct Allocation(HGLOBAL);

impl Allocation {
    fn new(bytes: &[u8]) -> Result<Self, ClipboardError> {
        let value = Self(unsafe { GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, bytes.len()) });
        if value.0.is_null() {
            return Err(ClipboardError::Unavailable);
        }
        let pointer = unsafe { GlobalLock(value.0) };
        if pointer.is_null() {
            return Err(ClipboardError::Unavailable);
        }
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), pointer.cast(), bytes.len());
        }
        unsafe {
            GlobalUnlock(value.0);
        }
        Ok(value)
    }
}

impl Drop for Allocation {
    fn drop(&mut self) {
        if !self.0.is_null() {
            let length = unsafe { GlobalSize(self.0) };
            let pointer = unsafe { GlobalLock(self.0) };
            if !pointer.is_null() {
                unsafe { std::slice::from_raw_parts_mut(pointer.cast::<u8>(), length) }.zeroize();
                unsafe {
                    GlobalUnlock(self.0);
                }
            }
            unsafe {
                GlobalFree(self.0);
            }
        }
    }
}

impl ClipboardStore for WindowsClipboard {
    fn read(&mut self) -> Result<ClipboardSnapshot, ClipboardError> {
        let opened = self.open()?;
        let result = (|| {
            let mut formats = Vec::new();
            let mut unsupported = Vec::new();
            let mut previous = 0;
            let mut total_bytes = 0;
            for _ in 0..128 {
                unsafe {
                    SetLastError(0);
                }
                let format = unsafe { EnumClipboardFormats(previous) };
                if format == 0 {
                    if unsafe { GetLastError() } != 0 {
                        return Err(ClipboardError::Unavailable);
                    }
                    return ClipboardSnapshot::new(formats, unsupported);
                }
                previous = format;
                if let Some(encoding) = encoding(format) {
                    if formats.len() >= fp_core::clipboard::MAX_FORMATS {
                        return Err(ClipboardError::TooLarge);
                    }
                    let copied = ClipboardFormat::new(
                        format,
                        copy_global(unsafe { GetClipboardData(format) }, encoding)?,
                    )?;
                    total_bytes += copied.bytes().len();
                    if total_bytes > MAX_SNAPSHOT_BYTES {
                        return Err(ClipboardError::TooLarge);
                    }
                    formats.push(copied);
                } else {
                    unsupported.push(format);
                }
            }
            Err(ClipboardError::TooLarge)
        })();
        opened.close()?;
        result
    }

    fn clear(&mut self) -> Result<(), ClipboardError> {
        let opened = self.open()?;
        let ok = unsafe { EmptyClipboard() } != 0;
        opened.close()?;
        if ok {
            Ok(())
        } else {
            Err(ClipboardError::Unavailable)
        }
    }

    fn write(&mut self, snapshot: &ClipboardSnapshot) -> Result<(), ClipboardError> {
        let mut allocations = Vec::new();
        for format in snapshot.formats() {
            let encoding = encoding(format.id()).ok_or(ClipboardError::Invalid)?;
            if text_length(format.bytes(), encoding)? != format.bytes().len() {
                return Err(ClipboardError::Invalid);
            }
            allocations.push((format.id(), Allocation::new(format.bytes())?));
        }
        let opened = self.open()?;
        let result = (|| {
            if unsafe { EmptyClipboard() } == 0 {
                return Err(ClipboardError::Unavailable);
            }
            for (format, allocation) in &mut allocations {
                if unsafe { SetClipboardData(*format, allocation.0) }.is_null() {
                    return Err(ClipboardError::Unavailable);
                }
                allocation.0 = null_mut();
            }
            Ok(())
        })();
        opened.close()?;
        result
    }

    fn clear_and_sequence(&mut self) -> Result<u32, ClipboardError> {
        let opened = self.open()?;
        let ok = unsafe { EmptyClipboard() } != 0;
        let sequence = if ok {
            unsafe { GetClipboardSequenceNumber() }
        } else {
            0
        };
        opened.close()?;
        if ok {
            Ok(sequence)
        } else {
            Err(ClipboardError::Unavailable)
        }
    }

    fn sequence(&mut self) -> Result<u32, ClipboardError> {
        self.check_owner()?;
        let value = unsafe { GetClipboardSequenceNumber() };
        if value == 0 {
            self.open()?.close()?;
        }
        Ok(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fp_core::clipboard::{ClipboardGuard, ClipboardKeeper, PollResult};
    use std::process::{Command, Stdio};
    use std::time::Instant;
    use windows_sys::Win32::System::DataExchange::RegisterClipboardFormatW;
    use windows_sys::Win32::System::StationsAndDesktops::{
        CreateDesktopW, CreateWindowStationW, GetProcessWindowStation, GetUserObjectInformationW,
        SetProcessWindowStation, SetThreadDesktop, UOI_NAME,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow};
    use windows_sys::core::w;

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(Some(0)).collect()
    }

    fn window() -> HWND {
        let window = unsafe {
            CreateWindowExW(
                0,
                w!("STATIC"),
                w!("FairPlay isolated clipboard test"),
                0,
                0,
                0,
                1,
                1,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
            )
        };
        assert!(!window.is_null());
        window
    }

    fn snapshot(text: &str) -> ClipboardSnapshot {
        let bytes = text
            .encode_utf16()
            .chain(Some(0))
            .flat_map(u16::to_le_bytes)
            .collect();
        ClipboardSnapshot::new(vec![ClipboardFormat::new(13, bytes).unwrap()], vec![]).unwrap()
    }

    fn text(store: &mut WindowsClipboard) -> Vec<u8> {
        store
            .read()
            .unwrap()
            .formats()
            .iter()
            .find(|format| format.id() == 13)
            .unwrap()
            .bytes()
            .to_vec()
    }

    #[test]
    fn text_codec_rejects_truncation_invalid_utf16_and_unsupported_handles_without_clipboard_mutation()
     {
        assert_eq!(text_length(b"abc\0padding", Encoding::Bytes), Ok(4));
        assert_eq!(text_length(&[65, 0, 0, 0, 2, 3], Encoding::Utf16), Ok(4));
        for bytes in [vec![], vec![1], vec![1, 1], vec![0, 0xd8, 0, 0]] {
            assert!(text_length(&bytes, Encoding::Utf16).is_err());
        }
        assert!(text_length(b"no-terminator", Encoding::Bytes).is_err());
        assert!(copy_global(null_mut(), Encoding::Bytes).is_err());
        assert!(WindowsClipboard::new(null_mut()).is_err());
    }

    #[test]
    fn native_clipboard_round_trip_uses_verified_private_window_station_in_subprocess() {
        const CHILD: &str = "FAIRPLAY_ISOLATED_CLIPBOARD_TEST_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let mut child = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "clipboard::tests::native_clipboard_round_trip_uses_verified_private_window_station_in_subprocess", "--nocapture"])
                .env(CHILD, "1")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::inherit())
                .spawn().unwrap();
            let until = Instant::now() + Duration::from_secs(20);
            loop {
                if let Some(status) = child.try_wait().unwrap() {
                    assert!(status.success(), "isolated clipboard subprocess failed");
                    return;
                }
                if Instant::now() >= until {
                    let _ = child.kill();
                    let _ = child.wait();
                    panic!("isolated clipboard subprocess timed out");
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        let name = format!(
            "FairPlayClipboardTest-{}-{}",
            std::process::id(),
            rand_core::RngCore::next_u64(&mut rand_core::OsRng)
        );
        let station =
            unsafe { CreateWindowStationW(wide(&name).as_ptr(), 0, 0x000f_037f, null_mut()) };
        assert!(!station.is_null());
        assert_ne!(unsafe { SetProcessWindowStation(station) }, 0);
        let current = unsafe { GetProcessWindowStation() };
        let mut actual = [0u16; 128];
        let mut needed = 0;
        assert_ne!(
            unsafe {
                GetUserObjectInformationW(
                    current,
                    UOI_NAME,
                    actual.as_mut_ptr().cast(),
                    std::mem::size_of_val(&actual) as u32,
                    &mut needed,
                )
            },
            0
        );
        assert_eq!(
            String::from_utf16(&actual[..actual.iter().position(|unit| *unit == 0).unwrap()])
                .unwrap(),
            name
        );
        let desktop = unsafe {
            CreateDesktopW(
                w!("ClipboardTest"),
                null_mut(),
                null_mut(),
                0,
                0x000f_01ff,
                null_mut(),
            )
        };
        assert!(!desktop.is_null());
        assert_ne!(unsafe { SetThreadDesktop(desktop) }, 0);
        let owner = window();
        let mut store = WindowsClipboard::new(owner).unwrap();
        let saved = snapshot("Student original — 学生");
        store.write(&saved).unwrap();
        let expected = text(&mut store);
        let unsupported =
            unsafe { RegisterClipboardFormatW(w!("FairPlay-Test-Unsupported-Binary")) };
        assert_ne!(unsupported, 0);
        let opened = store.open().unwrap();
        let mut bytes = Allocation::new(b"private-test-only\0").unwrap();
        assert!(!unsafe { SetClipboardData(unsupported, bytes.0) }.is_null());
        bytes.0 = null_mut();
        opened.close().unwrap();
        let mut keeper = ClipboardKeeper::default();
        keeper.engage(&mut store).unwrap();
        assert!(keeper.unsupported().contains(&unsupported));
        assert!(store.read().unwrap().formats().is_empty());
        store.write(&snapshot("exam temporary")).unwrap();
        keeper.engage(&mut store).unwrap();
        assert_ne!(text(&mut store), expected);
        keeper.release(&mut store).unwrap();
        assert_eq!(text(&mut store), expected);
        assert!(!store.read().unwrap().unsupported().contains(&unsupported));
        let mut guard = ClipboardGuard::default();
        assert_eq!(guard.clear_now(&mut store, 0), PollResult::Cleared);
        assert_eq!(guard.poll(&mut store, false, 1), PollResult::Unchanged);
        store.write(&snapshot("allowed copy")).unwrap();
        assert_eq!(guard.poll(&mut store, true, 2), PollResult::Allowed);
        assert!(!store.read().unwrap().formats().is_empty());
        store.write(&snapshot("blocked copy")).unwrap();
        assert_eq!(guard.poll(&mut store, false, 3), PollResult::Cleared);
        assert!(store.read().unwrap().formats().is_empty());
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let desktop_bits = desktop as usize;
        let holder = std::thread::spawn(move || {
            assert_ne!(unsafe { SetThreadDesktop(desktop_bits as _) }, 0);
            let owner = window();
            assert_ne!(unsafe { OpenClipboard(owner) }, 0);
            ready_tx.send(()).unwrap();
            done_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            assert_ne!(unsafe { CloseClipboard() }, 0);
            assert_ne!(unsafe { DestroyWindow(owner) }, 0);
        });
        ready_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(store.clear().is_err());
        assert_eq!(
            guard.clear_now(&mut store, 5_000),
            PollResult::Failed { report: true }
        );
        done_tx.send(()).unwrap();
        holder.join().unwrap();
        assert_eq!(guard.poll(&mut store, false, 5_001), PollResult::Cleared);
        assert_ne!(unsafe { DestroyWindow(owner) }, 0);
    }
}
