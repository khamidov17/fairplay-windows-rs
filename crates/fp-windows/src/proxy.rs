pub use fp_core::proxy::ProxyRoute;
use fp_core::proxy::{
    ProxyConfigError, is_loopback, resolved_route, route_after_failed_discovery, static_route,
    target,
};
use std::ffi::c_void;
use std::fmt;
use std::ptr::null;
use windows_sys::Win32::Foundation::GlobalFree;
use windows_sys::Win32::Networking::WinHttp::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProxyError {
    Configuration(ProxyConfigError),
    Windows(u32),
    InvalidWindowsResult,
}

impl fmt::Display for ProxyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Configuration(error) => error.fmt(f),
            Self::Windows(code) => write!(f, "system proxy resolution failed: {code}"),
            Self::InvalidWindowsResult => f.write_str("system proxy result is invalid"),
        }
    }
}

impl std::error::Error for ProxyError {}

impl From<ProxyConfigError> for ProxyError {
    fn from(error: ProxyConfigError) -> Self {
        Self::Configuration(error)
    }
}

pub fn resolve_proxy(raw_url: &str) -> Result<ProxyRoute, ProxyError> {
    let url = target(raw_url)?;
    if is_loopback(&url) {
        return Ok(ProxyRoute::Direct);
    }
    let mut config = UserConfig(WINHTTP_CURRENT_USER_IE_PROXY_CONFIG::default());
    if unsafe { WinHttpGetIEProxyConfigForCurrentUser(&mut config.0) } == 0 {
        // No per-user settings (service accounts, fresh profiles) or unreadable ones: use the machine-wide
        // WinHTTP configuration, and connect directly when that is not readable either.
        let mut fallback = ProxyInfo(WINHTTP_PROXY_INFO::default());
        if unsafe { WinHttpGetDefaultProxyConfiguration(&mut fallback.0) } == 0 {
            return Ok(ProxyRoute::Direct);
        }
        return Ok(fallback.route(&url, false).unwrap_or(ProxyRoute::Direct));
    }
    let pac = unsafe { read_wide(config.0.lpszAutoConfigUrl)? };
    let proxy = unsafe { read_wide(config.0.lpszProxy)? };
    let bypass = unsafe { read_wide(config.0.lpszProxyBypass)? };
    if config.0.fAutoDetect != 0 || !pac.is_empty() {
        // "Automatically detect settings" is on by default. On a network without WPAD or an unreachable PAC
        // the discovery fails; that is not an error, it means there is no proxy to use.
        return Ok(
            match discover(
                &url,
                config.0.fAutoDetect != 0,
                &pac,
                config.0.lpszAutoConfigUrl,
            ) {
                Some(Ok(route)) => route,
                Some(Err(error)) => return Err(error),
                None => route_after_failed_discovery(&url, &proxy, &bypass),
            },
        );
    }
    Ok(static_route(&url, &proxy, &bypass)?)
}

/// `None` when WinHTTP could not run discovery or discovery failed, so the caller falls back.
fn discover(
    url: &url::Url,
    auto_detect: bool,
    pac: &str,
    pac_ptr: *mut u16,
) -> Option<Result<ProxyRoute, ProxyError>> {
    let user_agent: Vec<u16> = "FairPlay/NativeProxy"
        .encode_utf16()
        .chain(Some(0))
        .collect();
    let handle = unsafe {
        WinHttpOpen(
            user_agent.as_ptr(),
            WINHTTP_ACCESS_TYPE_NO_PROXY,
            null(),
            null(),
            0,
        )
    };
    if handle.is_null() {
        return None;
    }
    let session = Session(handle);
    if unsafe { WinHttpSetTimeouts(session.0, 20_000, 20_000, 20_000, 20_000) } == 0 {
        return None;
    }
    let mut options = WINHTTP_AUTOPROXY_OPTIONS {
        fAutoLogonIfChallenged: 1,
        ..Default::default()
    };
    if !pac.is_empty() {
        options.dwFlags |= WINHTTP_AUTOPROXY_CONFIG_URL;
        options.lpszAutoConfigUrl = pac_ptr;
    }
    if auto_detect {
        options.dwFlags |= WINHTTP_AUTOPROXY_AUTO_DETECT;
        options.dwAutoDetectFlags = WINHTTP_AUTO_DETECT_TYPE_DHCP | WINHTTP_AUTO_DETECT_TYPE_DNS_A;
    }
    let wide_url: Vec<u16> = url.as_str().encode_utf16().chain(Some(0)).collect();
    let mut resolved = ProxyInfo(WINHTTP_PROXY_INFO::default());
    if unsafe { WinHttpGetProxyForUrl(session.0, wide_url.as_ptr(), &mut options, &mut resolved.0) }
        == 0
    {
        return None;
    }
    Some(resolved.route(url, true))
}

struct UserConfig(WINHTTP_CURRENT_USER_IE_PROXY_CONFIG);

impl Drop for UserConfig {
    fn drop(&mut self) {
        for pointer in [
            self.0.lpszAutoConfigUrl,
            self.0.lpszProxy,
            self.0.lpszProxyBypass,
        ] {
            if !pointer.is_null() {
                unsafe {
                    GlobalFree(pointer.cast());
                }
            }
        }
    }
}

struct ProxyInfo(WINHTTP_PROXY_INFO);

impl ProxyInfo {
    fn route(&self, url: &url::Url, resolved: bool) -> Result<ProxyRoute, ProxyError> {
        match self.0.dwAccessType {
            WINHTTP_ACCESS_TYPE_NO_PROXY => Ok(ProxyRoute::Direct),
            WINHTTP_ACCESS_TYPE_NAMED_PROXY => {
                let proxy = unsafe { read_wide(self.0.lpszProxy)? };
                if proxy.is_empty() {
                    return Err(ProxyError::InvalidWindowsResult);
                }
                if resolved {
                    resolved_route(&proxy)?;
                }
                let bypass = unsafe { read_wide(self.0.lpszProxyBypass)? };
                Ok(static_route(url, &proxy, &bypass)?)
            }
            _ => Err(ProxyError::InvalidWindowsResult),
        }
    }
}

impl Drop for ProxyInfo {
    fn drop(&mut self) {
        for pointer in [self.0.lpszProxy, self.0.lpszProxyBypass] {
            if !pointer.is_null() {
                unsafe {
                    GlobalFree(pointer.cast());
                }
            }
        }
    }
}

struct Session(*mut c_void);

impl Drop for Session {
    fn drop(&mut self) {
        unsafe {
            WinHttpCloseHandle(self.0);
        }
    }
}

unsafe fn read_wide(pointer: *const u16) -> Result<String, ProxyError> {
    if pointer.is_null() {
        return Ok(String::new());
    }
    let mut length = 0;
    while length <= 32_768 {
        if unsafe { *pointer.add(length) } == 0 {
            return String::from_utf16(unsafe { std::slice::from_raw_parts(pointer, length) })
                .map_err(|_| ProxyError::InvalidWindowsResult);
        }
        length += 1;
    }
    Err(ProxyError::InvalidWindowsResult)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_is_direct_without_touching_system_settings() {
        for url in [
            "https://127.0.0.1:18444/v1/update",
            "https://localhost:8443/",
            "https://[::1]/",
        ] {
            assert_eq!(resolve_proxy(url), Ok(ProxyRoute::Direct));
        }
    }

    #[test]
    fn invalid_destinations_are_refused_before_proxy_discovery() {
        for url in [
            "file:///private",
            "https://user:password@example.test/",
            "https://example.test/\n",
        ] {
            assert!(matches!(
                resolve_proxy(url),
                Err(ProxyError::Configuration(_))
            ));
        }
    }

    #[test]
    fn owned_windows_text_is_bounded_and_unicode_checked() {
        let valid: Vec<u16> = "proxy.example:8080".encode_utf16().chain(Some(0)).collect();
        assert_eq!(
            unsafe { read_wide(valid.as_ptr()) }.unwrap(),
            "proxy.example:8080"
        );
        assert_eq!(unsafe { read_wide(null()) }.unwrap(), "");
        assert!(unsafe { read_wide([0xd800, 0].as_ptr()) }.is_err());
        let oversized = vec![b'a' as u16; 32_769];
        assert!(unsafe { read_wide(oversized.as_ptr()) }.is_err());
    }

    #[test]
    fn windows_access_type_is_explicit_and_unknown_is_refused() {
        let url = target("https://example.test/").unwrap();
        let mut info = ProxyInfo(WINHTTP_PROXY_INFO {
            dwAccessType: WINHTTP_ACCESS_TYPE_NO_PROXY,
            ..Default::default()
        });
        assert_eq!(info.route(&url, true).unwrap(), ProxyRoute::Direct);
        info.0.dwAccessType = WINHTTP_ACCESS_TYPE_NAMED_PROXY;
        assert_eq!(
            info.route(&url, true),
            Err(ProxyError::InvalidWindowsResult)
        );
        info.0.dwAccessType = WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY;
        assert_eq!(
            info.route(&url, true),
            Err(ProxyError::InvalidWindowsResult)
        );
    }
}
