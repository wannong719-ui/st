use std::{
    ffi::c_void,
    ptr,
    time::{Duration, Instant},
};
use windows::{
    Win32::{Foundation::ERROR_FILE_TOO_LARGE, Networking::WinHttp::*},
    core::{Error, HRESULT, PCWSTR, Result, w},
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

pub enum Response {
    Body(Vec<u8>),
    Status(u32),
}

// A GitHub status has different meanings for release checks and package downloads.
pub fn get(host: &str, path: &str, limit: usize) -> Result<Response> {
    get_with_progress(host, path, limit, |_| {})
}

pub fn get_with_progress(
    host: &str,
    path: &str,
    limit: usize,
    mut progress: impl FnMut(usize),
) -> Result<Response> {
    get_cancellable(host, path, limit, |n| {
        progress(n);
        Ok(())
    })
}

pub fn get_cancellable(
    host: &str,
    path: &str,
    limit: usize,
    mut progress: impl FnMut(usize) -> Result<()>,
) -> Result<Response> {
    request(host, path, limit, false, None, &mut progress)
}

// Keep fallback metadata checks shorter than package downloads.
pub fn metadata(host: &str, path: &str, limit: usize) -> Result<Response> {
    request(host, path, limit, true, None, &mut |_| Ok(()))
}

// The Contents API normally returns a JSON envelope. Request the exact signed bytes.
pub fn github_content(path: &str, limit: usize) -> Result<Response> {
    let accept: Vec<_> = "Accept: application/vnd.github.raw+json\r\n"
        .encode_utf16()
        .collect();
    request(
        "api.github.com",
        path,
        limit,
        true,
        Some(&accept),
        &mut |_| Ok(()),
    )
}

fn request(
    host: &str,
    path: &str,
    limit: usize,
    metadata: bool,
    headers: Option<&[u16]>,
    progress: &mut dyn FnMut(usize) -> Result<()>,
) -> Result<Response> {
    let host: Vec<_> = host.encode_utf16().chain(Some(0)).collect();
    let path: Vec<_> = path.encode_utf16().chain(Some(0)).collect();
    let start = Instant::now();
    unsafe {
        let session = Handle::new(WinHttpOpen(
            w!("ST"),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        ))?;
        let timeout = if metadata { 3000 } else { 5000 };
        WinHttpSetTimeouts(
            session.0,
            timeout,
            timeout,
            timeout,
            if metadata { 5000 } else { 15000 },
        )?;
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
        WinHttpSendRequest(req.0, headers, None, 0, 0, 0)?;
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
        if status != 200 {
            return Ok(Response::Status(status));
        }
        let mut output = Vec::new();
        let mut chunk = [0u8; 32768];
        loop {
            let mut n = 0;
            WinHttpReadData(req.0, chunk.as_mut_ptr().cast(), chunk.len() as u32, &mut n)?;
            if n == 0 {
                return Ok(Response::Body(output));
            }
            if output.len() + n as usize > limit {
                return Err(Error::new(
                    ERROR_FILE_TOO_LARGE.to_hresult(),
                    "下载文件过大",
                ));
            }
            if start.elapsed() > Duration::from_secs(if metadata { 10 } else { 120 }) {
                return Err(Error::new(
                    HRESULT::from_win32(ERROR_WINHTTP_TIMEOUT),
                    "下载超时",
                ));
            }
            output.extend_from_slice(&chunk[..n as usize]);
            progress(output.len())?;
        }
    }
}
