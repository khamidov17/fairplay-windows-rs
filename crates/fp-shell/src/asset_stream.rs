use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::sync::{Arc, Mutex};
use windows::Win32::Foundation::{E_ACCESSDENIED, E_FAIL, E_INVALIDARG, E_POINTER, S_FALSE, S_OK};
use windows::Win32::System::Com::*;
use windows::core::{HRESULT, Ref, Result, implement};

pub(crate) struct VerifiedFile {
    pub file: File,
    pub _parents: Vec<File>,
}

#[implement(IStream)]
struct AssetStream {
    file: Arc<Mutex<VerifiedFile>>,
    cursor: Mutex<u64>,
}

pub(crate) fn stream(file: VerifiedFile) -> IStream {
    AssetStream {
        file: Arc::new(Mutex::new(file)),
        cursor: Mutex::new(0),
    }
    .into()
}

impl ISequentialStream_Impl for AssetStream_Impl {
    fn Read(&self, output: *mut std::ffi::c_void, count: u32, read: *mut u32) -> HRESULT {
        if !read.is_null() {
            unsafe {
                *read = 0;
            }
        }
        if count == 0 {
            return S_OK;
        }
        if output.is_null() {
            return E_POINTER;
        }
        let mut cursor = self.cursor.lock().unwrap_or_else(|e| e.into_inner());
        let mut held = self.file.lock().unwrap_or_else(|e| e.into_inner());
        let bytes = unsafe { std::slice::from_raw_parts_mut(output.cast::<u8>(), count as usize) };
        let result = held
            .file
            .seek(SeekFrom::Start(*cursor))
            .and_then(|_| held.file.read(bytes));
        match result {
            Ok(got) => {
                *cursor += got as u64;
                if !read.is_null() {
                    unsafe {
                        *read = got as u32;
                    }
                }
                if got == count as usize { S_OK } else { S_FALSE }
            }
            Err(_) => E_FAIL,
        }
    }
    fn Write(&self, _: *const std::ffi::c_void, _: u32, written: *mut u32) -> HRESULT {
        if !written.is_null() {
            unsafe {
                *written = 0;
            }
        }
        E_ACCESSDENIED
    }
}

impl IStream_Impl for AssetStream_Impl {
    fn Seek(&self, offset: i64, origin: STREAM_SEEK, output: *mut u64) -> Result<()> {
        let mut cursor = self.cursor.lock().unwrap_or_else(|e| e.into_inner());
        let base = match origin {
            STREAM_SEEK_SET => 0,
            STREAM_SEEK_CUR => *cursor,
            STREAM_SEEK_END => self
                .file
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .file
                .metadata()
                .map_err(|_| E_FAIL)?
                .len(),
            _ => return Err(E_INVALIDARG.into()),
        };
        *cursor = base.checked_add_signed(offset).ok_or(E_INVALIDARG)?;
        if !output.is_null() {
            unsafe {
                *output = *cursor;
            }
        }
        Ok(())
    }
    fn SetSize(&self, _: u64) -> Result<()> {
        Err(E_ACCESSDENIED.into())
    }
    fn CopyTo(
        &self,
        target: Ref<IStream>,
        count: u64,
        read: *mut u64,
        written: *mut u64,
    ) -> Result<()> {
        if !read.is_null() {
            unsafe {
                *read = 0;
            }
        }
        if !written.is_null() {
            unsafe {
                *written = 0;
            }
        }
        let target = target.as_ref().ok_or(E_POINTER)?;
        let mut total = 0;
        let mut buffer = [0u8; 65536];
        while total < count {
            let mut got = 0;
            self.Read(
                buffer.as_mut_ptr().cast(),
                (count - total).min(buffer.len() as u64) as u32,
                &mut got,
            )
            .ok()?;
            if got == 0 {
                break;
            }
            if !read.is_null() {
                unsafe {
                    *read += u64::from(got);
                }
            }
            let mut sent = 0;
            unsafe {
                target
                    .Write(buffer.as_ptr().cast(), got, Some(&mut sent))
                    .ok()?;
            }
            if !written.is_null() {
                unsafe {
                    *written += u64::from(sent);
                }
            }
            if sent != got {
                return Err(E_FAIL.into());
            }
            total += u64::from(got);
        }
        Ok(())
    }
    fn Commit(&self, _: &STGC) -> Result<()> {
        Err(E_ACCESSDENIED.into())
    }
    fn Revert(&self) -> Result<()> {
        Err(E_ACCESSDENIED.into())
    }
    fn LockRegion(&self, _: u64, _: u64, _: &LOCKTYPE) -> Result<()> {
        Err(E_ACCESSDENIED.into())
    }
    fn UnlockRegion(&self, _: u64, _: u64, _: u32) -> Result<()> {
        Err(E_ACCESSDENIED.into())
    }
    fn Stat(&self, output: *mut STATSTG, _: &STATFLAG) -> Result<()> {
        if output.is_null() {
            return Err(E_POINTER.into());
        }
        let held = self.file.lock().unwrap_or_else(|e| e.into_inner());
        let size = held.file.metadata().map_err(|_| E_FAIL)?.len();
        unsafe {
            *output = STATSTG {
                r#type: STGTY_STREAM.0 as u32,
                cbSize: size,
                grfMode: STGM_READ,
                ..Default::default()
            };
        }
        Ok(())
    }
    fn Clone(&self) -> Result<IStream> {
        Ok(AssetStream {
            file: self.file.clone(),
            cursor: Mutex::new(*self.cursor.lock().unwrap_or_else(|e| e.into_inner())),
        }
        .into())
    }
}
