mod panel;
pub use panel::Window;

use crate::{capture::Frame, output, settings::Settings};
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};
use windows::{
    Win32::{
        Foundation::{E_FAIL, RECT},
        System::SystemInformation::GetLocalTime,
    },
    core::{Error, Result},
};

#[derive(Clone, Serialize, Deserialize)]
pub struct Entry {
    // Only in-flight saves in this process can arrive out of order.
    #[serde(skip)]
    order: u64,
    id: String,
    seconds: u64,
    label: String,
    bounds: [i32; 4],
    bytes: u64,
}

impl Entry {
    pub fn bounds(&self) -> RECT {
        let [left, top, right, bottom] = self.bounds;
        RECT {
            left,
            top,
            right,
            bottom,
        }
    }
}

#[derive(Default, Clone, Serialize, Deserialize)]
#[serde(default)]
struct Index {
    entries: Vec<Entry>,
    last: Option<[i32; 4]>,
    #[serde(skip)]
    last_order: u64,
}

impl Index {
    fn remember(&mut self, order: u64, bounds: RECT) {
        if order > self.last_order {
            self.last_order = order;
            self.last = Some([bounds.left, bounds.top, bounds.right, bounds.bottom]);
        }
    }
}

#[derive(Clone)]
pub struct History {
    directory: PathBuf,
    index: Index,
}

// Queue only the bytes still needed by the writer. PNG saves immediately
// release raw pixels; disabled history retains only region metadata.
enum Image {
    Frame(Arc<Frame>),
    Png(Vec<u8>),
    None,
}

pub struct Record {
    order: u64,
    bounds: RECT,
    seconds: u64,
    label: String,
    retention: Retention,
    image: Image,
}

pub enum Write {
    Record(Box<Record>),
    Delete(String),
    Clear(Option<(u64, RECT)>),
}

impl Record {
    pub fn capture(frame: Arc<Frame>, source: &'static str, settings: &Settings) -> Box<Self> {
        // Allocate order when the user acts, before a potentially slow export.
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let time = unsafe { GetLocalTime() };
        let label = format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}  {} × {}  {}",
            time.wYear,
            time.wMonth,
            time.wDay,
            time.wHour,
            time.wMinute,
            time.wSecond,
            frame.width,
            frame.height,
            source
        );
        Box::new(Self {
            order: NEXT.fetch_add(1, Ordering::Relaxed),
            bounds: frame.bounds,
            seconds: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs(),
            label,
            retention: Retention::from(settings),
            image: if settings.history_enabled {
                Image::Frame(frame)
            } else {
                Image::None
            },
        })
    }

    pub fn region(&self) -> (u64, RECT) {
        (self.order, self.bounds)
    }

    pub fn disable(&mut self) {
        self.image = Image::None;
    }

    pub fn saved(&mut self, exported: &Arc<Frame>, png: Option<Vec<u8>>, settings: &Settings) {
        self.retention = Retention::from(settings);
        if !settings.history_enabled {
            self.disable();
        } else if let Image::Frame(source) = &self.image
            && Arc::ptr_eq(source, exported)
            && let Some(bytes) = png
        {
            self.image = Image::Png(bytes);
        }
    }
}

impl Write {
    pub fn queue_delete(
        queue: &mut VecDeque<Self>,
        id: Option<String>,
        pending: Option<(u64, RECT)>,
    ) {
        if let Some(id) = id {
            queue.push_back(Self::Delete(id));
        } else {
            // The active writer owns its snapshot. Discard all other pre-clear
            // work now, keeping only the shortcut's most recent region.
            queue.clear();
            queue.push_back(Self::Clear(pending));
        }
    }

    pub fn bytes(&self) -> usize {
        match self {
            Self::Record(record) => match &record.image {
                Image::Frame(frame) => frame.pixels.len(),
                Image::Png(bytes) => bytes.len(),
                Image::None => 0,
            },
            Self::Delete(_) | Self::Clear(_) => 0,
        }
    }

    pub fn apply(self, mut history: History) -> Result<History> {
        match self {
            Self::Record(record) => history.record(*record)?,
            Self::Clear(pending) => {
                if let Some((order, bounds)) = pending {
                    history.index.remember(order, bounds);
                }
                history.delete(None)?;
            }
            Self::Delete(id) => {
                if let Some(i) = history.index_of(&id) {
                    history.delete(Some(i))?;
                }
            }
        }
        Ok(history)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Copy,
    Save,
    Pin,
    Delete,
    Clear,
    Manage,
    Close,
}

impl History {
    pub(crate) fn directory() -> Result<PathBuf> {
        Ok(crate::data::local()?.join("history"))
    }

    pub fn open() -> Result<Self> {
        Self::at(Self::directory()?)
    }

    fn at(directory: PathBuf) -> Result<Self> {
        let mut index: Index = match fs::read_to_string(directory.join("index.toml")) {
            Ok(text) => toml::from_str(&text).map_err(error)?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Index::default(),
            Err(reason) => return Err(error(reason)),
        };
        index
            .entries
            .retain(|entry| valid_id(&entry.id) && file_path(&directory, &entry.id).is_file());
        Ok(Self { directory, index })
    }

    pub fn usage(&self) -> (usize, u64) {
        (
            self.index.entries.len(),
            self.index.entries.iter().map(|entry| entry.bytes).sum(),
        )
    }

    pub fn last_region(&self, pending: Option<(u64, RECT)>) -> Option<RECT> {
        if let Some((order, bounds)) = pending
            && order > self.index.last_order
        {
            return Some(bounds);
        }
        self.index.last.map(|[left, top, right, bottom]| RECT {
            left,
            top,
            right,
            bottom,
        })
    }

    fn record(&mut self, record: Record) -> Result<()> {
        let Record {
            bounds,
            order,
            seconds,
            label,
            retention,
            image,
        } = record;
        let mut next = self.index.clone();
        next.remember(order, bounds);
        let bounds = [bounds.left, bounds.top, bounds.right, bounds.bottom];
        let mut added = None;
        let png = match image {
            Image::Frame(frame) => Some(output::png_bytes(&frame)?),
            Image::Png(bytes) => Some(bytes),
            Image::None => None,
        };
        if let Some(data) = png {
            let timestamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default();
            let id = format!("{}-{}", timestamp.as_nanos(), std::process::id());
            fs::create_dir_all(&self.directory).map_err(error)?;
            let path = file_path(&self.directory, &id);
            output::write_image(&path, &data).map_err(error)?;
            next.entries.insert(
                next.entries.partition_point(|entry| entry.order > order),
                Entry {
                    id,
                    order,
                    seconds,
                    label,
                    bounds,
                    bytes: data.len() as u64,
                },
            );
            added = Some(path);
        }
        trim(&mut next, retention);
        if let Err(reason) = self.commit(next) {
            if let Some(path) = added {
                let _ = fs::remove_file(path);
            }
            return Err(reason);
        }
        if let Some(path) = added
            && !self
                .index
                .entries
                .iter()
                .any(|entry| file_path(&self.directory, &entry.id) == path)
        {
            let _ = fs::remove_file(path);
        }
        Ok(())
    }

    pub fn prune(&mut self, settings: &Settings) -> Result<()> {
        let mut next = self.index.clone();
        trim(&mut next, Retention::from(settings));
        if next.entries.len() != self.index.entries.len() {
            self.commit(next)?;
        }
        Ok(())
    }

    pub fn load(&self, index: usize) -> Result<Frame> {
        let entry = self
            .index
            .entries
            .get(index)
            .ok_or_else(|| Error::new(E_FAIL, "这条截图记录已不存在"))?;
        let data = fs::read(file_path(&self.directory, &entry.id)).map_err(error)?;
        let mut frame = output::decode_image(&data, image::ImageFormat::Png)?;
        frame.bounds = entry.bounds();
        Ok(frame)
    }

    pub fn delete(&mut self, index: Option<usize>) -> Result<()> {
        let mut next = self.index.clone();
        match index {
            Some(index) if index < next.entries.len() => {
                next.entries.remove(index);
            }
            Some(_) => return Ok(()),
            None => next.entries.clear(),
        }
        self.commit(next)
    }

    fn commit(&mut self, index: Index) -> Result<()> {
        fs::create_dir_all(&self.directory).map_err(error)?;
        let text = toml::to_string(&index).map_err(error)?;
        output::write_image(&self.directory.join("index.toml"), text.as_bytes()).map_err(error)?;
        // The index is committed before old image files are removed.
        for old in &self.index.entries {
            if !index.entries.iter().any(|entry| entry.id == old.id) {
                let _ = fs::remove_file(file_path(&self.directory, &old.id));
            }
        }
        self.index = index;
        Ok(())
    }

    pub fn index_of(&self, id: &str) -> Option<usize> {
        self.index.entries.iter().position(|entry| entry.id == id)
    }
}

struct Retention {
    days: u64,
    limit: usize,
    max_mb: u64,
}

impl From<&Settings> for Retention {
    fn from(settings: &Settings) -> Self {
        Self {
            days: settings.history_days,
            limit: settings.history_limit,
            max_mb: settings.history_max_mb,
        }
    }
}

fn trim(index: &mut Index, options: Retention) {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let cutoff = now.saturating_sub(options.days.saturating_mul(86_400));
    index.entries.retain(|entry| entry.seconds >= cutoff);
    index.entries.truncate(options.limit);
    let mut total = 0u64;
    index.entries.retain(|entry| {
        total = total.saturating_add(entry.bytes);
        total <= options.max_mb.saturating_mul(1024 * 1024)
    });
}

fn file_path(directory: &Path, id: &str) -> PathBuf {
    directory.join(format!("{id}.png"))
}
fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() < 64 && id.bytes().all(|byte| byte == b'-' || byte.is_ascii_digit())
}
fn error(reason: impl std::fmt::Display) -> Error {
    Error::new(E_FAIL, reason.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clear_releases_queued_pixels_and_keeps_only_region_metadata() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let settings = Settings::default();
        let frame = Arc::new(output::from_image(image::DynamicImage::new_rgba8(3, 2))?);
        let active = Write::Record(Record::capture(frame.clone(), "贴图", &settings));
        let mut newer = (*frame).clone();
        newer.bounds.top = -10;
        newer.bounds.bottom = -8;
        let newer = Arc::new(newer);
        let queued = Record::capture(newer.clone(), "保存", &settings);
        let pending = Some(queued.region());
        let mut queue = VecDeque::from([Write::Record(queued)]);
        Write::queue_delete(&mut queue, Some("unrelated".into()), pending);
        assert_eq!(queue.len(), 2);
        assert_eq!(Arc::strong_count(&newer), 2);
        Write::queue_delete(&mut queue, None, pending);
        assert_eq!(queue.len(), 1);
        assert_eq!(Arc::strong_count(&newer), 1);
        let history = active.apply(History::at(dir.path().to_owned())?)?;
        queue.pop_front().unwrap().apply(history)?;
        let history = History::at(dir.path().to_owned())?;
        assert_eq!(history.usage(), (0, 0));
        assert_eq!(history.last_region(None), Some(newer.bounds));
        assert_eq!(dir.path().read_dir()?.count(), 1);
        Ok(())
    }

    #[test]
    fn late_save_under_quota_does_not_evict_the_newer_capture() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let settings = Settings {
            history_limit: 1,
            ..Settings::default()
        };
        let frame = Arc::new(output::from_image(image::DynamicImage::new_rgba8(3, 2))?);
        let first = Write::Record(Record::capture(frame.clone(), "保存", &settings));
        let second = Write::Record(Record::capture(frame, "复制", &settings));
        let history = second.apply(History::at(dir.path().to_owned())?)?;
        let history = first.apply(history)?;
        assert_eq!(history.usage().0, 1);
        assert!(history.index.entries[0].label.ends_with("复制"));
        assert_eq!(dir.path().read_dir()?.count(), 2);
        Ok(())
    }

    #[test]
    fn late_save_preserves_newer_region_and_history_order() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let settings = Settings::default();
        let mut frame = output::from_image(image::DynamicImage::new_rgba8(3, 2))?;
        let first = Record::capture(Arc::new(frame.clone()), "保存", &settings);
        frame.bounds.left += 10;
        frame.bounds.right += 10;
        let second = Write::Record(Record::capture(Arc::new(frame.clone()), "复制", &settings));
        let history = second.apply(History::at(dir.path().to_owned())?)?;
        assert_eq!(
            history.last_region(Some(first.region())),
            Some(frame.bounds)
        );
        Write::Record(first).apply(history)?;
        let history = History::at(dir.path().to_owned())?;
        assert_eq!(history.last_region(None), Some(frame.bounds));
        assert_eq!(history.usage().0, 2);
        assert_eq!(history.load(0)?.bounds, frame.bounds);
        assert!(history.index.entries[1].label.ends_with("保存"));
        Ok(())
    }

    #[test]
    fn history_retention_and_reopen_with_last_region() -> Result<()> {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("st-history-test-{}-{nonce}", std::process::id()));
        let mut history = History::at(dir.clone())?;
        let options = Settings {
            history_limit: 1,
            ..Settings::default()
        };
        let frame = Frame {
            bounds: RECT {
                left: -2,
                top: 1,
                right: 1,
                bottom: 3,
            },
            width: 3,
            height: 2,
            pixels: [40, 80, 120, 255].repeat(6),
        };
        let png = output::png_bytes(&frame)?;
        let exported = Arc::new(frame.clone());
        let mut record = Record::capture(exported.clone(), "保存", &options);
        record.saved(&exported, Some(png.clone()), &options);
        let write = Write::Record(record);
        assert_eq!(write.bytes(), png.len());
        history = write.apply(history)?;
        assert_eq!(
            fs::read(file_path(&dir, &history.index.entries[0].id))?,
            png
        );
        let first = history.index.entries[0].id.clone();
        let write = Write::Record(Record::capture(Arc::new(frame.clone()), "贴图", &options));
        let history = write.apply(history)?;
        // A queued delete references the evicted ID, never the new row at index 0.
        let history = Write::Delete(first).apply(history)?;
        assert_eq!(history.usage().0, 1);
        let mut reopened = History::at(dir.clone())?;
        assert_eq!(reopened.index.entries.len(), 1);
        assert_eq!(reopened.last_region(None), Some(frame.bounds));
        assert_eq!(reopened.load(0)?.pixels, frame.pixels);
        let id = reopened.index.entries[0].id.clone();
        assert_eq!(reopened.index_of(&id), Some(0));
        reopened.delete(None)?;
        assert_eq!(reopened.index_of(&id), None);
        assert!(reopened.index.entries.is_empty());
        let mut changed = frame;
        changed.bounds.left = -77;
        let disabled = Settings {
            history_enabled: false,
            ..options
        };
        let exported = Arc::new(changed.clone());
        let mut record = Record::capture(exported.clone(), "保存", &disabled);
        record.saved(&exported, Some(png), &Settings::default());
        let write = Write::Record(record);
        assert_eq!(write.bytes(), 0);
        write.apply(reopened)?;
        let reopened = History::at(dir.clone())?;
        assert_eq!(reopened.usage(), (0, 0));
        assert_eq!(reopened.last_region(None), Some(changed.bounds));
        let _ = fs::remove_file(dir.join("index.toml"));
        let _ = fs::remove_dir(dir);
        Ok(())
    }
}
