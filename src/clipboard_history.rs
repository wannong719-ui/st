use crate::protection::protect;
use crate::{capture::Frame, clipboard, output, settings::Settings};
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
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
const PROTECTION_OVERHEAD: usize = 16384;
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
pub const LOADED: usize = 10;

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
            Self::Text(text) => format!("文字  {:.150}", text.trim()),
            Self::Files(files) => format!("文件  {} 项  {}", files.len(), files.join("; ")),
            Self::Image(bytes) => format!("图片  {:.1} KB", bytes.len() as f64 / 1024.0),
        };
        text.chars()
            .take(150)
            .map(|c| match c {
                '\r' | '\n' | '\t' => ' ',
                _ => c,
            })
            .collect()
    }

    fn matches(&self, query: &str) -> bool {
        match self {
            Self::Text(text) => text.to_lowercase().contains(query),
            Self::Files(files) => files.iter().any(|file| file.to_lowercase().contains(query)),
            Self::Image(_) => false,
        }
    }

    fn data(&self) -> Vec<u8> {
        let joined;
        let (kind, bytes) = match self {
            Self::Text(text) => (1, text.as_bytes()),
            Self::Image(bytes) => (2, bytes.as_slice()),
            Self::Files(files) => {
                joined = files.join("\0");
                (3, joined.as_bytes())
            }
        };
        let mut out = Vec::with_capacity(bytes.len() + 1);
        out.push(kind);
        out.extend_from_slice(bytes);
        out
    }

    fn from_data(mut data: Vec<u8>) -> Result<Self> {
        if data.is_empty() || data.len() > MAX_ITEM {
            return Err(error("剪贴板记录大小无效"));
        }
        let kind = data.remove(0);
        match kind {
            1 => String::from_utf8(data).map(Self::Text).map_err(error),
            2 if data.starts_with(b"\x89PNG\r\n\x1a\n") => Ok(Self::Image(data)),
            3 => std::str::from_utf8(&data)
                .map(|text| Self::Files(text.split('\0').map(str::to_owned).collect()))
                .map_err(error),
            _ => Err(error("剪贴板记录格式无效")),
        }
    }
}

struct Summary {
    label: String,
    digest: String,
    image: bool,
    // Cache small searchable records only. PNGs and large text stay on disk.
    searchable: Option<Content>,
}

impl Summary {
    fn new(content: Content, digest: String, len: usize) -> Self {
        let image = matches!(content, Content::Image(_));
        Self {
            label: content.label(),
            digest,
            image,
            searchable: (!image && len <= 4096).then_some(content),
        }
    }
}

struct Entry {
    path: PathBuf,
    stamp: SystemTime,
    size: usize,
    summary: OnceLock<Option<Summary>>,
}

impl Entry {
    fn read(&self) -> Result<Vec<u8>> {
        let mut encrypted = Vec::with_capacity(self.size + 1);
        fs::File::open(&self.path)?
            .take(self.size as u64 + 1)
            .read_to_end(&mut encrypted)?;
        if encrypted.len() != self.size {
            return Err(error("剪贴板记录已变更"));
        }
        protect(&encrypted, false)
    }

    fn load_summary(&self) -> Option<&Summary> {
        self.summary
            .get_or_init(|| {
                let data = self.read().ok()?;
                let digest = crate::signature::digest(&data).ok()?;
                let len = data.len();
                Some(Summary::new(Content::from_data(data).ok()?, digest, len))
            })
            .as_ref()
    }

    fn matching_label(&self, query: &str) -> Option<&str> {
        let summary = self.summary.get()?.as_ref()?;
        if query.is_empty() || summary.label.to_lowercase().contains(query) {
            return Some(&summary.label);
        }
        if summary.image {
            return None;
        }
        let found = match &summary.searchable {
            Some(content) => content.matches(query),
            None => Content::from_data(self.read().ok()?).ok()?.matches(query),
        };
        found.then_some(&summary.label)
    }
}

pub struct History {
    directory: PathBuf,
    entries: Vec<Arc<Entry>>,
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
        let cutoff = cutoff(settings);
        for (path, stamp, size) in files {
            if stamp < cutoff {
                fs::remove_file(path).map_err(error)?;
            } else if size <= MAX_ITEM + PROTECTION_OVERHEAD {
                entries.push(Arc::new(Entry {
                    path,
                    stamp,
                    size,
                    summary: OnceLock::new(),
                }));
            }
        }
        let mut history = Self {
            directory,
            entries,
            sequence: unsafe { GetClipboardSequenceNumber() },
        };
        history.prune(settings)?;
        Ok(history)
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
        let plain = content.data();
        if plain.len() > MAX_ITEM {
            return Ok(false);
        }
        let digest = crate::signature::digest(&plain)?;
        // Only decrypt unindexed records whose DPAPI envelope could contain this payload.
        if self.entries.iter().any(|entry| {
            (plain.len()..=plain.len() + PROTECTION_OVERHEAD).contains(&entry.size)
                && entry
                    .load_summary()
                    .is_some_and(|summary| summary.digest == digest)
        }) {
            return Ok(false);
        }
        let summary = Summary::new(content, digest, plain.len());
        let encrypted = protect(&plain, true)?;
        drop(plain);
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
            Arc::new(Entry {
                path,
                stamp,
                size: encrypted.len(),
                summary: OnceLock::from(Some(summary)),
            }),
        );
        self.prune(settings)?;
        Ok(true)
    }

    pub fn prune(&mut self, settings: &Settings) -> Result<()> {
        let mut total = 0usize;
        let mut index = 0;
        let max = budget(settings);
        let cutoff = cutoff(settings);
        if self.entries.len() > settings.history_limit
            || self.entries.iter().map(|e| e.size).sum::<usize>() > max
        {
            // Unreadable records must never displace valid ones when enforcing a quota.
            self.entries.retain(|entry| entry.load_summary().is_some());
        }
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

    pub fn get(&self, index: usize) -> Result<Content> {
        let entry = self
            .entries
            .get(index)
            .ok_or_else(|| error("剪贴板记录不存在"))?;
        let data = entry.read()?;
        if let Some(Some(summary)) = entry.summary.get()
            && summary.digest != crate::signature::digest(&data)?
        {
            return Err(error("剪贴板记录已变更"));
        }
        Content::from_data(data)
    }

    pub fn delete(&mut self, index: usize) -> Result<()> {
        if let Some(entry) = self.entries.get(index) {
            if let Err(err) = fs::remove_file(&entry.path)
                && err.kind() != std::io::ErrorKind::NotFound
            {
                return Err(error(err));
            }
            self.entries.remove(index);
        }
        Ok(())
    }

    pub fn clear(&mut self) -> Result<()> {
        for (path, _, _) in history_files(&self.directory)? {
            fs::remove_file(&path).map_err(error)?;
            self.entries.retain(|entry| entry.path != path);
        }
        self.entries.clear();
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
    fn lazy_records_support_search_dedup_and_recovery() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let settings = Settings::default();
        let mut history = History::at(dir.path().to_owned(), &settings)?;
        let frame = output::from_image(image::DynamicImage::new_rgba8(4, 3))?;
        let image = Content::Image(output::png_bytes(&frame)?);
        let text = Content::Text(format!("{}Needle", "x".repeat(5000)));
        assert!(history.insert(image.clone(), &settings)?);
        assert!(history.insert(text.clone(), &settings)?);
        drop(history);
        let mut history = History::at(dir.path().to_owned(), &settings)?;
        assert_eq!(history.entries.len(), 2);
        assert!(history.entries.iter().all(|e| e.summary.get().is_none()));
        assert!(!history.insert(image, &settings)?);
        assert!(!history.insert(text, &settings)?);
        let mut images = 0;
        let mut matches = 0;
        for (i, entry) in history.entries.iter().enumerate() {
            let summary = entry.load_summary().unwrap();
            assert!(summary.searchable.is_none());
            if summary.image {
                images += 1;
                assert!(entry.matching_label("图片").is_some());
                assert_eq!(history.get(i)?.image()?.pixels, frame.pixels);
            } else if entry.matching_label("needle").is_some() {
                matches += 1;
            }
        }
        assert_eq!((images, matches), (1, 1));
        fs::remove_file(&history.entries[0].path)?;
        assert!(history.get(0).is_err());
        history.delete(0)?;
        history.clear()?;
        assert!(history.entries.is_empty());
        assert!(history_files(dir.path())?.is_empty());
        Ok(())
    }

    #[test]
    fn broken_records_do_not_evict_valid_ones() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let settings = Settings {
            history_limit: 1,
            ..Settings::default()
        };
        let mut history = History::at(dir.path().to_owned(), &settings)?;
        let valid = Content::Text("synthetic".into());
        assert!(history.insert(valid.clone(), &settings)?);
        fs::write(dir.path().join("9.clip"), b"damaged")?;
        let mut history = History::at(dir.path().to_owned(), &settings)?;
        assert_eq!(history.entries.len(), 1);
        assert!(history.get(0)? == valid);
        assert!(history.insert(Content::Text("updated".into()), &settings)?);
        assert_eq!(history.entries.len(), 1);
        history.clear()?;
        assert!(history_files(dir.path())?.is_empty());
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
            assert!(Content::from_data(recovered)? == content);
        }
        Ok(())
    }
}
