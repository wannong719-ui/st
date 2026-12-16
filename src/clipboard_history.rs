use crate::{capture::Frame, clipboard, output, settings::Settings};
use std::{
    fs,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};
use windows::{
    Win32::{
        Foundation::{E_FAIL, HINSTANCE, HLOCAL, HWND, LPARAM, LRESULT, LocalFree, WPARAM},
        Graphics::Gdi::{COLOR_BTNFACE, DEFAULT_GUI_FONT, GetStockObject, HBRUSH},
        Security::Cryptography::{
            CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
        },
        System::DataExchange::GetClipboardSequenceNumber,
        UI::{
            Input::KeyboardAndMouse::{EnableWindow, SetFocus},
            WindowsAndMessaging::*,
        },
    },
    core::{Error, PCWSTR, Result, w},
};

const MAX_ITEM: usize = 8 * 1024 * 1024;
const MAX_TOTAL: usize = 128 * 1024 * 1024;
const CLASS: PCWSTR = w!("StClipboardHistory");
pub const WM_HISTORY_COMMAND: u32 = WM_APP + 16;
pub const COPY: usize = 1;
pub const PIN: usize = 2;
pub const OCR: usize = 3;
pub const DELETE: usize = 4;
pub const CLEAR: usize = 5;
pub const CLOSE: usize = 6;
pub const SEARCH: usize = 7;
const LIST: usize = 8;
pub const SELECT: usize = 9;

#[derive(Clone, PartialEq, Eq)]
pub enum Content {
    Text(String),
    Image(Vec<u8>),
    Files(Vec<String>),
}

impl Content {
    pub fn copy(&self, owner: HWND) -> Result<()> {
        match self {
            Self::Text(text) => clipboard::copy_text(owner, text),
            Self::Files(files) => clipboard::copy_files(owner, files),
            Self::Image(_) => {
                let frame = self.image()?;
                clipboard::copy_selection(owner, &frame, frame.bounds)
            }
        }
    }

    pub fn image(&self) -> Result<Frame> {
        match self {
            Self::Image(bytes) => output::decode_image(bytes, image::ImageFormat::Png),
            _ => Err(error("请选择一条图片记录")),
        }
    }

    fn label(&self) -> String {
        let text: String = match self {
            Self::Text(text) => format!("文字  {}", text.trim()),
            Self::Files(files) => format!("文件  {} 项  {}", files.len(), files.join("; ")),
            Self::Image(bytes) => format!("图片  {:.1} KB", bytes.len() as f64 / 1024.0),
        };
        text.replace(['\r', '\n', '\t'], " ")
            .chars()
            .take(150)
            .collect()
    }

    fn matches(&self, query: &str) -> bool {
        if self.label().to_lowercase().contains(query) {
            return true;
        }
        match self {
            Self::Text(text) => text.to_lowercase().contains(query),
            Self::Files(files) => files.iter().any(|file| file.to_lowercase().contains(query)),
            Self::Image(_) => false,
        }
    }

    fn data(&self) -> Vec<u8> {
        let (kind, bytes) = match self {
            Self::Text(text) => (1, text.as_bytes().to_vec()),
            Self::Image(bytes) => (2, bytes.clone()),
            Self::Files(files) => (3, files.join("\0").into_bytes()),
        };
        let mut out = Vec::with_capacity(bytes.len() + 1);
        out.push(kind);
        out.extend_from_slice(&bytes);
        out
    }

    fn from_data(data: &[u8]) -> Result<Self> {
        let (kind, bytes) = data.split_first().ok_or_else(|| error("剪贴板记录为空"))?;
        let utf8 = || String::from_utf8(bytes.to_vec()).map_err(error);
        match kind {
            1 => utf8().map(Self::Text),
            2 if bytes.starts_with(b"\x89PNG\r\n\x1a\n") => Ok(Self::Image(bytes.to_vec())),
            3 => utf8().map(|text| Self::Files(text.split('\0').map(str::to_owned).collect())),
            _ => Err(error("剪贴板记录格式无效")),
        }
    }
}

struct Entry {
    path: PathBuf,
    stamp: SystemTime,
    size: usize,
    content: Content,
}

pub struct History {
    directory: PathBuf,
    entries: Vec<Entry>,
    sequence: u32,
}

impl History {
    pub(crate) fn directory() -> Result<PathBuf> {
        let base =
            std::env::var_os("LOCALAPPDATA").ok_or_else(|| error("无法定位剪贴板历史目录"))?;
        Ok(PathBuf::from(base)
            .join(crate::settings::data_folder())
            .join("clipboard"))
    }

    pub fn open(settings: &Settings) -> Result<Self> {
        Self::at(Self::directory()?, settings)
    }

    fn at(directory: PathBuf, settings: &Settings) -> Result<Self> {
        fs::create_dir_all(&directory).map_err(error)?;
        let mut files = history_files(&directory)?;
        files.sort_by_key(|(_, stamp, _)| std::cmp::Reverse(*stamp));
        let mut entries = Vec::new();
        let mut total = 0;
        let budget = budget(settings);
        let cutoff = cutoff(settings);
        for (path, stamp, size) in files {
            if stamp < cutoff || entries.len() >= settings.history_limit || total + size > budget {
                fs::remove_file(path).map_err(error)?;
            } else if size <= MAX_ITEM + 16384 {
                let data = fs::read(&path).map_err(error)?;
                if let Ok(content) =
                    protect(&data, false).and_then(|data| Content::from_data(&data))
                {
                    entries.push(Entry {
                        path,
                        stamp,
                        size,
                        content,
                    });
                    total += size;
                }
            }
        }
        Ok(Self {
            directory,
            entries,
            sequence: unsafe { GetClipboardSequenceNumber() },
        })
    }

    pub fn capture(&mut self, owner: HWND, settings: &Settings) -> Result<bool> {
        let sequence = unsafe { GetClipboardSequenceNumber() };
        if sequence == self.sequence {
            return Ok(false);
        }
        self.sequence = sequence;
        if !clipboard::history_allowed(owner) {
            return Ok(false);
        }
        let content = if let Some(files) = clipboard::read_files(owner)?
            && !files.is_empty()
        {
            Some(Content::Files(files))
        } else if let Some(frame) = clipboard::read_image_limited(owner, MAX_ITEM)
            .ok()
            .flatten()
            && frame.pixels.len() <= 32 * 1024 * 1024
        {
            Some(Content::Image(output::png_bytes(&frame)?))
        } else {
            clipboard::read_text(owner)?
                .filter(|text| !text.is_empty())
                .map(Content::Text)
        };
        if unsafe { GetClipboardSequenceNumber() } != sequence {
            return Ok(false);
        }
        let Some(content) = content else {
            return Ok(false);
        };
        self.insert(content, settings)
    }

    fn insert(&mut self, content: Content, settings: &Settings) -> Result<bool> {
        if self.entries.iter().any(|entry| entry.content == content) {
            return Ok(false);
        }
        let plain = content.data();
        if plain.len() > MAX_ITEM {
            return Ok(false);
        }
        let encrypted = protect(&plain, true)?;
        if encrypted.len() > budget(settings) {
            return Ok(false);
        }
        let stamp = SystemTime::now();
        let name = format!(
            "{}-{}.clip",
            stamp
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos(),
            std::process::id()
        );
        let path = self.directory.join(name);
        output::write_image(&path, &encrypted).map_err(error)?;
        self.entries.insert(
            0,
            Entry {
                path,
                stamp,
                size: encrypted.len(),
                content,
            },
        );
        self.prune(settings)?;
        Ok(true)
    }

    pub fn prune(&mut self, settings: &Settings) -> Result<()> {
        let mut total = 0usize;
        let mut index = 0;
        let max = budget(settings);
        let cutoff = cutoff(settings);
        while index < self.entries.len() {
            let entry = &self.entries[index];
            if index >= settings.history_limit || entry.stamp < cutoff || total + entry.size > max {
                self.delete(index)?;
            } else {
                total += entry.size;
                index += 1;
            }
        }
        Ok(())
    }

    pub fn get(&self, index: usize) -> Option<&Content> {
        self.entries.get(index).map(|entry| &entry.content)
    }

    pub fn delete(&mut self, index: usize) -> Result<()> {
        if let Some(entry) = self.entries.get(index) {
            fs::remove_file(&entry.path).map_err(error)?;
            self.entries.remove(index);
        }
        Ok(())
    }

    pub fn clear(&mut self) -> Result<()> {
        for (path, _, _) in history_files(&self.directory)? {
            fs::remove_file(&path).map_err(error)?;
            self.entries.retain(|entry| entry.path != path);
        }
        Ok(())
    }
}

fn budget(settings: &Settings) -> usize {
    (settings.history_max_mb * 1024 * 1024).min(MAX_TOTAL as u64) as usize
}

fn cutoff(settings: &Settings) -> SystemTime {
    SystemTime::now()
        .checked_sub(std::time::Duration::from_secs(
            settings.history_days * 86400,
        ))
        .unwrap_or(UNIX_EPOCH)
}

fn history_files(path: &Path) -> Result<Vec<(PathBuf, SystemTime, usize)>> {
    let mut files = Vec::new();
    for item in fs::read_dir(path).map_err(error)? {
        let item = item.map_err(error)?;
        let path = item.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("clip")
            || !path
                .file_stem()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.bytes().all(|b| b.is_ascii_digit() || b == b'-'))
        {
            continue;
        }
        let metadata = item.metadata().map_err(error)?;
        if metadata.is_file() {
            files.push((
                path,
                metadata.modified().map_err(error)?,
                metadata.len() as usize,
            ));
        }
    }
    Ok(files)
}

fn error(reason: impl std::fmt::Display) -> Error {
    Error::new(E_FAIL, reason.to_string())
}

fn protect(bytes: &[u8], encrypt: bool) -> Result<Vec<u8>> {
    unsafe {
        let input = CRYPT_INTEGER_BLOB {
            cbData: bytes.len() as u32,
            pbData: bytes.as_ptr().cast_mut(),
        };
        let mut output = CRYPT_INTEGER_BLOB::default();
        if encrypt {
            CryptProtectData(
                &input,
                w!("ST Clipboard"),
                None,
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )?;
        } else {
            CryptUnprotectData(
                &input,
                None,
                None,
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )?;
        }
        let bytes = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        let _ = LocalFree(Some(HLOCAL(output.pbData.cast())));
        Ok(bytes)
    }
}

pub struct Window {
    hwnd: HWND,
    search: HWND,
    list: HWND,
    indices: Vec<usize>,
}

impl Window {
    pub fn register(instance: HINSTANCE) -> Result<()> {
        unsafe {
            let class = WNDCLASSW {
                hInstance: instance,
                hIcon: crate::icon::application(instance)?,
                lpfnWndProc: Some(window_proc),
                lpszClassName: CLASS,
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                hbrBackground: HBRUSH((COLOR_BTNFACE.0 + 1) as usize as *mut _),
                ..Default::default()
            };
            if RegisterClassW(&class) == 0 {
                return Err(Error::from_thread());
            }
            Ok(())
        }
    }

    pub fn show(instance: HINSTANCE, owner: HWND, history: &History) -> Result<Self> {
        unsafe {
            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_CONTROLPARENT,
                CLASS,
                w!("剪贴板历史"),
                WS_OVERLAPPEDWINDOW,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                620,
                460,
                Some(owner),
                None,
                Some(instance),
                None,
            )?;
            let mut window = Self {
                hwnd,
                search: HWND::default(),
                list: HWND::default(),
                indices: Vec::new(),
            };
            let create = |class, title, style, id, x, y, width, height| -> Result<HWND> {
                let child = CreateWindowExW(
                    WINDOW_EX_STYLE::default(),
                    class,
                    title,
                    WS_CHILD | WS_VISIBLE | WINDOW_STYLE(style),
                    x,
                    y,
                    width,
                    height,
                    Some(hwnd),
                    Some(HMENU(id as *mut _)),
                    Some(instance),
                    None,
                )?;
                SendMessageW(
                    child,
                    WM_SETFONT,
                    Some(WPARAM(GetStockObject(DEFAULT_GUI_FONT).0 as usize)),
                    Some(LPARAM(1)),
                );
                Ok(child)
            };
            create(w!("STATIC"), w!("搜索"), 0, 0, 12, 12, 48, 24)?;
            window.search = create(
                w!("EDIT"),
                w!(""),
                WS_BORDER.0 | WS_TABSTOP.0 | ES_AUTOHSCROLL as u32,
                SEARCH,
                60,
                8,
                540,
                28,
            )?;
            window.list = create(
                w!("LISTBOX"),
                w!(""),
                WS_BORDER.0 | WS_VSCROLL.0 | WS_TABSTOP.0 | LBS_NOTIFY as u32,
                LIST,
                10,
                44,
                590,
                300,
            )?;
            for (id, title) in [
                (COPY, w!("复制")),
                (PIN, w!("贴图")),
                (OCR, w!("文字识别")),
                (DELETE, w!("删除")),
                (CLEAR, w!("清空")),
                (CLOSE, w!("关闭")),
            ] {
                create(
                    w!("BUTTON"),
                    title,
                    WS_TABSTOP.0,
                    id,
                    10 + (id as i32 - 1) * 98,
                    356,
                    90,
                    30,
                )?;
            }
            window.refresh(history)?;
            layout(hwnd)?;
            let _ = ShowWindow(hwnd, SW_SHOW);
            window.focus();
            Ok(window)
        }
    }

    pub fn set_ocr(&self, enabled: bool) {
        unsafe {
            if let Ok(button) = GetDlgItem(Some(self.hwnd), OCR as i32) {
                let _ = ShowWindow(button, if enabled { SW_SHOW } else { SW_HIDE });
                let _ = layout(self.hwnd);
            }
        }
    }

    pub fn focus(&self) {
        unsafe {
            let _ = SetForegroundWindow(self.hwnd);
            let _ = SetFocus(Some(self.search));
        }
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    pub fn refresh(&mut self, history: &History) -> Result<()> {
        unsafe {
            let len = GetWindowTextLengthW(self.search).max(0) as usize;
            let mut buffer = vec![0; len + 1];
            let len = GetWindowTextW(self.search, &mut buffer).max(0) as usize;
            let query = String::from_utf16_lossy(&buffer[..len])
                .trim()
                .to_lowercase();
            self.indices.clear();
            SendMessageW(self.list, LB_RESETCONTENT, None, None);
            for (index, entry) in history.entries.iter().enumerate() {
                if !entry.content.matches(&query) {
                    continue;
                }
                let label: Vec<_> = entry
                    .content
                    .label()
                    .encode_utf16()
                    .chain(Some(0))
                    .collect();
                SendMessageW(
                    self.list,
                    LB_ADDSTRING,
                    None,
                    Some(LPARAM(label.as_ptr() as isize)),
                );
                self.indices.push(index);
            }
            if !self.indices.is_empty() {
                SendMessageW(self.list, LB_SETCURSEL, Some(WPARAM(0)), None);
            }
            self.update_actions(history);
            Ok(())
        }
    }

    pub fn update_actions(&self, history: &History) {
        let content = self.selected().and_then(|index| history.get(index));
        let image = matches!(content, Some(Content::Image(_)));
        for (id, enabled) in [
            (COPY, content.is_some()),
            (DELETE, content.is_some()),
            (PIN, image),
            (OCR, image),
            (CLEAR, !history.entries.is_empty()),
        ] {
            unsafe {
                if let Ok(button) = GetDlgItem(Some(self.hwnd), id as i32) {
                    let _ = EnableWindow(button, enabled);
                }
            }
        }
    }

    pub fn selected(&self) -> Option<usize> {
        let index = unsafe { SendMessageW(self.list, LB_GETCURSEL, None, None).0 };
        self.indices.get(index as usize).copied()
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

fn layout(hwnd: HWND) -> Result<()> {
    unsafe {
        let mut rect = windows::Win32::Foundation::RECT::default();
        GetClientRect(hwnd, &mut rect)?;
        let width = rect.right.max(320);
        let height = rect.bottom.max(140);
        if let Ok(search) = GetDlgItem(Some(hwnd), SEARCH as i32) {
            MoveWindow(search, 60, 8, width - 70, 28, true)?;
        }
        if let Ok(list) = GetDlgItem(Some(hwnd), LIST as i32) {
            MoveWindow(list, 10, 44, width - 20, height - 90, true)?;
        }
        let ocr = GetDlgItem(Some(hwnd), OCR as i32)
            .is_ok_and(|b| GetWindowLongW(b, GWL_STYLE) as u32 & WS_VISIBLE.0 != 0);
        let step = (width - 20) / if ocr { 6 } else { 5 };
        let mut column = 0;
        for id in COPY..=CLOSE {
            if !ocr && id == OCR {
                continue;
            }
            if let Ok(button) = GetDlgItem(Some(hwnd), id as i32) {
                MoveWindow(button, 10 + step * column, height - 36, step - 6, 28, true)?;
                column += 1;
            }
        }
        Ok(())
    }
}

unsafe extern "system" fn window_proc(hwnd: HWND, message: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        if message == WM_SIZE {
            let _ = layout(hwnd);
            return LRESULT(0);
        }
        let id = wp.0 & 0xffff;
        let notification = (wp.0 >> 16) as u32;
        let command = match message {
            WM_CLOSE => CLOSE,
            WM_COMMAND if id == SEARCH && notification == EN_CHANGE => SEARCH,
            WM_COMMAND if id == LIST && notification == LBN_SELCHANGE => SELECT,
            WM_COMMAND if id == LIST && notification == LBN_DBLCLK => COPY,
            WM_COMMAND if (COPY..=CLOSE).contains(&id) => id,
            _ => return DefWindowProcW(hwnd, message, wp, lp),
        };
        if let Ok(owner) = GetWindow(hwnd, GW_OWNER) {
            let _ = PostMessageW(
                Some(owner),
                WM_HISTORY_COMMAND,
                WPARAM(command),
                LPARAM(hwnd.0 as isize),
            );
        }
        LRESULT(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires a Windows desktop"]
    fn actions_follow_selected_content() -> Result<()> {
        use windows::Win32::{
            System::LibraryLoader::GetModuleHandleW, UI::Input::KeyboardAndMouse::IsWindowEnabled,
        };
        let mut history = History {
            directory: PathBuf::new(),
            sequence: 0,
            entries: [
                Content::Text("text".into()),
                Content::Image(vec![]),
                Content::Files(vec!["test".into()]),
            ]
            .into_iter()
            .map(|content| Entry {
                path: PathBuf::new(),
                stamp: UNIX_EPOCH,
                size: 0,
                content,
            })
            .collect(),
        };
        unsafe {
            let instance = HINSTANCE(GetModuleHandleW(None)?.0);
            Window::register(instance)?;
            let mut window = Window::show(instance, HWND::default(), &history)?;
            let hwnd = window.hwnd;
            let enabled =
                |id: usize| IsWindowEnabled(GetDlgItem(Some(hwnd), id as i32).unwrap()).as_bool();
            for i in 0..3 {
                SendMessageW(window.list, LB_SETCURSEL, Some(WPARAM(i)), None);
                window.update_actions(&history);
                assert_eq!(enabled(PIN), i == 1);
                assert_eq!(enabled(OCR), i == 1);
                assert!(enabled(COPY) && enabled(DELETE) && enabled(CLEAR));
            }
            history.entries.clear();
            window.refresh(&history)?;
            assert!(
                !enabled(COPY)
                    && !enabled(DELETE)
                    && !enabled(CLEAR)
                    && !enabled(PIN)
                    && !enabled(OCR)
            );
        }
        Ok(())
    }

    #[test]
    fn protects_local_records_and_roundtrips_contents() -> Result<()> {
        for content in [
            Content::Text("合成测试文字".to_owned()),
            Content::Files(vec!["C:\\synthetic.txt".to_owned()]),
        ] {
            let bytes = content.data();
            let encrypted = protect(&bytes, true)?;
            assert_ne!(encrypted, bytes);
            let recovered = protect(&encrypted, false)?;
            assert!(Content::from_data(&recovered)? == content);
        }
        Ok(())
    }
}
