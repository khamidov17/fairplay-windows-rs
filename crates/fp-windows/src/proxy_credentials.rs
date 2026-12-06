//! The signed-in Windows user's default credentials for a proxy (C# `CredentialCache.DefaultCredentials`),
//! through SSPI. No password is ever read or stored: Windows holds the logon credentials and only
//! hands back a security token.

use fp_core::proxy_auth::{DefaultCredentials, Scheme, Session};
use std::io;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Security::Authentication::Identity::{
    AcquireCredentialsHandleW, DeleteSecurityContext, FreeContextBuffer, FreeCredentialsHandle,
    ISC_REQ_ALLOCATE_MEMORY, ISC_REQ_CONNECTION, InitializeSecurityContextW, SECBUFFER_TOKEN,
    SECBUFFER_VERSION, SECPKG_CRED_OUTBOUND, SecBuffer, SecBufferDesc,
};
use windows_sys::Win32::Security::Credentials::SecHandle;

const SEC_E_OK: i32 = 0;
const SEC_I_CONTINUE_NEEDED: i32 = 0x0009_0312;
const MAX_TOKEN: u32 = 48 * 1024;

pub struct WindowsDefaultCredentials;

impl DefaultCredentials for WindowsDefaultCredentials {
    fn session(&mut self, scheme: Scheme, proxy_host: &str) -> io::Result<Box<dyn Session>> {
        Ok(Box::new(SspiSession::new(scheme, proxy_host)?))
    }
}

struct SspiSession {
    credentials: SecHandle,
    context: Option<SecHandle>,
    target: Vec<u16>,
    complete: bool,
}

impl SspiSession {
    fn new(scheme: Scheme, proxy_host: &str) -> io::Result<Self> {
        if proxy_host.is_empty() || proxy_host.chars().any(char::is_control) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let package: Vec<u16> = scheme.name().encode_utf16().chain(Some(0)).collect();
        let mut credentials = SecHandle {
            dwLower: 0,
            dwUpper: 0,
        };
        let mut expiry = 0i64;
        // SAFETY: a null identity asks SSPI for the caller's default (logon) credentials; every
        // pointer is live for the call and the handle is freed in Drop.
        let status = unsafe {
            AcquireCredentialsHandleW(
                null(),
                package.as_ptr(),
                SECPKG_CRED_OUTBOUND,
                null(),
                null(),
                None,
                null(),
                &mut credentials,
                &mut expiry,
            )
        };
        if status != SEC_E_OK {
            return Err(io::Error::from_raw_os_error(status));
        }
        let target = format!("HTTP/{proxy_host}")
            .encode_utf16()
            .chain(Some(0))
            .collect();
        Ok(Self {
            credentials,
            context: None,
            target,
            complete: false,
        })
    }
}

impl Session for SspiSession {
    fn step(&mut self, server_token: Option<&[u8]>) -> io::Result<Vec<u8>> {
        if self.complete {
            return Ok(Vec::new());
        }
        if let Some(token) = server_token
            && (token.is_empty() || token.len() > MAX_TOKEN as usize || self.context.is_none())
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut owned = server_token.map(<[u8]>::to_vec).unwrap_or_default();
        let mut input = SecBuffer {
            cbBuffer: owned.len() as u32,
            BufferType: SECBUFFER_TOKEN,
            pvBuffer: if owned.is_empty() {
                null_mut()
            } else {
                owned.as_mut_ptr().cast()
            },
        };
        let input_desc = SecBufferDesc {
            ulVersion: SECBUFFER_VERSION,
            cBuffers: 1,
            pBuffers: &mut input,
        };
        let mut output = SecBuffer {
            cbBuffer: 0,
            BufferType: SECBUFFER_TOKEN,
            pvBuffer: null_mut(),
        };
        let mut output_desc = SecBufferDesc {
            ulVersion: SECBUFFER_VERSION,
            cBuffers: 1,
            pBuffers: &mut output,
        };
        let mut next = SecHandle {
            dwLower: 0,
            dwUpper: 0,
        };
        let mut attributes = 0u32;
        let mut expiry = 0i64;
        let existing = self.context.as_ref().map(|c| c as *const SecHandle);
        // SAFETY: the credential and (when present) context handles belong to this session, the
        // buffer descriptors point at live buffers, and SSPI allocates the output token.
        let status = unsafe {
            InitializeSecurityContextW(
                &self.credentials,
                existing.unwrap_or(null()),
                self.target.as_ptr(),
                ISC_REQ_ALLOCATE_MEMORY | ISC_REQ_CONNECTION,
                0,
                0x10, // SECURITY_NATIVE_DREP
                if server_token.is_some() {
                    &input_desc
                } else {
                    null()
                },
                0,
                if existing.is_some() {
                    null_mut()
                } else {
                    &mut next
                },
                &mut output_desc,
                &mut attributes,
                &mut expiry,
            )
        };
        if existing.is_none() && (next.dwLower != 0 || next.dwUpper != 0) {
            self.context = Some(next);
        }
        let token = if output.pvBuffer.is_null() {
            Vec::new()
        } else {
            let length = (output.cbBuffer).min(MAX_TOKEN) as usize;
            // SAFETY: SSPI returned `cbBuffer` bytes at `pvBuffer`; they are copied and freed.
            let bytes = unsafe { std::slice::from_raw_parts(output.pvBuffer.cast::<u8>(), length) }
                .to_vec();
            unsafe { FreeContextBuffer(output.pvBuffer) };
            bytes
        };
        match status {
            SEC_E_OK => self.complete = true,
            SEC_I_CONTINUE_NEEDED => {}
            error => return Err(io::Error::from_raw_os_error(error)),
        }
        Ok(token)
    }
}

impl Drop for SspiSession {
    fn drop(&mut self) {
        // SAFETY: both handles were produced by SSPI for this session and are released once.
        unsafe {
            if let Some(context) = self.context.as_ref() {
                DeleteSecurityContext(context);
            }
            FreeCredentialsHandle(&self.credentials);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ntlm_first_token_comes_from_the_default_credentials_without_a_server() {
        let mut credentials = WindowsDefaultCredentials;
        let mut session = credentials
            .session(Scheme::Ntlm, "proxy.example.test")
            .expect("the NTLM package must be available to the signed-in user");
        let token = session.step(None).expect("first NTLM token");
        assert!(token.starts_with(b"NTLMSSP\0"));
        assert_eq!(token[8], 1, "message type 1 (negotiate)");
        assert!(
            session.step(Some(b"")).is_err(),
            "an empty server token is refused"
        );
    }

    #[test]
    fn a_hostile_proxy_name_cannot_form_a_target() {
        let mut credentials = WindowsDefaultCredentials;
        assert!(credentials.session(Scheme::Ntlm, "").is_err());
        assert!(credentials.session(Scheme::Ntlm, "a\r\nb").is_err());
    }
}
