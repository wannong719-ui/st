use std::{ffi::c_void, ptr};
use windows::{
    Win32::{
        Foundation::{E_FAIL, HINSTANCE, HWND, LPARAM, LRESULT, WPARAM},
        Networking::WinHttp::*,
        UI::WindowsAndMessaging::*,
    },
    core::{Error, PCWSTR, Result, w},
};

pub const WM_COMMAND_TRANSLATION: u32 = WM_APP + 17;
pub const RUN: usize = 10;
pub const COPY: usize = 11;
pub const CLOSE: usize = 12;
const CLASS: PCWSTR = w!("StTranslation");
const ENDPOINT: usize = 20;
const SOURCE: usize = 21;
const TARGET: usize = 22;
const TOKEN: usize = 23;
const INPUT: usize = 24;
const OUTPUT: usize = 25;

pub struct Window(HWND);

impl Window {
    pub fn register(instance: HINSTANCE) -> Result<()> {
        unsafe {
            let class = WNDCLASSW {
                hInstance: instance,
                hIcon: crate::icon::application(instance)?,
                lpfnWndProc: Some(procedure),
                lpszClassName: CLASS,
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                ..Default::default()
            };
            if RegisterClassW(&class) == 0 {
                return Err(Error::from_thread());
            }
        }
        Ok(())
    }

    pub fn show(instance: HINSTANCE, owner: HWND, input: &str) -> Result<Self> {
        unsafe {
            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_CONTROLPARENT,
                CLASS,
                w!("快捷翻译 · LibreTranslate"),
                WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                676,
                560,
                Some(owner),
                None,
                Some(instance),
                None,
            )?;
            let window = Self(hwnd);
            let font = crate::popup::legacy::attach(hwnd, RUN)?;
            let create = |class, title, style, id, x, y, width, height| -> Result<HWND> {
                let button = matches!(id, RUN | COPY | CLOSE);
                let control = CreateWindowExW(
                    WINDOW_EX_STYLE::default(),
                    class,
                    title,
                    WS_CHILD
                        | WS_VISIBLE
                        | WINDOW_STYLE(style)
                        | if button {
                            WINDOW_STYLE(BS_OWNERDRAW as u32)
                        } else {
                            WINDOW_STYLE(0)
                        },
                    x,
                    y,
                    width,
                    height,
                    Some(hwnd),
                    Some(HMENU(id as *mut _)),
                    Some(instance),
                    None,
                )?;
                crate::popup::legacy::control(control, font, button);
                Ok(control)
            };
            let edit = WS_TABSTOP.0 | ES_AUTOHSCROLL as u32;
            let multiline = WS_TABSTOP.0
                | WS_VSCROLL.0
                | ES_MULTILINE as u32
                | ES_WANTRETURN as u32
                | ES_AUTOVSCROLL as u32;
            create(w!("STATIC"), w!("服务地址"), 0, 0, 10, 14, 70, 24)?;
            create(
                w!("EDIT"),
                w!("http://127.0.0.1:5000"),
                edit,
                ENDPOINT,
                80,
                10,
                565,
                26,
            )?;
            create(w!("STATIC"), w!("源语言"), 0, 0, 10, 50, 70, 24)?;
            create(w!("EDIT"), w!("auto"), edit, SOURCE, 80, 46, 72, 26)?;
            create(w!("STATIC"), w!("目标语言"), 0, 0, 166, 50, 78, 24)?;
            create(w!("EDIT"), w!("zh"), edit, TARGET, 246, 46, 70, 26)?;
            create(w!("STATIC"), w!("API Key（可选）"), 0, 0, 330, 50, 110, 24)?;
            create(
                w!("EDIT"),
                w!(""),
                edit | ES_PASSWORD as u32,
                TOKEN,
                450,
                46,
                195,
                26,
            )?;
            create(
                w!("STATIC"),
                w!("点击翻译后，原文会发送到上方服务。离线使用需要本机 LibreTranslate。"),
                0,
                0,
                10,
                83,
                635,
                24,
            )?;
            create(w!("EDIT"), w!(""), multiline, INPUT, 10, 114, 635, 166)?;
            create(
                w!("EDIT"),
                w!(""),
                multiline | ES_READONLY as u32,
                OUTPUT,
                10,
                290,
                635,
                158,
            )?;
            for (id, title, x) in [
                (RUN, w!("翻译"), 362),
                (COPY, w!("复制译文"), 462),
                (CLOSE, w!("关闭"), 562),
            ] {
                create(w!("BUTTON"), title, WS_TABSTOP.0, id, x, 464, 83, 28)?;
            }
            window.set_input(input)?;
            window.focus();
            Ok(window)
        }
    }

    pub fn hwnd(&self) -> HWND {
        self.0
    }

    pub fn focus(&self) {
        unsafe {
            let _ = ShowWindow(self.0, SW_SHOW);
            let _ = SetForegroundWindow(self.0);
        }
    }

    pub fn set_input(&self, input: &str) -> Result<()> {
        set_text(self.0, INPUT, input)?;
        set_text(self.0, OUTPUT, "")
    }

    pub fn set_output(&self, output: &str) -> Result<()> {
        set_text(self.0, OUTPUT, output)
    }

    pub fn copy(&self) -> Result<()> {
        crate::clipboard::copy_text(self.0, &get_text(self.0, OUTPUT)?)
    }

    pub fn request(&self) -> Result<Request> {
        Request::new(
            &get_text(self.0, ENDPOINT)?,
            get_text(self.0, SOURCE)?,
            get_text(self.0, TARGET)?,
            get_text(self.0, TOKEN)?,
            get_text(self.0, INPUT)?,
        )
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.0);
        }
    }
}

fn set_text(hwnd: HWND, id: usize, value: &str) -> Result<()> {
    let value: Vec<_> = value.encode_utf16().chain(Some(0)).collect();
    unsafe { SetWindowTextW(GetDlgItem(Some(hwnd), id as i32)?, PCWSTR(value.as_ptr())) }
}

fn get_text(hwnd: HWND, id: usize) -> Result<String> {
    unsafe {
        let control = GetDlgItem(Some(hwnd), id as i32)?;
        let mut text = vec![0; GetWindowTextLengthW(control).max(0) as usize + 1];
        let count = GetWindowTextW(control, &mut text).max(0) as usize;
        Ok(String::from_utf16_lossy(&text[..count]))
    }
}

unsafe extern "system" fn procedure(hwnd: HWND, message: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        let command = match message {
            WM_CLOSE => CLOSE,
            WM_COMMAND if matches!(wp.0 & 0xffff, RUN | COPY | CLOSE) => wp.0 & 0xffff,
            _ => return DefWindowProcW(hwnd, message, wp, lp),
        };
        if let Ok(owner) = GetWindow(hwnd, GW_OWNER) {
            let _ = PostMessageW(
                Some(owner),
                WM_COMMAND_TRANSLATION,
                WPARAM(command),
                LPARAM(hwnd.0 as isize),
            );
        }
        LRESULT(0)
    }
}

struct Endpoint {
    host: String,
    port: u16,
    path: String,
    secure: bool,
}

impl Endpoint {
    fn parse(value: &str) -> Result<Self> {
        let (scheme, rest) = value.trim().split_once("://").ok_or_else(bad_endpoint)?;
        let secure = match scheme {
            "https" => true,
            "http" => false,
            _ => return Err(bad_endpoint()),
        };
        if rest
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, '@' | '\\' | '?' | '#' | '\0'))
        {
            return Err(bad_endpoint());
        }
        let (authority, suffix) = rest.split_once('/').unwrap_or((rest, ""));
        let (host, port) = if let Some((host, port)) = authority.rsplit_once(':') {
            (
                host,
                port.parse::<u16>()
                    .ok()
                    .filter(|&port| port != 0)
                    .ok_or_else(bad_endpoint)?,
            )
        } else {
            (authority, if secure { 443 } else { 80 })
        };
        if host.is_empty()
            || !host
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-'))
        {
            return Err(bad_endpoint());
        }
        let host = host.to_ascii_lowercase();
        if !secure && !matches!(host.as_str(), "localhost" | "127.0.0.1") {
            return Err(bad_endpoint());
        }
        let path = if suffix.is_empty() {
            "/translate".to_owned()
        } else {
            format!("/{suffix}")
        };
        Ok(Self {
            host,
            port,
            path,
            secure,
        })
    }
}

fn bad_endpoint() -> Error {
    Error::new(
        E_FAIL,
        "请输入 HTTPS 服务地址，或本机 HTTP 地址（localhost / 127.0.0.1）",
    )
}

pub struct Request {
    endpoint: Endpoint,
    payload: Vec<u8>,
}

impl Request {
    fn new(
        address: &str,
        source: String,
        target: String,
        api_key: String,
        text: String,
    ) -> Result<Self> {
        let endpoint = Endpoint::parse(address)?;
        let language = |value: &str| {
            !value.is_empty()
                && value.len() <= 24
                && value
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-')
        };
        let (source, target) = (source.trim(), target.trim());
        if text.trim().is_empty() || text.len() > 128 * 1024 {
            return Err(Error::new(E_FAIL, "请输入待翻译的文字，原文须小于 128 KB"));
        }
        if !language(source) || !language(target) || target == "auto" {
            return Err(Error::new(
                E_FAIL,
                "请输入有效的语言代码，例如源语言 auto，目标语言 zh 或 en",
            ));
        }
        let mut body =
            serde_json::json!({"q": text, "source": source, "target": target, "format": "text"});
        if !api_key.trim().is_empty() {
            body["api_key"] = api_key.trim().into();
        }
        let payload =
            serde_json::to_vec(&body).map_err(|error| Error::new(E_FAIL, error.to_string()))?;
        Ok(Self { endpoint, payload })
    }

    pub fn run(self) -> Result<String> {
        let Endpoint {
            host,
            port,
            path,
            secure,
        } = self.endpoint;
        let host: Vec<_> = host.encode_utf16().chain(Some(0)).collect();
        let path: Vec<_> = path.encode_utf16().chain(Some(0)).collect();
        unsafe {
            let session = Handle::new(WinHttpOpen(
                w!("ST"),
                WINHTTP_ACCESS_TYPE_NO_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            ))?;
            WinHttpSetTimeouts(session.0, 5000, 5000, 5000, 10000)?;
            let connection =
                Handle::new(WinHttpConnect(session.0, PCWSTR(host.as_ptr()), port, 0))?;
            let request = Handle::new(WinHttpOpenRequest(
                connection.0,
                w!("POST"),
                PCWSTR(path.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                ptr::null(),
                if secure {
                    WINHTTP_FLAG_SECURE
                } else {
                    WINHTTP_OPEN_REQUEST_FLAGS(0)
                },
            ))?;
            WinHttpSetOption(
                Some(request.0),
                WINHTTP_OPTION_DISABLE_FEATURE,
                Some(&WINHTTP_DISABLE_REDIRECTS.to_ne_bytes()),
            )?;
            let headers: Vec<_> =
                "Content-Type: application/json; charset=utf-8\r\nAccept: application/json\r\n"
                    .encode_utf16()
                    .collect();
            let size = self.payload.len() as u32;
            WinHttpSendRequest(
                request.0,
                Some(&headers),
                Some(self.payload.as_ptr().cast()),
                size,
                size,
                0,
            )?;
            WinHttpReceiveResponse(request.0, ptr::null_mut())?;
            let mut status = 0u32;
            let mut size = size_of::<u32>() as u32;
            let mut index = 0u32;
            WinHttpQueryHeaders(
                request.0,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                PCWSTR::null(),
                Some((&mut status as *mut u32).cast()),
                &mut size,
                &mut index,
            )?;
            if status != 200 {
                return Err(Error::new(E_FAIL, format!("翻译服务返回 HTTP {status}")));
            }
            let mut body = Vec::new();
            let mut buffer = [0u8; 8192];
            loop {
                let mut read = 0;
                WinHttpReadData(
                    request.0,
                    buffer.as_mut_ptr().cast(),
                    buffer.len() as u32,
                    &mut read,
                )?;
                if read == 0 {
                    break;
                }
                if body.len() + read as usize > 1024 * 1024 {
                    return Err(Error::new(E_FAIL, "翻译服务返回的数据过大"));
                }
                body.extend_from_slice(&buffer[..read as usize]);
            }
            let json: serde_json::Value = serde_json::from_slice(&body)
                .map_err(|_| Error::new(E_FAIL, "翻译服务未返回有效 JSON"))?;
            json["translatedText"]
                .as_str()
                .map(|text| text.replace("\r\n", "\n").replace('\n', "\r\n"))
                .ok_or_else(|| Error::new(E_FAIL, "翻译服务的响应缺少译文"))
        }
    }
}

struct Handle(*mut c_void);

impl Handle {
    fn new(value: *mut c_void) -> Result<Self> {
        if value.is_null() {
            Err(Error::from_thread())
        } else {
            Ok(Self(value))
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{Read, Write},
        net::TcpListener,
    };

    #[test]
    fn sends_explicit_translation_to_local_service() -> Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                .unwrap();
            let mut data = Vec::new();
            let mut buffer = [0u8; 4096];
            loop {
                let count = stream.read(&mut buffer).unwrap();
                assert_ne!(count, 0);
                data.extend_from_slice(&buffer[..count]);
                if let Some(i) = data.windows(4).position(|window| window == b"\r\n\r\n")
                    && let Ok(json) = serde_json::from_slice::<serde_json::Value>(&data[i + 4..])
                {
                    assert!(data.starts_with(b"POST /translate HTTP/1.1\r\n"));
                    assert_eq!(json["q"], "synthetic text");
                    assert_eq!(json["target"], "zh");
                    break;
                }
            }
            let body = "{\"translatedText\":\"测试译文\"}";
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            )
            .unwrap();
        });
        let request = Request::new(
            &format!("http://{address}"),
            "auto".into(),
            "zh".into(),
            String::new(),
            "synthetic text".into(),
        )?;
        assert_eq!(request.run()?, "测试译文");
        server.join().unwrap();
        assert!(Endpoint::parse("http://example.com").is_err());
        Ok(())
    }
}
