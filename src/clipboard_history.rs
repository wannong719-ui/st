use crate::protection::protect;
use crate::{capture::Frame, clipboard, output, settings::Settings};
use std::{
    fs,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};
use windows::{
    Win32::{
        Foundation::{E_FAIL, HWND},
        System::DataExchange::GetClipboardSequenceNumber,
        UI::WindowsAndMessaging::WM_APP,
    },
    core::{Error, Result},
};

const MAX_ITEM: usize = 8 * 1024 * 1024;
const MAX_TOTAL: usize = 128 * 1024 * 1024;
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
        Ok(crate::data::local()?.join("clipboard"))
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

mod window;
pub use window::Window;

#[cfg(test)]
mod tests {
    use super::*;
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
