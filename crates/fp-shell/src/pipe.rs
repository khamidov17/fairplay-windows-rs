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
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, NAMED_PIPE_MODE, PIPE_NOWAIT,
    PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, WaitNamedPipeW,
};
use windows::core::{HSTRING, w};

pub struct LinkServer {
    stop: Arc<AtomicBool>,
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
        Self::start_path(path_for_current_user(), queue)
    }

    fn start_path(path: String, queue: Arc<Mutex<VecDeque<String>>>) -> Option<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<bool>();
        let thread = {
            let (path, stop) = (path.clone(), stop.clone());
            std::thread::spawn(move || serve(&path, &stop, &queue, ready_tx))
        };
        match ready_rx.recv_timeout(Duration::from_secs(3)) {
            Ok(true) => Some(Self {
                stop,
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
    let handle = unsafe {
        CreateNamedPipeW(
            &HSTRING::from(path),
            PIPE_ACCESS_INBOUND | FILE_FLAG_FIRST_PIPE_INSTANCE,
            NAMED_PIPE_MODE(
                PIPE_TYPE_BYTE.0
                    | PIPE_READMODE_BYTE.0
                    | PIPE_NOWAIT.0
                    | PIPE_REJECT_REMOTE_CLIENTS.0,
            ),
            1,
            0,
            MAX_LINE as u32 + 8,
            0,
            Some(&attributes),
        )
    };
    if handle.is_invalid() {
        let _ = ready.send(false);
        return;
    }
    let _ = ready.send(true);
    while !stop.load(Ordering::SeqCst) {
        let connected = unsafe { ConnectNamedPipe(handle, None) };
        let error = unsafe { windows::Win32::Foundation::GetLastError() };
        let alive = connected.is_err()
            && (error == windows::Win32::Foundation::ERROR_PIPE_CONNECTED
                || error == windows::Win32::Foundation::ERROR_NO_DATA);
        if !alive {
            std::thread::sleep(Duration::from_millis(10));
            continue;
        }
        if let Some(line) = read_line(handle, stop) {
            let mut q = queue.lock().unwrap_or_else(|e| e.into_inner());
            if !stop.load(Ordering::SeqCst) && q.len() < 8 {
                q.push_back(line);
            }
        }
        unsafe {
            let _ = DisconnectNamedPipe(handle);
        }
    }
    unsafe {
        let _ = DisconnectNamedPipe(handle);
        let _ = CloseHandle(handle);
    }
}

fn read_line(handle: HANDLE, stop: &AtomicBool) -> Option<String> {
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut data: Vec<u8> = Vec::new();
    let mut buffer = [0u8; 512];
    loop {
        if stop.load(Ordering::SeqCst) || Instant::now() >= deadline {
            return None;
        }
        let mut read = 0u32;
        let ok = unsafe { ReadFile(handle, Some(&mut buffer), Some(&mut read), None) };
        if ok.is_err() {
            if unsafe { windows::Win32::Foundation::GetLastError() }
                == windows::Win32::Foundation::ERROR_NO_DATA
            {
                std::thread::sleep(Duration::from_millis(10));
                continue;
            }
            break;
        }
        if read == 0 {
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
    send_path(&path_for_current_user(), raw)
}

fn send_path(path: &str, raw: &str) -> bool {
    if raw.len() >= MAX_LINE
        || raw.contains(['\r', '\n'])
        || crate::link_pipe::parse_message(raw.as_bytes()).is_none()
    {
        return false;
    }
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if let Some(handle) = connect_once(path) {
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
            let _ = WaitNamedPipeW(&HSTRING::from(path), 200);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_path() -> String {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        pipe_path(&format!(
            "test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ))
    }

    #[test]
    fn shutdown_does_not_wait_for_an_idle_or_partial_client() {
        for partial in [false, true] {
            let path = test_path();
            let queue = Arc::new(Mutex::new(VecDeque::new()));
            let mut server = LinkServer::start_path(path.clone(), queue.clone()).unwrap();
            let client = connect_once(&path).unwrap();
            if partial {
                let bytes = b"fairplay://open?url=https";
                let mut written = 0;
                unsafe { WriteFile(client, Some(bytes), Some(&mut written), None) }.unwrap();
            }
            std::thread::sleep(Duration::from_millis(50));
            let started = Instant::now();
            server.stop();
            assert!(started.elapsed() < Duration::from_secs(1));
            assert!(queue.lock().unwrap().is_empty());
            unsafe { CloseHandle(client) }.unwrap();
        }
    }

    #[test]
    fn idle_client_times_out_and_does_not_prevent_the_next_link() {
        let path = test_path();
        let queue = Arc::new(Mutex::new(VecDeque::new()));
        let mut server = LinkServer::start_path(path.clone(), queue.clone()).unwrap();
        let client = connect_once(&path).unwrap();
        std::thread::sleep(Duration::from_millis(3300));
        let raw = "fairplay://open?url=https%3A%2F%2Fa.example%2F";
        assert!(send_path(&path, raw));
        unsafe { CloseHandle(client) }.unwrap();
        let deadline = Instant::now() + Duration::from_secs(1);
        while queue.lock().unwrap().is_empty() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }
        server.stop();
        assert_eq!(queue.lock().unwrap().len(), 1);
    }

    #[test]
    fn a_link_sent_to_the_pipe_reaches_the_queue() {
        let queue = Arc::new(Mutex::new(VecDeque::new()));
        let path = test_path();
        let Some(mut server) = LinkServer::start_path(path.clone(), queue.clone()) else {
            panic!("the link pipe could not start");
        };
        let raw = "fairplay://open?url=https%3A%2F%2Fa.example%2F";
        assert!(send_path(&path, raw));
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
