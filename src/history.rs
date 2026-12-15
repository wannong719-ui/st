use crate::{capture::Frame, output, settings::Settings};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};
use windows::{
    Win32::{
        Foundation::{E_FAIL, HWND, LPARAM, POINT, RECT, WPARAM},
        System::SystemInformation::GetLocalTime,
        UI::WindowsAndMessaging::*,
    },
    core::{Error, PCWSTR, Result, w},
};

#[derive(Clone, Serialize, Deserialize)]
pub struct Entry {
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
}

pub struct History {
    directory: PathBuf,
    index: Index,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Copy,
    Save,
    Pin,
    Delete,
    Clear,
}

impl History {
    pub fn open() -> Result<Self> {
        let base = std::env::var_os("LOCALAPPDATA")
            .ok_or_else(|| Error::new(E_FAIL, "无法定位历史数据目录"))?;
        Self::at(PathBuf::from(base).join("ST").join("history"))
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

    pub fn last_region(&self) -> Option<RECT> {
        self.index.last.map(|[left, top, right, bottom]| RECT {
            left,
            top,
            right,
            bottom,
        })
    }

    pub fn record(&mut self, frame: &Frame, source: &str, settings: &Settings) -> Result<()> {
        let mut next = self.index.clone();
        let bounds = [
            frame.bounds.left,
            frame.bounds.top,
            frame.bounds.right,
            frame.bounds.bottom,
        ];
        next.last = Some(bounds);
        let mut added = None;
        if settings.history_enabled {
            let timestamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default();
            let id = format!("{}-{}", timestamp.as_nanos(), std::process::id());
            let data = output::png_bytes(frame)?;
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
            fs::create_dir_all(&self.directory).map_err(error)?;
            let path = file_path(&self.directory, &id);
            output::write_image(&path, &data).map_err(error)?;
            next.entries.insert(
                0,
                Entry {
                    id,
                    seconds: timestamp.as_secs(),
                    label,
                    bounds,
                    bytes: data.len() as u64,
                },
            );
            added = Some(path);
        }
        trim(&mut next, settings);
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
        trim(&mut next, settings);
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

    pub fn menu(&self, owner: HWND) -> Result<Option<(Action, usize)>> {
        unsafe {
            let menu = CreatePopupMenu()?;
            let result = (|| {
                if self.index.entries.is_empty() {
                    AppendMenuW(menu, MF_GRAYED | MF_STRING, 0, w!("暂无截图记录"))?;
                }
                for (index, entry) in self.index.entries.iter().enumerate() {
                    let label: Vec<u16> = entry.label.encode_utf16().chain(Some(0)).collect();
                    let sub = CreatePopupMenu()?;
                    if let Err(reason) =
                        AppendMenuW(menu, MF_POPUP, sub.0 as usize, PCWSTR(label.as_ptr()))
                    {
                        let _ = DestroyMenu(sub);
                        return Err(reason);
                    }
                    for (operation, label) in [
                        w!("复制"),
                        w!("保存图片…"),
                        w!("预览并贴图"),
                        w!("删除记录"),
                    ]
                    .into_iter()
                    .enumerate()
                    {
                        AppendMenuW(sub, MF_STRING, 100 + index * 4 + operation, label)?;
                    }
                }
                if !self.index.entries.is_empty() {
                    AppendMenuW(menu, MF_SEPARATOR, 0, None)?;
                    AppendMenuW(menu, MF_STRING, 1, w!("清空截图历史"))?;
                }
                let mut point = POINT::default();
                GetCursorPos(&mut point)?;
                let _ = SetForegroundWindow(owner);
                let selection = TrackPopupMenu(
                    menu,
                    TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
                    point.x,
                    point.y,
                    None,
                    owner,
                    None,
                )
                .0 as usize;
                let _ = PostMessageW(Some(owner), WM_NULL, WPARAM(0), LPARAM(0));
                if selection == 1 {
                    return Ok(Some((Action::Clear, 0)));
                }
                if selection < 100 {
                    return Ok(None);
                }
                let value = selection - 100;
                let action = [Action::Copy, Action::Save, Action::Pin, Action::Delete][value % 4];
                Ok(Some((action, value / 4)))
            })();
            let _ = DestroyMenu(menu);
            result
        }
    }
}

fn trim(index: &mut Index, options: &Settings) {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let cutoff = now.saturating_sub(options.history_days.saturating_mul(86_400));
    index.entries.retain(|entry| entry.seconds >= cutoff);
    index.entries.truncate(options.history_limit);
    let mut total = 0u64;
    index.entries.retain(|entry| {
        total = total.saturating_add(entry.bytes);
        total <= options.history_max_mb.saturating_mul(1024 * 1024)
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
        history.record(&frame, "复制", &options)?;
        history.record(&frame, "贴图", &options)?;
        let mut reopened = History::at(dir.clone())?;
        assert_eq!(reopened.index.entries.len(), 1);
        assert_eq!(reopened.last_region(), Some(frame.bounds));
        assert_eq!(reopened.load(0)?.pixels, frame.pixels);
        reopened.delete(None)?;
        assert!(reopened.index.entries.is_empty());
        let _ = fs::remove_file(dir.join("index.toml"));
        let _ = fs::remove_dir(dir);
        Ok(())
    }
}
