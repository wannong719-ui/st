//! Serialized updates. Network transfers run separately from interactive plugin jobs.
use super::{App, Pending, PluginActivity, PluginJob, log_error, plugins, settings};
use plugins::{Category, DownloadPrompt, Outcome};
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    io::{Read, Seek, Write},
    time::{SystemTime, UNIX_EPOCH},
};
use windows::{
    Win32::UI::WindowsAndMessaging::{KillTimer, SetTimer},
    core::Result,
};

pub(super) const TIMER: usize = 2;
const DAY: u64 = 86400;

// A preview can remain open indefinitely after a transfer completes.
// Keep only small downloads in memory. Anonymous files close on cancellation.
enum Download {
    Small(Vec<u8>),
    Staged(std::fs::File, usize),
}

impl Download {
    fn stage(bytes: Vec<u8>) -> Result<Self> {
        Self::stage_with(bytes, |data| {
            plugins::as_normal_user(|| Self::write_temp(data))
        })
    }

    fn stage_with(
        bytes: Vec<u8>,
        write: impl FnOnce(&[u8]) -> Result<std::fs::File>,
    ) -> Result<Self> {
        if bytes.len() <= 2 * 1024 * 1024 {
            return Ok(Self::Small(bytes));
        }
        Ok(Self::Staged(write(&bytes)?, bytes.len()))
    }

    fn write_temp(bytes: &[u8]) -> Result<std::fs::File> {
        let mut file = tempfile::tempfile()?;
        file.write_all(bytes)?;
        file.rewind()?;
        Ok(file)
    }

    fn bytes(self) -> Result<Vec<u8>> {
        match self {
            Self::Small(bytes) => Ok(bytes),
            Self::Staged(mut file, size) => {
                let mut bytes = vec![0; size];
                file.read_exact(&mut bytes)?;
                Ok(bytes)
            }
        }
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct Preferences {
    extensions: bool,
    engines: bool,
    checked_at: u64,
}

impl Preferences {
    pub fn enabled(&self, category: Category) -> bool {
        match category {
            Category::Extension => self.extensions,
            Category::Ocr => self.engines,
        }
    }

    pub fn toggle(&mut self, category: Category) {
        let flag = match category {
            Category::Extension => &mut self.extensions,
            Category::Ocr => &mut self.engines,
        };
        *flag = !*flag;
        if *flag {
            self.checked_at = 0;
        }
    }

    fn delay(&self, time: u64) -> Option<u64> {
        (self.extensions || self.engines).then(|| {
            if self.checked_at == 0 || self.checked_at > time {
                0
            } else {
                DAY.saturating_sub(time - self.checked_at)
            }
        })
    }
}

#[derive(Default)]
pub(super) struct Updates {
    pub fresh: bool,
    pub installing: bool,
    checking_auto: bool,
    automatic: bool,
    queue: VecDeque<DownloadPrompt>,
    total: usize,
    failures: Vec<String>,
    skipped: usize,
    transfer: Option<Pending<Download>>,
    downloaded: Option<Download>,
}

impl Updates {
    pub fn busy(&self) -> bool {
        !self.queue.is_empty()
    }

    pub fn start(&mut self, list: Vec<DownloadPrompt>, automatic: bool) {
        self.automatic = automatic;
        self.total = list.len();
        self.queue = list.into();
        self.failures.clear();
        self.skipped = 0;
    }

    pub fn activity(&self) -> Option<PluginActivity> {
        let label = if self.transfer.is_some() {
            "更新中…"
        } else {
            "等待中…"
        };
        self.queue
            .front()
            .map(|p| PluginActivity::Row(p.id.clone(), label))
    }

    pub fn progress(&self) -> Option<(Category, usize, usize)> {
        let item = self.queue.front()?;
        Some((
            item.profile.category,
            self.total - self.queue.len() + 1,
            self.total,
        ))
    }

    pub fn status(&self) -> Option<String> {
        let (_, i, total) = self.progress()?;
        let task = if self.installing {
            "正在校验并安装"
        } else if self.transfer.is_none() {
            "等待空闲后更新"
        } else {
            "正在下载"
        };
        let p = self.queue.front()?;
        Some(format!("{i}/{total}　{task} {} v{}", p.name, p.version))
    }

    fn finish(&mut self, failed: bool) -> Option<String> {
        let item = self.queue.pop_front()?;
        if failed {
            self.failures.push(item.name);
        }
        self.downloaded = None;
        if self.busy() {
            return None;
        }
        let success = self.total - self.failures.len() - self.skipped;
        let mut status = format!("已更新 {success} 项");
        if !self.failures.is_empty() {
            status.push_str(&format!(
                "，{} 项失败（{}），已保留旧版",
                self.failures.len(),
                self.failures.join("、")
            ));
        }
        if self.skipped != 0 {
            status.push_str(&format!("，已跳过 {} 项", self.skipped));
        }
        Some(status)
    }
}

impl App {
    pub(super) fn can_update_plugins(&self) -> bool {
        !plugins::development()
            && self.plugins.access_error().is_none()
            && self.pending_plugin.is_none()
            && self.pending_catalog.is_none()
            && self.plugin_updates.fresh
            && !self.plugin_updates.busy()
    }

    fn arm_plugin_timer(&self, seconds: u64) {
        unsafe {
            SetTimer(Some(self.hwnd), TIMER, (seconds.max(2) * 1000) as u32, None);
        }
    }

    pub(super) fn schedule_plugin_updates(&mut self) {
        unsafe {
            let _ = KillTimer(Some(self.hwnd), TIMER);
        }
        if !plugins::development()
            && let Some(delay) = self.options.borrow().plugin_updates.delay(now())
        {
            self.arm_plugin_timer(delay);
        }
    }

    fn auto_check_busy(&self) -> bool {
        self.plugin_updates.busy()
            || self.plugins.access_error().is_some()
            || self.pending_plugin.is_some()
            || self
                .settings_window
                .as_ref()
                .is_some_and(settings::Window::editing_plugin)
    }

    pub(super) fn check_plugin_updates(&mut self) {
        if plugins::development() || self.options.borrow().plugin_updates.delay(now()).is_none() {
            return;
        }
        if self.auto_check_busy() {
            self.arm_plugin_timer(300);
            return;
        }
        self.plugin_updates.checking_auto = true;
        self.refresh_catalog();
    }

    pub(super) fn finish_auto_check(&mut self, success: bool) {
        if !std::mem::take(&mut self.plugin_updates.checking_auto) {
            return;
        }
        let mut options = self.options.borrow_mut();
        if options.plugin_updates.delay(now()).is_none() {
            return;
        }
        if !success || self.auto_check_busy() {
            self.arm_plugin_timer(if success { 300 } else { 3600 });
            return;
        }
        let list = [Category::Extension, Category::Ocr]
            .into_iter()
            .filter(|&c| options.plugin_updates.enabled(c))
            .flat_map(|c| self.plugins.updates(c, true))
            .collect();
        options.plugin_updates.checked_at = now();
        if let Err(error) = options.write() {
            log_error("保存自动检查时间失败", &error);
        }
        self.arm_plugin_timer(DAY);
        self.plugin_updates.start(list, true);
    }

    fn finish_item(&mut self, result: Result<()>) {
        if let Err(error) = &result
            && let Some(item) = self.plugin_updates.queue.front()
        {
            log_error(&format!("更新 {} 失败", item.id), error);
        }
        if let Some(summary) = self.plugin_updates.finish(result.is_err()) {
            self.plugin_status = summary;
        }
        self.sync_settings();
    }

    pub(super) fn finish_plugin_install(&mut self, result: Result<Outcome>) {
        self.plugin_updates.installing = false;
        let result = result.map(|outcome| {
            let Outcome::Updated(manager, _) = outcome else {
                unreachable!()
            };
            let activation = manager.install_settings(&self.plugins, &self.options.borrow());
            if let Some(next) = activation
                && let Err(error) = self.apply_settings(next)
            {
                log_error("保存插件设置失败", &error);
            }
            self.update_plugins(manager);
        });
        self.finish_item(result);
    }

    pub(super) fn advance_plugin_updates(&mut self) {
        if self.plugin_updates.installing || !self.plugin_updates.busy() {
            return;
        }
        if let Some(transfer) = &self.plugin_updates.transfer {
            let Some(result) = transfer.take_result() else {
                return;
            };
            self.plugin_updates.transfer = None;
            match result {
                Ok(bytes) => {
                    self.plugin_updates.downloaded = Some(bytes);
                    self.sync_settings();
                }
                Err(error) => self.finish_item(Err(error)),
            }
        }
        while let Some(item) = self.plugin_updates.queue.front() {
            let category = item.profile.category;
            // An opt-out, a rollback, or a refreshed catalog can invalidate a queued item.
            if (self.plugin_updates.automatic
                && !self.options.borrow().plugin_updates.enabled(category))
                || self.plugins.download_prompt(&item.id).as_ref() != Some(item)
            {
                self.plugin_updates.skipped += 1;
                self.finish_item(Ok(()));
                continue;
            }
            if self.pending_plugin.is_some()
                || self.pending_ocr.is_some()
                || self.capture_busy()
                || self
                    .settings_window
                    .as_ref()
                    .is_some_and(settings::Window::editing_plugin)
            {
                return;
            }
            let manager = self.plugins.clone();
            let item = item.clone();
            if let Some(bytes) = self.plugin_updates.downloaded.take() {
                let activity = PluginActivity::Row(item.id.clone(), "安装中…");
                match self.plugin_worker(move || manager.apply_update(&item, bytes.bytes()?)) {
                    Ok(task) => {
                        self.pending_plugin = Some(PluginJob {
                            pick: None,
                            task,
                            activity,
                            editor_owner: None,
                            comparison: None,
                        });
                        self.plugin_updates.installing = true;
                        self.sync_settings();
                        return;
                    }
                    Err(err) => self.finish_item(Err(err.into())),
                }
            } else {
                match self
                    .plugin_worker(move || manager.fetch_update(&item).and_then(Download::stage))
                {
                    Ok(task) => {
                        self.plugin_updates.transfer = Some(task);
                        self.sync_settings();
                        return;
                    }
                    Err(err) => self.finish_item(Err(err.into())),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn large_downloads_wait_on_disk_and_roundtrip() -> Result<()> {
        let bytes = vec![73; 2 * 1024 * 1024 + 1];
        // A headless runner may lack a desktop token. Exercise the same
        // file operations with synthetic bytes under the test process identity.
        let download = Download::stage_with(bytes.clone(), Download::write_temp)?;
        assert!(matches!(download, Download::Staged(..)));
        assert_eq!(download.bytes()?, bytes);
        Ok(())
    }

    #[test]
    fn staging_keeps_small_downloads_in_memory_and_propagates_errors() -> Result<()> {
        let limit = 2 * 1024 * 1024;
        let small = Download::stage(vec![0; limit])?;
        assert!(matches!(small, Download::Small(..)));
        let denied = Download::stage_with(vec![0; limit + 1], |_| {
            Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied).into())
        });
        assert!(denied.is_err());
        Ok(())
    }

    #[test]
    fn daily_schedule_survives_restarts_and_opt_out() {
        let mut prefs = Preferences::default();
        let start = 1_000_000;
        assert_eq!(prefs.delay(start), None);
        prefs.toggle(Category::Extension);
        assert_eq!(prefs.delay(start), Some(0));
        prefs.checked_at = start;
        let mut next: Preferences = toml::from_str(&toml::to_string(&prefs).unwrap()).unwrap();
        assert_eq!(next.delay(start + 5), Some(DAY - 5));
        assert_eq!(next.delay(start + DAY), Some(0));
        assert_eq!(next.delay(start - 1), Some(0));
        next.toggle(Category::Ocr);
        assert_eq!(next.delay(start + 5), Some(0));
        next.toggle(Category::Extension);
        assert!(!next.enabled(Category::Extension) && next.enabled(Category::Ocr));
        next.toggle(Category::Ocr);
        assert_eq!(next.delay(start + 5), None);
    }

    #[test]
    fn one_failure_does_not_stop_the_queue() {
        let item = |id: &str| DownloadPrompt {
            id: id.to_owned(),
            name: id.to_owned(),
            description: String::new(),
            profile: plugins::Profile::fixture(id),
            current: Some(semver::Version::new(1, 0, 0)),
            version: semver::Version::new(1, 1, 0),
            size: 1024,
            sha256: "a".repeat(64),
        };
        let mut batch = Updates::default();
        batch.start(vec![item("st.first"), item("st.second")], false);
        assert_eq!(batch.progress(), Some((Category::Extension, 1, 2)));
        batch.downloaded = Some(Download::Small(vec![1, 2]));
        assert!(batch.finish(true).is_none());
        assert!(batch.downloaded.is_none());
        assert_eq!(batch.progress(), Some((Category::Extension, 2, 2)));
        assert!(batch.status().unwrap().contains("st.second"));
        let summary = batch.finish(false).unwrap();
        assert!(summary.contains("已更新 1 项") && summary.contains("st.first"));
        assert!(!batch.busy());
    }
}
