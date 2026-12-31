use crate::output::{self, Format};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
};
use windows::{
    Win32::{
        Foundation::{CloseHandle, E_FAIL, ERROR_ALREADY_EXISTS, GetLastError, HANDLE},
        System::Threading::{CreateMutexExW, SYNCHRONIZATION_SYNCHRONIZE},
        UI::Input::KeyboardAndMouse::*,
    },
    core::{Error, PCWSTR, Result},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Appearance {
    #[default]
    Light,
    Dark,
    System,
}

impl Appearance {
    const ALL: [Self; 3] = [Self::Light, Self::Dark, Self::System];

    pub fn light(self) -> bool {
        match self {
            Self::Light => true,
            Self::Dark => false,
            Self::System => crate::icon::light_apps(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum OcrEngine {
    #[default]
    PaddleOcr,
    Windows,
    #[serde(untagged)]
    Plugin(String),
}

impl OcrEngine {
    pub fn plugin(id: &str) -> Self {
        if id == crate::plugins::PADDLE {
            Self::PaddleOcr
        } else {
            Self::Plugin(id.into())
        }
    }

    pub fn id(&self) -> Option<&str> {
        match self {
            Self::Windows => None,
            Self::PaddleOcr => Some(crate::plugins::PADDLE),
            Self::Plugin(id) => Some(id),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct Settings {
    pub appearance: Appearance,
    pub ocr_engine: OcrEngine,
    pub translator: Option<String>,
    pub automatic: Vec<String>,
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub bindings: std::collections::BTreeMap<String, Bindings>,
    pub ocr_fallback: bool,
    pub capture_hotkey: String,
    pub pin_hotkey: String,
    pub history_hotkey: String,
    pub selection_hotkey: String,
    pub save_directory: String,
    pub format: Format,
    pub history_enabled: bool,
    pub history_limit: usize,
    pub history_days: u64,
    pub history_max_mb: u64,
    pub restore_pins: bool,
    pub run_as_admin: bool,
    pub clipboard_history: bool,
    pub plugin_updates: crate::plugin_updates::Preferences,
    pub extensions: crate::extensions::Preferences,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub toolbar_order: Vec<String>,
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub plugins: std::collections::BTreeMap<String, crate::extensions::Tool>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            appearance: Appearance::default(),
            ocr_engine: OcrEngine::default(),
            translator: None,
            automatic: vec![],
            bindings: Default::default(),
            ocr_fallback: true,
            capture_hotkey: crate::channel::ID.capture.to_owned(),
            pin_hotkey: crate::channel::ID.pin.to_owned(),
            history_hotkey: crate::channel::ID.history.to_owned(),
            selection_hotkey: "Ctrl+Alt+T".into(),
            save_directory: String::new(),
            format: Format::Png,
            history_enabled: true,
            history_limit: 50,
            history_days: 30,
            history_max_mb: 256,
            restore_pins: true,
            run_as_admin: false,
            clipboard_history: false,
            plugin_updates: Default::default(),
            extensions: Default::default(),
            toolbar_order: Vec::new(),
            plugins: Default::default(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hotkey {
    pub modifiers: HOT_KEY_MODIFIERS,
    pub key: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct Bindings {
    pub capture: String,
    pub global: String,
}
impl Settings {
    pub(crate) fn remove_extension(&mut self, old: &str) {
        if self.ocr_engine.id() == Some(old) {
            self.ocr_engine = OcrEngine::Windows;
        }
        if self.translator.as_deref() == Some(old) {
            // An explicit provider was removed. Don't silently send text elsewhere.
            self.translator = Some(String::new());
        }
        self.automatic.retain(|id| id != old);
        self.bindings.remove(old);
    }
    // Hand-imported packages used author.name@digest. Leave their files intact,
    // but never run a stale processing step or forward text to a new provider.
    fn retire_imports(&mut self) {
        let imported = |id: &str| id.contains('@');
        if self.ocr_engine.id().is_some_and(imported) {
            self.ocr_engine = OcrEngine::Windows;
        }
        if self.translator.as_deref().is_some_and(imported) {
            self.translator = Some(String::new());
        }
        self.automatic.retain(|id| !imported(id));
        self.toolbar_order.retain(|id| !imported(id));
        self.plugins.retain(|id, _| !imported(id));
        self.bindings.retain(|id, _| !imported(id));
    }
    pub fn binding(&self, id: &str) -> Bindings {
        self.bindings.get(id).cloned().unwrap_or_else(|| Bindings {
            capture: match id {
                "st.textpick" => "F6",
                "st.scroll" => "F8",
                "st.recording" => "F9",
                _ => "",
            }
            .into(),
            global: String::new(),
        })
    }
}

pub const HOTKEY_NAMES: [&str; 4] = ["截图", "贴图", "截图历史", "划词翻译"];
pub const HOTKEY_COUNT: usize = HOTKEY_NAMES.len();

impl Settings {
    fn validate(&self) -> Result<()> {
        self.hotkeys()?;
        if !(1..=500).contains(&self.history_limit)
            || !(1..=3650).contains(&self.history_days)
            || !(1..=16384).contains(&self.history_max_mb)
        {
            return Err(Error::new(E_FAIL, "截图历史保留数量、天数或容量无效"));
        }
        Ok(())
    }
    pub fn hotkeys(&self) -> Result<[Option<Hotkey>; HOTKEY_COUNT]> {
        let keys = [
            parse_hotkey(&self.capture_hotkey)?,
            parse_hotkey(&self.pin_hotkey)?,
            parse_hotkey(&self.history_hotkey)?,
            parse_hotkey(&self.selection_hotkey)?,
        ];
        for (i, key) in keys.iter().enumerate() {
            if key.is_some()
                && let Some(other) = keys[..i].iter().position(|k| k == key)
            {
                return Err(Error::new(
                    E_FAIL,
                    format!(
                        "{}和{}不能使用同一个快捷键",
                        HOTKEY_NAMES[other], HOTKEY_NAMES[i]
                    ),
                ));
            }
        }
        Ok(keys)
    }

    pub fn load() -> Result<Self> {
        Self::read_path(&settings_path()?)
    }

    fn read_path(path: &Path) -> Result<Self> {
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(win_error(e)),
        };
        let mut settings: Self = toml::from_str(&text).map_err(win_error)?;
        // Once saved, even an empty list overrides the old watermark toggle.
        if !text
            .lines()
            .any(|l| l.trim_start().starts_with("automatic"))
            && let Ok(Some(values)) = crate::plugins::configuration::load(crate::plugins::WATERMARK)
            && values.get("auto").is_some_and(|v| v == "true")
        {
            settings.automatic.push(crate::plugins::WATERMARK.into());
        }
        // Older builds stored the engine preference only in textpick.
        if !text
            .lines()
            .any(|l| l.trim_start().starts_with("ocr_engine"))
            && let Ok(Some(values)) = crate::plugins::configuration::load("st.textpick")
        {
            if values.get("ocr_engine").is_some_and(|v| v == "Windows OCR") {
                settings.ocr_engine = OcrEngine::Windows;
            }
            settings.ocr_fallback = values.get("ocr_fallback").is_none_or(|v| v != "false");
        }
        // Preserve an older custom binding that already uses the new default.
        if !text
            .lines()
            .any(|line| line.trim_start().starts_with("selection_hotkey"))
            && [
                parse_hotkey(&settings.capture_hotkey)?,
                parse_hotkey(&settings.pin_hotkey)?,
            ]
            .contains(&parse_hotkey(&settings.selection_hotkey)?)
        {
            settings.selection_hotkey.clear();
        }
        if !text
            .lines()
            .any(|line| line.trim_start().starts_with("history_hotkey"))
            && [
                parse_hotkey(&settings.capture_hotkey)?,
                parse_hotkey(&settings.pin_hotkey)?,
                parse_hotkey(&settings.selection_hotkey)?,
            ]
            .contains(&parse_hotkey(&settings.history_hotkey)?)
        {
            settings.history_hotkey.clear();
        }
        settings.retire_imports();
        settings.validate()?;
        Ok(settings)
    }

    pub fn write(&self) -> Result<()> {
        self.write_path(&settings_path()?)
    }

    fn write_path(&self, path: &Path) -> Result<()> {
        self.validate()?;
        if !self.save_directory.is_empty() {
            let directory = Path::new(&self.save_directory);
            if !directory.is_absolute() || !directory.is_dir() {
                return Err(Error::new(
                    E_FAIL,
                    "请输入存在的绝对目录，或留空使用系统默认位置",
                ));
            }
        }
        if let Some(directory) = path.parent() {
            fs::create_dir_all(directory).map_err(win_error)?;
        }
        let contents = toml::to_string_pretty(self).map_err(win_error)?;
        output::write_image(path, contents.as_bytes()).map_err(win_error)
    }
}

pub(crate) fn data_folder() -> &'static str {
    crate::channel::ID.folder
}

fn settings_path() -> Result<PathBuf> {
    Ok(crate::data::roaming()?.join("settings.toml"))
}

fn win_error(error: impl std::fmt::Display) -> Error {
    Error::new(E_FAIL, error.to_string())
}

pub(crate) fn parse_hotkey(text: &str) -> Result<Option<Hotkey>> {
    let text = text.trim().to_ascii_uppercase();
    if text.is_empty() {
        return Ok(None);
    }
    let invalid = || {
        Error::new(
            E_FAIL,
            format!("无法识别快捷键 {text}，可使用 F1 或 Ctrl+Shift+A 这样的格式"),
        )
    };
    let mut parts = text.split('+').map(str::trim);
    let key = parts.next_back().ok_or_else(invalid)?;
    let mut modifiers = MOD_NOREPEAT;
    for part in parts {
        let modifier = match part {
            "CTRL" => MOD_CONTROL,
            "SHIFT" => MOD_SHIFT,
            "ALT" => MOD_ALT,
            "WIN" => MOD_WIN,
            _ => return Err(invalid()),
        };
        if modifiers.contains(modifier) {
            return Err(invalid());
        }
        modifiers |= modifier;
    }
    let key = if let Some(number) = key
        .strip_prefix('F')
        .and_then(|number| number.parse::<u32>().ok())
        .filter(|number| (1..=24).contains(number))
    {
        VK_F1.0 as u32 + number - 1
    } else if key.len() == 1
        && key.as_bytes()[0].is_ascii_alphanumeric()
        && modifiers != MOD_NOREPEAT
    {
        u32::from(key.as_bytes()[0])
    } else {
        return Err(invalid());
    };
    Ok(Some(Hotkey { modifiers, key }))
}

pub struct SingleInstance(HANDLE);

impl SingleInstance {
    pub fn enter(restarting: bool) -> Result<Option<Self>> {
        Self::acquire(crate::channel::ID.mutex, restarting)
    }

    fn acquire(name: PCWSTR, restarting: bool) -> Result<Option<Self>> {
        use std::time::{Duration, Instant};
        // The old process keeps its lease until pins are saved and hotkeys released.
        let start = Instant::now();
        loop {
            let lease = Self::enter_named(name)?;
            if lease.is_some() || !restarting {
                return Ok(lease);
            }
            if start.elapsed() >= Duration::from_secs(10) {
                return Err(Error::new(E_FAIL, "等待 ST 退出超时，请稍后重试"));
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    fn enter_named(name: PCWSTR) -> Result<Option<Self>> {
        unsafe {
            // A normal launch only needs to detect an existing elevated instance.
            let mutex = CreateMutexExW(None, name, 0, SYNCHRONIZATION_SYNCHRONIZE.0)?;
            let already_running = GetLastError() == ERROR_ALREADY_EXISTS;
            let instance = Self(mutex);
            Ok((!already_running).then_some(instance))
        }
    }
}

impl Drop for SingleInstance {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

mod window;
pub use window::{Page, PluginActivity, Request, WM_SETTINGS_REQUEST, Window};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upgrade_retires_imports_without_reassigning_providers_or_hotkeys() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("settings.toml");
        let id = format!("demo.old@{}", "a".repeat(64));
        let mut old = Settings {
            ocr_engine: OcrEngine::plugin(&id),
            translator: Some(id.clone()),
            automatic: vec![id.clone(), "st.watermark".into()],
            toolbar_order: vec!["ocr".into(), id.clone(), "st.scroll".into()],
            ..Settings::default()
        };
        old.plugins.insert(id.clone(), Default::default());
        old.plugins.insert("st.scroll".into(), Default::default());
        old.bind(&id, false, "F6".into());
        old.bind("st.textpick", false, String::new());
        old.write_path(&path)?;
        let original = fs::read(&path)?;
        let current = Settings::read_path(&path)?;
        assert_eq!(fs::read(&path)?, original);
        assert_eq!(current.ocr_engine, OcrEngine::Windows);
        assert_eq!(current.translator.as_deref(), Some(""));
        assert_eq!(current.automatic, ["st.watermark"]);
        assert_eq!(current.toolbar_order, ["ocr", "st.scroll"]);
        assert!(!current.plugins.contains_key(&id) && !current.bindings.contains_key(&id));
        assert!(current.plugins.contains_key("st.scroll"));
        assert!(current.binding("st.textpick").capture.is_empty());
        current.write_path(&path)?;
        assert_eq!(Settings::read_path(&path)?, current);
        Ok(())
    }

    #[test]
    fn channel_defaults_match_the_registered_shortcuts() -> Result<()> {
        use crate::channel::{DEV, ID, STABLE};
        let (folder, keys, suffix) = if DEV {
            ("ST-Dev", MOD_CONTROL | MOD_SHIFT, "dev")
        } else if STABLE {
            ("ST", HOT_KEY_MODIFIERS(0), "")
        } else {
            ("ST-Beta", MOD_CONTROL, "beta")
        };
        let version = semver::Version::parse(env!("ST_VERSION")).unwrap();
        assert_eq!(version.pre.as_str(), suffix);
        assert_eq!(data_folder(), folder);
        assert!(settings_path()?.ends_with(Path::new(folder).join("settings.toml")));
        let [capture, pin, history, _] = Settings::default().hotkeys()?;
        assert_eq!(history, parse_hotkey(ID.history)?);
        assert_eq!(history.unwrap().key, u32::from(b'H'));
        assert_eq!(capture.unwrap().modifiers, keys | MOD_NOREPEAT);
        assert_eq!(pin.unwrap().modifiers, keys | MOD_NOREPEAT);
        assert_eq!(
            parse_hotkey(ID.clipboard)?.unwrap().modifiers,
            crate::channel::extension_modifiers()
        );
        Ok(())
    }

    #[test]
    fn reads_defaults_and_validates_hotkeys() -> Result<()> {
        let settings: Settings =
            toml::from_str("capture_hotkey = 'Ctrl+Shift+A'\nformat = 'jpeg'\n")
                .map_err(win_error)?;
        let [capture, pin, ..] = settings.hotkeys()?;
        assert_eq!(
            capture.unwrap().modifiers,
            MOD_NOREPEAT | MOD_CONTROL | MOD_SHIFT
        );
        assert_eq!(pin.unwrap().key, VK_F3.0 as u32);
        assert_eq!(settings.format, Format::Jpeg);
        assert!(!settings.run_as_admin);
        assert_eq!(settings.appearance, Appearance::Light);
        assert!(parse_hotkey("Ctrl+ctrl+F2").is_err());
        assert!(parse_hotkey("A").is_err());
        assert_eq!(parse_hotkey(" ")?, None);
        assert!(
            Settings {
                capture_hotkey: crate::channel::ID.pin.to_ascii_lowercase(),
                ..Default::default()
            }
            .hotkeys()
            .is_err()
        );
        Ok(())
    }

    #[test]
    fn shared_ocr_settings_override_legacy_textpick() -> Result<()> {
        if crate::admin::elevated() {
            return Ok(());
        }
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("settings.toml");
        crate::plugins::configuration::save(
            "st.textpick",
            [
                ("ocr_engine".into(), "Windows OCR".into()),
                ("ocr_fallback".into(), "false".into()),
            ]
            .into(),
        )?;
        let mut settings = Settings::read_path(&path)?;
        assert_eq!(settings.ocr_engine, OcrEngine::Windows);
        assert!(!settings.ocr_fallback);
        settings.ocr_engine = OcrEngine::PaddleOcr;
        settings.ocr_fallback = true;
        settings.write_path(&path)?;
        assert_eq!(Settings::read_path(&path)?, settings);
        Ok(())
    }

    #[test]
    fn existing_capture_binding_wins_over_new_selection_default() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("settings.toml");
        fs::write(&path, "capture_hotkey = 'Alt+Ctrl+T'")?;
        let settings = Settings::read_path(&path)?;
        assert_eq!(settings.capture_hotkey, "Alt+Ctrl+T");
        assert!(settings.hotkeys()?[3].is_none());
        settings.write_path(&path)?;
        assert_eq!(Settings::read_path(&path)?, settings);
        Ok(())
    }

    #[test]
    fn history_default_preserves_existing_bindings_and_explicit_clears() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("settings.toml");
        let default = crate::channel::ID.history;
        for name in ["capture_hotkey", "pin_hotkey", "selection_hotkey"] {
            fs::write(
                &path,
                format!("{name} = '{}'", default.to_ascii_lowercase()),
            )?;
            let settings = Settings::read_path(&path)?;
            assert!(settings.history_hotkey.is_empty());
            assert!(settings.hotkeys()?.contains(&parse_hotkey(default)?));
        }
        fs::write(&path, "history_hotkey = ''")?;
        assert!(Settings::read_path(&path)?.history_hotkey.is_empty());
        fs::write(
            &path,
            "history_hotkey = 'Alt+Ctrl+T'\nselection_hotkey = 'Ctrl+Alt+T'",
        )?;
        assert!(Settings::read_path(&path).is_err());
        Ok(())
    }

    #[test]
    fn legacy_bmp_defaults_to_png_and_preserves_other_settings() -> Result<()> {
        let settings: Settings =
            toml::from_str("format = 'bmp'\ncapture_hotkey = 'Alt+F8'\nhistory_limit = 75\n")
                .map_err(win_error)?;
        settings.validate()?;
        assert_eq!(settings.format, Format::Png);
        assert_eq!(settings.capture_hotkey, "Alt+F8");
        assert_eq!(settings.history_limit, 75);
        let saved = toml::to_string(&settings).map_err(win_error)?;
        assert!(saved.contains("format = \"png\""));
        Ok(())
    }

    #[test]
    fn readme_settings_preserve_windows_paths_and_dotted_plugin_ids() {
        let example = include_str!("../README.md")
            .split_once("```toml")
            .expect("README settings example")
            .1
            .split_once("```")
            .expect("closed TOML block")
            .0;
        let settings: Settings = toml::from_str(example).unwrap();
        assert_eq!(settings.save_directory, r"D:\图片\截图");
        let tool = settings.plugins["st.qrcode"];
        assert!(tool.enabled && !tool.pinned);
        let saved = toml::to_string_pretty(&settings).unwrap();
        assert_eq!(toml::from_str::<Settings>(&saved).unwrap(), settings);
    }

    #[test]
    fn saves_and_reloads_outputs_and_hotkeys() -> Result<()> {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "st-settings-test-{}-{nonce}.toml",
            std::process::id()
        ));
        let settings = Settings {
            capture_hotkey: "Alt+F8".to_owned(),
            pin_hotkey: String::new(),
            history_hotkey: "Alt+F9".into(),
            run_as_admin: true,
            appearance: Appearance::System,
            format: Format::Jpeg,
            ..Settings::default()
        };
        settings.write_path(&path)?;
        let loaded = Settings::read_path(&path);
        let _ = fs::remove_file(path);
        let loaded = loaded?;
        assert_eq!(loaded.hotkeys()?, settings.hotkeys()?);
        assert_eq!(loaded.format, Format::Jpeg);
        assert!(loaded.run_as_admin);
        assert_eq!(loaded.appearance, Appearance::System);
        Ok(())
    }

    #[test]
    fn second_instance_does_not_acquire_the_lease() -> Result<()> {
        let name: Vec<u16> = format!("Local\\ST.Desktop.Test.{}", std::process::id())
            .encode_utf16()
            .chain(Some(0))
            .collect();
        let key = PCWSTR(name.as_ptr());
        let lease = SingleInstance::enter_named(key)?.expect("first instance owns the lease");
        assert!(SingleInstance::acquire(key, false)?.is_none());
        let restart = std::thread::spawn(move || {
            SingleInstance::acquire(PCWSTR(name.as_ptr()), true)
                .unwrap()
                .is_some()
        });
        std::thread::sleep(std::time::Duration::from_millis(60));
        assert!(!restart.is_finished());
        drop(lease);
        assert!(restart.join().unwrap());
        Ok(())
    }
}
