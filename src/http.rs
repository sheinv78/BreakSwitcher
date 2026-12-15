use std::{
    ffi::c_void,
    ptr::{null, null_mut},
};
use windows_sys::Win32::Networking::WinHttp::*;
use windows_sys::core::w;

struct Handle(*mut c_void);
impl Handle {
    fn new(value: *mut c_void) -> Option<Self> {
        (!value.is_null()).then_some(Self(value))
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            WinHttpCloseHandle(self.0);
        }
    }
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain([0]).collect()
}

pub fn get(host: &str, path: &str, limit: usize, allow_redirect: bool) -> Option<Vec<u8>> {
    unsafe {
        let session = Handle::new(WinHttpOpen(
            w!("BreakSwitcher"),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            null(),
            null(),
            0,
        ))?;
        if WinHttpSetTimeouts(session.0, 5000, 5000, 10000, 15000) == 0 {
            return None;
        }
        let server = Handle::new(WinHttpConnect(session.0, wide(host).as_ptr(), 443, 0))?;
        let request = Handle::new(WinHttpOpenRequest(
            server.0,
            w!("GET"),
            wide(path).as_ptr(),
            null(),
            null(),
            null(),
            WINHTTP_FLAG_SECURE,
        ))?;
        // API должен ответить напрямую. Для файла GitHub использует перенаправление на CDN.
        let policy = if allow_redirect {
            WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP
        } else {
            WINHTTP_OPTION_REDIRECT_POLICY_NEVER
        };
        for (id, value) in [
            (WINHTTP_OPTION_REDIRECT_POLICY, policy),
            (WINHTTP_OPTION_DISABLE_FEATURE, WINHTTP_DISABLE_COOKIES),
        ] {
            if WinHttpSetOption(request.0, id, (&raw const value).cast(), 4) == 0 {
                return None;
            }
        }
        if WinHttpSendRequest(request.0, null(), 0, null(), 0, 0, 0) == 0
            || WinHttpReceiveResponse(request.0, null_mut()) == 0
        {
            return None;
        }
        let mut status = 0u32;
        let mut length = 4u32;
        if WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            null(),
            (&raw mut status).cast(),
            &mut length,
            null_mut(),
        ) == 0
            || status != 200
        {
            return None;
        }
        let mut result = Vec::new();
        let mut buffer = [0u8; 16384];
        loop {
            let mut received = 0;
            if WinHttpReadData(
                request.0,
                buffer.as_mut_ptr().cast(),
                buffer.len() as u32,
                &mut received,
            ) == 0
                || result.len() + received as usize > limit
            {
                return None;
            }
            if received == 0 {
                return Some(result);
            }
            result.extend_from_slice(&buffer[..received as usize]);
        }
    }
}
