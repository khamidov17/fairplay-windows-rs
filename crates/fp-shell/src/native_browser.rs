use crate::native_browser_policy::{self, MAX_COOKIE_BYTES, MAX_COOKIES};
use fp_app::ports::NetFailure;
use fp_app::win::{NativeBrowserSession, NativeSession};
use std::collections::VecDeque;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::time::{Duration, Instant};
use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2CookieList;
use windows::core::{PWSTR, Result};
use zeroize::{Zeroize, Zeroizing};

pub struct Request {
    pub target: String,
    deadline: Instant,
    live: Arc<AtomicBool>,
    sender: mpsc::SyncSender<std::result::Result<NativeSession, NetFailure>>,
}
impl Request {
    pub fn live(&self) -> bool {
        self.live.load(Ordering::Acquire) && Instant::now() < self.deadline
    }
    pub fn complete(self, result: std::result::Result<NativeSession, NetFailure>) {
        if self.live() {
            let _ = self.sender.try_send(result);
        }
    }
}

#[derive(Default)]
pub struct BrowserSession {
    pending: Mutex<VecDeque<Request>>,
    cancelled: AtomicBool,
}
impl BrowserSession {
    pub fn take(&self) -> Vec<Request> {
        self.pending
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .drain(..)
            .filter(Request::live)
            .collect()
    }
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        for request in self.take() {
            request.complete(Err(NetFailure::Cancelled));
        }
    }
    fn request(
        &self,
        target: &str,
        timeout: Duration,
    ) -> std::result::Result<NativeSession, NetFailure> {
        if !native_browser_policy::target_allowed(target) {
            return Err(NetFailure::Refused);
        }
        if self.cancelled.load(Ordering::Acquire) {
            return Err(NetFailure::Cancelled);
        }
        let (sender, receiver) = mpsc::sync_channel(1);
        let live = Arc::new(AtomicBool::new(true));
        {
            let mut pending = self
                .pending
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            pending.retain(Request::live);
            if pending.len() >= 8 {
                return Err(NetFailure::Refused);
            }
            pending.push_back(Request {
                target: target.into(),
                deadline: Instant::now() + timeout,
                live: live.clone(),
                sender,
            });
        }
        let started = Instant::now();
        let result = loop {
            if self.cancelled.load(Ordering::Acquire) {
                break Err(NetFailure::Cancelled);
            }
            if started.elapsed() >= timeout {
                break Err(NetFailure::Timeout);
            }
            match receiver.recv_timeout(
                Duration::from_millis(50).min(timeout.saturating_sub(started.elapsed())),
            ) {
                Ok(result) => break result,
                Err(mpsc::RecvTimeoutError::Disconnected) => break Err(NetFailure::Cancelled),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
        };
        live.store(false, Ordering::Release);
        result
    }
}
impl NativeBrowserSession for BrowserSession {
    fn cancel(&self) {
        BrowserSession::cancel(self);
    }
    fn snapshot(
        &self,
        target: &str,
        timeout: Duration,
    ) -> std::result::Result<NativeSession, NetFailure> {
        self.request(target, timeout.min(Duration::from_secs(8)))
    }
}

fn secret_string(pointer: PWSTR) -> Result<Zeroizing<String>> {
    if pointer.is_null() {
        return Ok(Zeroizing::new(String::new()));
    }
    let value = webview2_com::CoTaskMemPWSTR::from(pointer);
    unsafe {
        let slice = pointer.as_wide();
        let decoded = String::from_utf16(slice)
            .map(Zeroizing::new)
            .map_err(|_| windows::core::Error::from(windows::Win32::Foundation::E_FAIL));
        std::slice::from_raw_parts_mut(pointer.0, slice.len()).zeroize();
        drop(value);
        decoded
    }
}

pub fn cookies(list: &ICoreWebView2CookieList) -> Result<NativeSession> {
    let refused = || windows::core::Error::from(windows::Win32::Foundation::E_FAIL);
    unsafe {
        let mut count = 0;
        list.Count(&mut count)?;
        if count as usize > MAX_COOKIES {
            return Err(refused());
        }
        let mut header = Zeroizing::new(String::new());
        let mut csrf = Zeroizing::new(String::new());
        for index in 0..count {
            let cookie = list.GetValueAtIndex(index)?;
            let mut raw = PWSTR::null();
            cookie.Name(&mut raw)?;
            let name = secret_string(raw)?;
            let mut raw = PWSTR::null();
            cookie.Value(&mut raw)?;
            let value = secret_string(raw)?;
            if !native_browser_policy::cookie_allowed(&name, &value)
                || header
                    .len()
                    .saturating_add(name.len())
                    .saturating_add(value.len())
                    .saturating_add(3)
                    > MAX_COOKIE_BYTES
            {
                return Err(refused());
            }
            if !header.is_empty() {
                header.push_str("; ");
            }
            header.push_str(&name);
            header.push('=');
            header.push_str(&value);
            if name.as_str() == "csrftoken" && csrf.is_empty() {
                csrf.push_str(&value);
            }
        }
        Ok(NativeSession {
            cookies: header,
            csrf,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const TARGET: &str = "https://10.200.31.64:8443/api/fairplay/native/claim/1";
    #[test]
    fn cancelled_and_expired_requests_never_expose_session_data() {
        let session = BrowserSession::default();
        assert!(matches!(
            session.request(TARGET, Duration::from_millis(1)),
            Err(NetFailure::Timeout)
        ));
        assert!(session.take().is_empty());
        session.cancel();
        assert!(matches!(
            session.snapshot(TARGET, Duration::from_secs(8)),
            Err(NetFailure::Cancelled)
        ));
        assert!(matches!(
            session.snapshot("https://evil.test/", Duration::from_secs(8)),
            Err(NetFailure::Refused)
        ));
    }
    #[test]
    fn ui_delivery_and_shutdown_are_bounded_without_network() {
        let session = Arc::new(BrowserSession::default());
        let worker = session.clone();
        let thread = std::thread::spawn(move || worker.snapshot(TARGET, Duration::from_secs(8)));
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let pending = session.take();
            if let Some(request) = pending.into_iter().next() {
                request.complete(Ok(NativeSession {
                    cookies: Zeroizing::new("a=b".into()),
                    csrf: Zeroizing::new("c".into()),
                }));
                break;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(1));
        }
        let received = thread.join().unwrap().unwrap();
        assert_eq!(received.cookies.as_str(), "a=b");
        let worker = session.clone();
        let thread = std::thread::spawn(move || worker.snapshot(TARGET, Duration::from_secs(8)));
        session.cancel();
        assert!(matches!(thread.join().unwrap(), Err(NetFailure::Cancelled)));
    }
}

#[cfg(test)]
mod cookie_tests {
    use super::*;
    use webview2_com::Microsoft::Web::WebView2::Win32::*;
    use windows::Win32::Foundation::E_FAIL;
    use windows::core::{BOOL, PCWSTR, implement};
    #[implement(ICoreWebView2Cookie)]
    struct Cookie {
        name: String,
        value: String,
    }
    impl ICoreWebView2Cookie_Impl for Cookie_Impl {
        fn Name(&self, value: *mut PWSTR) -> Result<()> {
            unsafe {
                value.write(webview2_com::CoTaskMemPWSTR::from(self.name.as_str()).take());
            }
            Ok(())
        }
        fn Value(&self, value: *mut PWSTR) -> Result<()> {
            unsafe {
                value.write(webview2_com::CoTaskMemPWSTR::from(self.value.as_str()).take());
            }
            Ok(())
        }
        fn SetValue(&self, _: &PCWSTR) -> Result<()> {
            Err(E_FAIL.into())
        }
        fn Domain(&self, _: *mut PWSTR) -> Result<()> {
            Err(E_FAIL.into())
        }
        fn Path(&self, _: *mut PWSTR) -> Result<()> {
            Err(E_FAIL.into())
        }
        fn Expires(&self, _: *mut f64) -> Result<()> {
            Err(E_FAIL.into())
        }
        fn SetExpires(&self, _: f64) -> Result<()> {
            Err(E_FAIL.into())
        }
        fn IsHttpOnly(&self, _: *mut BOOL) -> Result<()> {
            Err(E_FAIL.into())
        }
        fn SetIsHttpOnly(&self, _: BOOL) -> Result<()> {
            Err(E_FAIL.into())
        }
        fn SameSite(&self, _: *mut COREWEBVIEW2_COOKIE_SAME_SITE_KIND) -> Result<()> {
            Err(E_FAIL.into())
        }
        fn SetSameSite(&self, _: COREWEBVIEW2_COOKIE_SAME_SITE_KIND) -> Result<()> {
            Err(E_FAIL.into())
        }
        fn IsSecure(&self, _: *mut BOOL) -> Result<()> {
            Err(E_FAIL.into())
        }
        fn SetIsSecure(&self, _: BOOL) -> Result<()> {
            Err(E_FAIL.into())
        }
        fn IsSession(&self, _: *mut BOOL) -> Result<()> {
            Err(E_FAIL.into())
        }
    }
    #[implement(ICoreWebView2CookieList)]
    struct List(Vec<ICoreWebView2Cookie>);
    impl ICoreWebView2CookieList_Impl for List_Impl {
        fn Count(&self, value: *mut u32) -> Result<()> {
            unsafe {
                value.write(self.0.len() as u32);
            }
            Ok(())
        }
        fn GetValueAtIndex(&self, index: u32) -> Result<ICoreWebView2Cookie> {
            self.0
                .get(index as usize)
                .cloned()
                .ok_or_else(|| E_FAIL.into())
        }
    }
    fn list(values: &[(&str, &str)]) -> ICoreWebView2CookieList {
        List(
            values
                .iter()
                .map(|(name, value)| {
                    Cookie {
                        name: (*name).into(),
                        value: (*value).into(),
                    }
                    .into()
                })
                .collect(),
        )
        .into()
    }
    #[test]
    fn cookie_com_snapshot_builds_exact_header_and_csrf_without_browser_or_network() {
        let snapshot = cookies(&list(&[
            ("sessionid", "session"),
            ("csrftoken", "csrf"),
            ("other", "extra"),
        ]))
        .unwrap();
        assert_eq!(
            snapshot.cookies.as_str(),
            "sessionid=session; csrftoken=csrf; other=extra"
        );
        assert_eq!(snapshot.csrf.as_str(), "csrf");
        let empty = cookies(&list(&[])).unwrap();
        assert!(empty.cookies.is_empty() && empty.csrf.is_empty());
        assert!(cookies(&list(&[("sessionid", "value; injected=secret")])).is_err());
        assert!(cookies(&list(&[("sessionid", "value\r\nX-Header: secret")])).is_err());
        assert!(cookies(&list(&[("a", &"a".repeat(MAX_COOKIE_BYTES))])).is_err());
    }
}
