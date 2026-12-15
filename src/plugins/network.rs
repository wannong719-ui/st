use super::error;
use std::{
    ffi::c_void,
    ptr,
    time::{Duration, Instant},
};
use windows::{
    Win32::Networking::WinHttp::*,
    core::{Error, PCWSTR, Result, w},
};

struct Handle(*mut c_void);
impl Handle {
    fn new(ptr: *mut c_void) -> Result<Self> {
        if ptr.is_null() {
            Err(Error::from_thread())
        } else {
            Ok(Self(ptr))
        }
    }
}
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            let _ = WinHttpCloseHandle(self.0);
        }
    }
}

// WinHTTP follows GitHub's HTTPS release-asset redirects. No credentials or screenshot data.
pub fn get(host: &str, path: &str, limit: usize) -> Result<Vec<u8>> {
    let checking_app = host == "api.github.com";
    let host: Vec<_> = host.encode_utf16().chain(Some(0)).collect();
    let path: Vec<_> = path.encode_utf16().chain(Some(0)).collect();
    let start = Instant::now();
    unsafe {
        let session = Handle::new(WinHttpOpen(
            w!("ST/1.0"),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        ))?;
        WinHttpSetTimeouts(session.0, 5000, 5000, 5000, 15000)?;
        let conn = Handle::new(WinHttpConnect(session.0, PCWSTR(host.as_ptr()), 443, 0))?;
        let req = Handle::new(WinHttpOpenRequest(
            conn.0,
            w!("GET"),
            PCWSTR(path.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            ptr::null(),
            WINHTTP_FLAG_SECURE,
        ))?;
        WinHttpSendRequest(req.0, None, None, 0, 0, 0)?;
        WinHttpReceiveResponse(req.0, ptr::null_mut())?;
        let mut status = 0u32;
        WinHttpQueryHeaders(
            req.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some((&raw mut status).cast()),
            &mut 4u32,
            &mut 0u32,
        )?;
        match status {
            200 => {}
            404 if checking_app => return Err(error("ST 尚未在 GitHub 发布正式版本（HTTP 404）")),
            404 => {
                return Err(error(
                    "GitHub 尚未发布该文件（HTTP 404），可以离线导入已签名的插件",
                ));
            }
            _ => return Err(error(format!("GitHub 返回 HTTP {status}"))),
        }
        let mut output = Vec::new();
        let mut chunk = [0u8; 32768];
        loop {
            let mut n = 0;
            WinHttpReadData(req.0, chunk.as_mut_ptr().cast(), chunk.len() as u32, &mut n)?;
            if n == 0 {
                return Ok(output);
            }
            if output.len() + n as usize > limit {
                return Err(error("下载文件过大"));
            }
            if start.elapsed() > Duration::from_secs(120) {
                return Err(error("下载超时"));
            }
            output.extend_from_slice(&chunk[..n as usize]);
        }
    }
}
