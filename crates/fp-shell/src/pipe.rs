//! The `fairplay://` hand-over between two launches (C# LinkPipe): the running app serves a per-user named pipe, a
//! second launch connects and writes one line, then exits. Every received line is checked again by
//! `link_pipe::parse_message` before anything acts on it.

use crate::link_pipe::{MAX_LINE, frame, pipe_path};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{CloseHandle, GENERIC_WRITE, HANDLE, HLOCAL, LocalFree};
use windows::Win32::Security::Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW;
use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_SHARE_NONE,
    OPEN_EXISTING, PIPE_ACCESS_INBOUND, ReadFile, WriteFile,
};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, NAMED_PIPE_MODE, PIPE_READMODE_BYTE,
    PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT, WaitNamedPipeW,
};
use windows::core::{HSTRING, w};

pub struct LinkServer {
    stop: Arc<AtomicBool>,
    path: String,
    thread: Option<JoinHandle<()>>,
}

fn user_name() -> String {
    std::env::var("USERNAME").unwrap_or_else(|_| "user".to_owned())
}

pub fn path_for_current_user() -> String {
    pipe_path(&user_name())
}

impl LinkServer {
    /// Starts serving; every received line is pushed on `queue`. `None` when the pipe cannot be created.
    pub fn start(queue: Arc<Mutex<VecDeque<String>>>) -> Option<Self> {
        let path = path_for_current_user();
        let stop = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<bool>();
        let thread = {
            let (path, stop) = (path.clone(), stop.clone());
            std::thread::spawn(move || serve(&path, &stop, &queue, ready_tx))
        };
        match ready_rx.recv_timeout(Duration::from_secs(3)) {
            Ok(true) => Some(Self {
                stop,
                path,
                thread: Some(thread),
            }),
            _ => {
                stop.store(true, Ordering::SeqCst);
                None
            }
        }
    }

    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // A throwaway connection wakes the blocked ConnectNamedPipe.
        let _ = connect_once(&self.path);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for LinkServer {
    fn drop(&mut self) {
        self.stop();
    }
}

struct Descriptor(PSECURITY_DESCRIPTOR);

impl Drop for Descriptor {
    fn drop(&mut self) {
        unsafe {
            let _ = LocalFree(Some(HLOCAL(self.0.0)));
        }
    }
}

fn serve(
    path: &str,
    stop: &AtomicBool,
    queue: &Mutex<VecDeque<String>>,
    ready: std::sync::mpsc::Sender<bool>,
) {
    // The owner and the system only: no other user can write a link into this pipe.
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    let made = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            w!("D:P(A;;GA;;;OW)(A;;GA;;;SY)"),
            1,
            &mut descriptor,
            None,
        )
    };
    if made.is_err() {
        let _ = ready.send(false);
        return;
    }
    let descriptor = Descriptor(descriptor);
    let attributes = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor.0.0,
        bInheritHandle: false.into(),
    };
    let mut first = true;
    let mut ready = Some(ready);
    while !stop.load(Ordering::SeqCst) {
        let mut open_mode = PIPE_ACCESS_INBOUND;
        if first {
            open_mode |= FILE_FLAG_FIRST_PIPE_INSTANCE;
        }
        let handle = unsafe {
            CreateNamedPipeW(
                &HSTRING::from(path),
                open_mode,
                NAMED_PIPE_MODE(
                    PIPE_TYPE_BYTE.0
                        | PIPE_READMODE_BYTE.0
                        | PIPE_WAIT.0
                        | PIPE_REJECT_REMOTE_CLIENTS.0,
                ),
                1,
                0,
                MAX_LINE as u32 + 8,
                0,
                Some(&attributes),
            )
        };
        let handle = match handle {
            Ok(h) if !h.is_invalid() => h,
            _ => {
                if let Some(r) = ready.take() {
                    let _ = r.send(false);
                }
                return;
            }
        };
        if first {
            first = false;
            if let Some(r) = ready.take() {
                let _ = r.send(true);
            }
        }
        let connected = unsafe { ConnectNamedPipe(handle, None) };
        let alive = connected.is_ok()
            || unsafe { windows::Win32::Foundation::GetLastError() }
                == windows::Win32::Foundation::ERROR_PIPE_CONNECTED;
        if alive && !stop.load(Ordering::SeqCst) {
            if let Some(line) = read_line(handle) {
                let mut q = queue.lock().unwrap_or_else(|e| e.into_inner());
                if q.len() < 8 {
                    q.push_back(line);
                }
            }
        }
        unsafe {
            let _ = DisconnectNamedPipe(handle);
            let _ = CloseHandle(handle);
        }
    }
}

/// Reads until a newline, the end of the stream or one byte past the limit; an over-long line is dropped.
fn read_line(handle: HANDLE) -> Option<String> {
    let mut data: Vec<u8> = Vec::new();
    let mut buffer = [0u8; 512];
    loop {
        let mut read = 0u32;
        let ok = unsafe { ReadFile(handle, Some(&mut buffer), Some(&mut read), None) };
        if ok.is_err() || read == 0 {
            break;
        }
        data.extend_from_slice(&buffer[..read as usize]);
        if data.len() > MAX_LINE + 2 || data.contains(&b'\n') {
            break;
        }
    }
    if data.is_empty() || data.len() > MAX_LINE + 2 {
        return None;
    }
    String::from_utf8(data).ok()
}

fn connect_once(path: &str) -> Option<HANDLE> {
    unsafe {
        CreateFileW(
            &HSTRING::from(path),
            GENERIC_WRITE.0,
            FILE_SHARE_NONE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
        .ok()
        .filter(|h| !h.is_invalid())
    }
}

/// Sends one link to the running app; false when nobody answered within the wait.
pub fn send(raw: &str) -> bool {
    let path = path_for_current_user();
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if let Some(handle) = connect_once(&path) {
            let bytes = frame(raw);
            let mut written = 0u32;
            let ok = unsafe { WriteFile(handle, Some(&bytes), Some(&mut written), None) }.is_ok();
            unsafe {
                let _ = CloseHandle(handle);
            }
            return ok && written as usize == bytes.len();
        }
        if Instant::now() >= deadline {
            return false;
        }
        unsafe {
            let _ = WaitNamedPipeW(&HSTRING::from(path.as_str()), 200);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_sent_to_the_pipe_reaches_the_queue() {
        let queue = Arc::new(Mutex::new(VecDeque::new()));
        let Some(mut server) = LinkServer::start(queue.clone()) else {
            panic!("the link pipe could not start");
        };
        let raw = "fairplay://open?url=https%3A%2F%2Fa.example%2F";
        assert!(send(raw));
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if !queue.lock().unwrap().is_empty() {
                break;
            }
            assert!(Instant::now() < deadline, "the link did not arrive");
            std::thread::sleep(Duration::from_millis(20));
        }
        let line = queue.lock().unwrap().pop_front().unwrap();
        assert!(crate::link_pipe::parse_message(line.as_bytes()).is_some());
        server.stop();
    }
}
