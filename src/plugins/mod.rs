mod capability;
pub(crate) use capability::Capability;
pub(crate) mod configuration;
#[cfg(st_channel = "dev")]
mod development;
mod distribution;
use distribution::download;
#[cfg(test)]
use distribution::fetch_catalog;
pub(crate) use distribution::{catalog_error, refresh_catalog};
pub(crate) mod imports;
pub(crate) mod interactive;
mod layers;
mod package;
mod programs;
mod reusable;
pub(crate) use layers::{WATERMARK, image_tools};
mod protocol;
use protocol::{Request, Translation};
mod recognition;
mod runtime;
pub(crate) mod setup;
mod user;
pub(crate) mod worker;
pub(crate) use recognition::{LayoutReply, PADDLE, PADDLE_MEDIUM, PADDLE_TINY, Recognition};
use user::User;
pub(crate) use user::can_replace_in;

pub(crate) fn as_normal_user<T>(work: impl FnOnce() -> Result<T>) -> Result<T> {
    User::current()?.files(work)
}
#[cfg(test)]
mod tests;

use crate::{capture::Frame, extensions::Tool, network, output, settings::Settings};
use semver::Version;
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};
use windows::{
    Win32::Foundation::E_FAIL,
    core::{Error, Result},
};

fn error(e: impl std::fmt::Display) -> Error {
    Error::new(E_FAIL, e.to_string())
}

#[cfg(st_channel = "dev")]
fn require_normal_user() -> Result<()> {
    if crate::admin::elevated() {
        return Err(error("请以普通权限启动 ST 后管理或运行插件"));
    }
    Ok(())
}
fn valid_id(id: &str) -> bool {
    id.strip_prefix("st.").is_some_and(|key| {
        (1..=32).contains(&key.len())
            && key.as_bytes()[0].is_ascii_lowercase()
            && key
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
    })
}

#[cfg(st_channel = "dev")]
static DEV_CONFIG: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

pub fn configure(args: &[String]) -> Result<()> {
    let mut args = args.iter();
    if !args.any(|s| s == "--dev-plugins") {
        return Ok(());
    }
    #[cfg(not(st_channel = "dev"))]
    {
        Err(error("本地插件开发模式仅适用于 Debug 构建"))
    }
    #[cfg(st_channel = "dev")]
    {
        require_normal_user()?;
        let path = args
            .next()
            .filter(|s| !s.starts_with("--") && !s.is_empty())
            .ok_or_else(|| error("请在 --dev-plugins 后指定本地插件配置文件"))?;
        if args.any(|s| s == "--dev-plugins") {
            return Err(error("只能指定一个本地插件配置文件"));
        }
        DEV_CONFIG
            .set(PathBuf::from(path))
            .map_err(|_| error("开发模式已配置"))
    }
}

pub fn development() -> bool {
    #[cfg(st_channel = "dev")]
    return DEV_CONFIG.get().is_some();
    #[cfg(not(st_channel = "dev"))]
    false
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Category {
    Extension,
    Ocr,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Icon {
    Extension,
    Ocr,
    Translate,
    Textpick,
    Qrcode,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Profile {
    pub capability: Capability,
    pub image_output: bool,
    pub category: Category,
    pub icon: Icon,
    pub default_enabled: bool,
}

impl Profile {
    #[cfg(test)]
    pub fn fixture(id: &str) -> Self {
        let icon = match id {
            PADDLE_TINY | PADDLE | PADDLE_MEDIUM => Icon::Ocr,
            "st.translate" => Icon::Translate,
            "st.textpick" => Icon::Textpick,
            "st.qrcode" => Icon::Qrcode,
            _ => Icon::Extension,
        };
        Self {
            capability: Capability::fixture(id),
            image_output: id == "st.watermark",
            category: if icon == Icon::Ocr {
                Category::Ocr
            } else {
                Category::Extension
            },
            icon,
            default_enabled: true,
        }
    }

    fn tool(self, settings: &Settings, id: &str) -> Tool {
        settings.plugins.get(id).copied().unwrap_or(Tool {
            enabled: self.default_enabled,
            ..Tool::default()
        })
    }
}

#[derive(Clone, Deserialize, serde::Serialize, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub capability: Capability,
    pub id: String,
    pub name: String,
    pub description: String,
    pub version: Version,
    min_st_version: Version,
    api_version: u32,
    platform: String,
    author: String,
    mode: String,
    input: String,
    output: String,
    entrypoints: Vec<String>,
    network: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    permissions: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    settings: Option<serde_json::Value>,
    executable_sha256: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    category: Option<Category>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[serde(rename = "builtin_icon")]
    icon: Option<Icon>,
    #[serde(skip_serializing_if = "Option::is_none")]
    default_enabled: Option<bool>,
}

impl Manifest {
    fn profile(&self) -> Profile {
        Profile {
            capability: self.capability,
            image_output: self.output == "image",
            category: self.category.unwrap_or(Category::Extension),
            icon: self.icon.unwrap_or(Icon::Extension),
            default_enabled: self.default_enabled.unwrap_or(true),
        }
    }
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Release {
    manifest: Manifest,
    sha256: String,
    size: usize,
}
impl Release {
    fn path(&self) -> String {
        let name = &self.manifest.id[3..];
        let v = &self.manifest.version;
        format!("/wannong719-ui/st-plugins/releases/download/{name}-v{v}/{name}-{v}.stplugin")
    }
}

fn catalog(bytes: &[u8]) -> Result<BTreeMap<String, Release>> {
    let (sig, data) = bytes
        .split_at_checked(package::SIGNATURE_BYTES)
        .ok_or_else(|| error("插件目录不完整"))?;
    package::verify(data, sig)?;
    parse_index(data)
}

// Validate borrowed strings without cloning IDs or building separate trees
// for the catalog, option lists and grouped settings.
fn unique(mut values: Vec<&str>) -> bool {
    values.sort_unstable();
    values.windows(2).all(|pair| pair[0] != pair[1])
}

fn parse_index(data: &[u8]) -> Result<BTreeMap<String, Release>> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Index {
        schema_version: u32,
        plugins: Vec<Release>,
    }
    let index: Index = serde_json::from_slice(data).map_err(error)?;
    if index.schema_version != 3 {
        return Err(error("需要 v3 插件目录"));
    }
    let mut items = BTreeMap::new();
    // Detect duplicate IDs even when one release needs a newer host.
    if !unique(
        index
            .plugins
            .iter()
            .map(|r| r.manifest.id.as_str())
            .collect(),
    ) {
        return Err(error("插件目录条目无效或 ID 重复"));
    }
    for r in index.plugins {
        let id = &r.manifest.id;
        package::validate_manifest(&r.manifest)?;
        if !package::valid_digest(&r.sha256) || !(1..=package::limit(id)).contains(&r.size) {
            return Err(error("插件目录条目无效或 ID 重复"));
        }
        if package::compatible(&r.manifest) {
            items.insert(id.clone(), r);
        }
    }
    Ok(items)
}

#[derive(Clone, Default)]
pub struct Manager {
    layers: std::sync::Arc<layers::Cache>,
    programs: std::sync::Arc<programs::Cache>,
    #[cfg(st_channel = "dev")]
    local: Option<development::Catalog>,
    installed: BTreeMap<String, Manifest>,
    old_imports: BTreeMap<String, (String, Version, String)>,
    icons: BTreeMap<String, std::sync::Arc<Vec<u8>>>,
    incompatible: BTreeMap<String, package::Legacy>,
    catalog: BTreeMap<String, Release>,
    // A backup newer than the active version records a deliberate rollback.
    backups: BTreeMap<String, Version>,
    access_error: Option<&'static str>,
}

// Only the catalog crosses back from a background refresh. An installation
// or rollback may have changed the active plugins in the meantime.
pub struct Catalog(BTreeMap<String, Release>);

// Bind the confirmation to the exact signed release, even if the catalog
// refresh completes while the user is reading the prompt.
#[derive(Clone, Debug, PartialEq)]
pub struct DownloadPrompt {
    pub profile: Profile,
    pub id: String,
    pub name: String,
    pub description: String,
    pub version: Version,
    pub current: Option<Version>,
    pub size: usize,
    pub(crate) sha256: String,
}

impl DownloadPrompt {
    pub fn activates_engine(&self) -> bool {
        self.profile.category == Category::Ocr
            && self.profile.default_enabled
            && self.current.is_none()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    ReloadLocal,
    Download(String),
    Remove(String),
    Rollback(String),
}
pub enum Outcome {
    Import(Box<imports::Candidate>),
    Updated(Manager, String),
    Text(String, String),
    Image(String, Frame, Option<u32>),
    Selection(Option<String>),
    Layout(usize, Result<LayoutReply>),
    TranslationSetup,
    Translation {
        text: String,
        detected_source: Option<String>,
    },
    Editor(configuration::Editor),
    Checked(configuration::Action, Vec<String>),
}

#[derive(Clone)]
pub struct Shortcut {
    pub capability: Capability,
    pub bitmap: Option<std::sync::Arc<Vec<u8>>>,
    pub key: String,
    pub icon: Icon,
    pub id: String,
    pub name: String,
    pub pinned: bool,
}
#[derive(Clone, Debug)]
pub struct Row {
    pub local: Option<imports::Inputs>,
    pub profile: Profile,
    pub id: String,
    pub name: String,
    pub description: String,
    pub version: Version,
    pub installed: bool,
    pub configurable: bool,
    pub update: bool,
    pub rollback: bool,
    pub tool: Tool,
}

impl Manager {
    pub fn set_catalog(&mut self, catalog: Catalog) -> String {
        self.catalog = catalog.0;
        let updates = self
            .catalog
            .values()
            .filter(|r| self.can_update(&r.manifest))
            .count();
        format!(
            "目录已刷新，共 {} 个兼容插件，{updates} 个可更新",
            self.catalog.len()
        )
    }

    pub fn update_installed(&mut self, mut updated: Self) {
        // Keep a newer catalog if it arrived while a plugin task was running.
        if self.access_error.is_none() {
            updated.catalog = std::mem::take(&mut self.catalog);
        }
        updated.layers = Default::default();
        self.programs.clear();
        updated.programs = Default::default();
        *self = updated;
    }

    pub fn invalidate_programs(&self, old: &Settings, new: &Settings) {
        if old.ocr_engine != new.ocr_engine
            || self
                .installed
                .keys()
                .any(|id| self.enabled(id, old) != self.enabled(id, new))
        {
            self.programs.clear();
        }
    }

    // Only a fresh installation applies the package default. Preserve user choices on upgrades.
    pub fn install_settings(&self, previous: &Self, current: &Settings) -> Option<Settings> {
        use crate::settings::OcrEngine;
        let mut next = current.clone();
        if let Some(m) = self
            .installed
            .values()
            .find(|m| !previous.installed.contains_key(&m.id))
        {
            if let Some(old) = previous.incompatible.get(&m.id) {
                let enabled = old.default_enabled.unwrap_or(true);
                if current.plugins.contains_key(&m.id) || enabled == m.profile().default_enabled {
                    return None;
                }
                next.plugins.entry(m.id.clone()).or_default().enabled = enabled;
                return Some(next);
            }
            let profile = m.profile();
            if profile.capability == Capability::Translate && next.translator.is_none() {
                next.translator = previous.translator(current);
            }
            let preferred = next.binding(&m.id).capture;
            if !preferred.is_empty()
                && previous.bindings(current, false).is_ok_and(|v| {
                    v.iter().any(|(_, key)| {
                        crate::settings::parse_hotkey(&preferred).ok().flatten() == Some(*key)
                    })
                })
            {
                next.bind(&m.id, false, String::new());
            }
            if let Some((id, _)) = imports::key(&m.id) {
                // A new digest needs fresh consent. Keep the toolbar position.
                if let Some(old) = previous
                    .imported(id)
                    .map(|m| &m.id)
                    .or_else(|| previous.old_imports.get(id).map(|t| &t.0))
                {
                    next.replace_extension(old, Some(&m.id));
                    let mut tool = next.plugins.remove(old).unwrap_or_default();
                    tool.enabled = false;
                    next.plugins.insert(m.id.clone(), tool);
                    for slot in &mut next.toolbar_order {
                        if slot == old {
                            slot.clone_from(&m.id);
                        }
                    }
                    return Some(next);
                }
            }
            next.plugins.entry(m.id.clone()).or_default().enabled = profile.default_enabled;
            if profile.category == Category::Extension {
                let existing = previous
                    .installed
                    .values()
                    .filter(|p| p.profile().category == Category::Extension)
                    .map(|p| p.id.as_str());
                crate::extensions::append_plugin(&mut next.toolbar_order, existing, &m.id);
            }
            if profile.category == Category::Ocr && profile.default_enabled {
                next.ocr_engine = OcrEngine::plugin(&m.id);
            }
        } else if let Some(id) = previous
            .installed
            .keys()
            .find(|id| !self.installed.contains_key(*id))
        {
            next.replace_extension(id, None);
            if &next == current {
                return None;
            }
        } else if let Some(id) = current.ocr_engine.id()
            && previous.is_engine(id)
            && !self.is_engine(id)
        {
            next.ocr_engine = OcrEngine::Windows;
        } else {
            // Older installations may not yet have an explicit preference.
            let old = previous.installed.values().find(|old| {
                !current.plugins.contains_key(&old.id)
                    && self.installed.get(&old.id).is_some_and(|new| {
                        new.profile().default_enabled != old.profile().default_enabled
                    })
            })?;
            next.plugins
                .insert(old.id.clone(), old.profile().tool(current, &old.id));
        }
        Some(next)
    }

    fn profile(&self, id: &str) -> Option<Profile> {
        #[cfg(st_channel = "dev")]
        if let Some(local) = &self.local {
            return local.plugins.get(id).map(development::Plugin::profile);
        }
        self.installed.get(id).map(Manifest::profile)
    }

    pub fn outputs_image(&self, id: &str) -> bool {
        #[cfg(st_channel = "dev")]
        if let Some(local) = &self.local {
            return local.plugins.get(id).and_then(|p| p.output.as_deref()) == Some("image");
        }
        self.installed.get(id).is_some_and(|m| m.output == "image")
    }

    pub fn is_engine(&self, id: &str) -> bool {
        self.profile(id)
            .is_some_and(|p| p.category == Category::Ocr)
    }

    pub fn enabled(&self, id: &str, settings: &Settings) -> bool {
        self.profile(id)
            .is_some_and(|p| p.tool(settings, id).enabled)
    }

    pub(crate) fn directory() -> Result<PathBuf> {
        Ok(crate::data::local()?.join("plugins"))
    }

    pub fn load() -> Result<Self> {
        #[cfg(st_channel = "dev")]
        if let Some(path) = DEV_CONFIG.get() {
            return Self::local(path);
        }
        // Keep built-ins usable, but distinguish a failed load from a new store.
        let user = match User::current() {
            Ok(user) => user,
            Err(err) => {
                crate::log_error("获取插件普通用户权限失败", &err);
                return Ok(Self {
                    access_error: Some(
                        "无法获取同一账户的普通用户权限，请在「常规」中以普通用户身份重启 ST",
                    ),
                    ..Self::default()
                });
            }
        };
        Ok(user
            .files(|| Self::at(&Self::directory()?))
            .unwrap_or_else(|err| {
                crate::log_error("读取插件目录失败", &err);
                Self {
                    access_error: Some("无法以普通权限读取插件目录，请检查目录权限后重新打开设置"),
                    ..Self::default()
                }
            }))
    }

    pub fn access_error(&self) -> Option<&'static str> {
        self.access_error
    }

    fn at(dir: &Path) -> Result<Self> {
        let mut state = Self::default();
        let files = match fs::read_dir(dir) {
            Ok(files) => files,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(state),
            Err(err) => return Err(err.into()),
        };
        if let Ok(cache) = package::read(
            &dir.join("catalog-v3.dat"),
            package::MAX_INDEX + package::SIGNATURE_BYTES,
        ) && let Ok(entries) = catalog(&cache)
        {
            state.catalog = entries
        }
        for file in files {
            let path = file?.path();
            if path.extension().and_then(|s| s.to_str()) != Some("stplugin") {
                continue;
            }
            let Some(id) = path
                .file_stem()
                .and_then(|s| s.to_str())
                .filter(|id| valid_id(id))
            else {
                continue;
            };
            match package::metadata(&path) {
                Ok(package::Metadata::Current(manifest)) if manifest.id == id => {
                    let backup = path.with_extension("backup");
                    if backup.is_file()
                        && let Ok(package::Metadata::Current(old)) = package::metadata(&backup)
                        && old.id == id
                    {
                        state.backups.insert(id.into(), old.version);
                    }
                    state.installed.insert(manifest.id.clone(), *manifest);
                }
                Ok(package::Metadata::Legacy(old)) if old.id == id => {
                    state.incompatible.insert(id.into(), old);
                }
                _ => {}
            }
        }
        imports::restore(dir, &mut state)?;
        Ok(state)
    }

    fn current(&self, id: &str) -> Option<(&Version, Category)> {
        self.installed
            .get(id)
            .map(|m| (&m.version, m.profile().category))
            .or_else(|| {
                self.incompatible
                    .get(id)
                    .map(|m| (&m.version, m.category()))
            })
    }

    fn can_update(&self, candidate: &Manifest) -> bool {
        self.current(&candidate.id)
            .is_some_and(|(version, category)| {
                version < &candidate.version && category == candidate.profile().category
            })
    }

    pub fn migration_notice(&self, category: Category) -> Option<String> {
        let names = self
            .incompatible
            .values()
            .filter(|old| old.category() == category)
            .map(|old| old.name.as_str())
            .collect::<Vec<_>>()
            .join("、");
        let mut notices = Vec::new();
        if !names.is_empty() {
            notices.push(format!("{names}版本过旧，请更新后使用"));
        }
        if category == Category::Extension && !self.old_imports.is_empty() {
            let local = self
                .old_imports
                .values()
                .map(|v| v.2.as_str())
                .collect::<Vec<_>>()
                .join("、");
            notices.push(format!("{local} 清单过旧，请导入新版扩展"));
        }
        (!notices.is_empty()).then(|| notices.join("。"))
    }

    pub fn rows(&self, s: &Settings) -> Vec<Row> {
        #[cfg(st_channel = "dev")]
        if let Some(local) = &self.local {
            return local.rows(s);
        }
        self.installed
            .values()
            .chain(
                self.catalog
                    .values()
                    .filter(|r| {
                        !self.installed.contains_key(&r.manifest.id)
                            && (!self.incompatible.contains_key(&r.manifest.id)
                                || self.can_update(&r.manifest))
                    })
                    .map(|r| &r.manifest),
            )
            .map(|m| Row {
                local: imports::Inputs::for_manifest(m, self.icons.get(&m.id).cloned()),
                profile: m.profile(),
                id: m.id.clone(),
                name: m.name.clone(),
                description: m.description.clone(),
                version: self
                    .incompatible
                    .get(&m.id)
                    .map_or(&m.version, |old| &old.version)
                    .clone(),
                installed: self.installed.contains_key(&m.id),
                configurable: m.settings.is_some(),
                update: self
                    .catalog
                    .get(&m.id)
                    .is_some_and(|r| self.can_update(&r.manifest)),
                rollback: self.backups.contains_key(&m.id),
                tool: m.profile().tool(s, &m.id),
            })
            .collect()
    }

    pub fn download_prompt(&self, id: &str) -> Option<DownloadPrompt> {
        let candidate = self.catalog.get(id)?;
        let m = &candidate.manifest;
        let current = self.current(id).map(|(version, _)| version.clone());
        if current.is_some() && !self.can_update(m) {
            return None;
        }
        Some(DownloadPrompt {
            profile: m.profile(),
            id: m.id.clone(),
            name: m.name.clone(),
            description: m.description.clone(),
            version: m.version.clone(),
            current,
            size: candidate.size,
            sha256: candidate.sha256.clone(),
        })
    }

    pub fn updates(&self, category: Category, automatic: bool) -> Vec<DownloadPrompt> {
        self.installed
            .keys()
            .chain(self.incompatible.keys())
            .filter_map(|id| self.download_prompt(id))
            .filter(|p| {
                p.profile.category == category
                    && (!automatic || self.backups.get(&p.id).is_none_or(|v| v < &p.version))
            })
            .collect()
    }

    fn update_release(&self, prompt: &DownloadPrompt) -> Result<&Release> {
        if prompt.current.is_none() || self.download_prompt(&prompt.id).as_ref() != Some(prompt) {
            return Err(error("插件目录已变化"));
        }
        Ok(&self.catalog[&prompt.id])
    }

    // Download separately so that a slow network never occupies the plugin worker.
    pub fn fetch_update(&self, prompt: &DownloadPrompt) -> Result<Vec<u8>> {
        let r = self.update_release(prompt)?;
        as_normal_user(|| download("github.com", &r.path(), r.size))
    }

    pub fn apply_update(mut self, prompt: &DownloadPrompt, bytes: Vec<u8>) -> Result<Outcome> {
        let release = self.update_release(prompt)?.clone();
        let status =
            as_normal_user(|| self.install(&Self::directory()?, bytes, Some(&release), false))?;
        Ok(Outcome::Updated(self, status))
    }

    pub fn shortcuts(&self, s: &Settings) -> Vec<Shortcut> {
        let make = |id: &String, name: &String, profile: Profile| {
            let tool = profile.tool(s, id);
            (tool.enabled && profile.category == Category::Extension).then(|| Shortcut {
                capability: profile.capability,
                bitmap: self.icons.get(id).cloned(),
                key: s.binding(id).capture,
                icon: profile.icon,
                id: id.clone(),
                name: name.clone(),
                pinned: tool.pinned,
            })
        };
        #[cfg(st_channel = "dev")]
        if let Some(local) = &self.local {
            return local
                .plugins
                .values()
                .filter_map(|p| make(&p.id, &p.name, p.profile()))
                .collect();
        }
        self.installed
            .values()
            .filter(|m| {
                m.entrypoints.iter().any(|e| e == "screenshot")
                    || m.capability == Capability::Translate
            })
            .filter_map(|m| make(&m.id, &imports::title(m), m.profile()))
            .collect()
    }

    pub fn configurable(&self, id: &str) -> bool {
        #[cfg(st_channel = "dev")]
        if let Some(local) = &self.local {
            return local.plugins.get(id).is_some_and(|p| p.schema.is_some());
        }
        self.installed.get(id).is_some_and(|m| m.settings.is_some())
    }

    pub fn plugin_name(&self, id: &str) -> Result<String> {
        #[cfg(st_channel = "dev")]
        if let Some(local) = &self.local {
            return local
                .plugins
                .get(id)
                .map(|p| p.name.clone())
                .ok_or_else(|| error("未配置该本地插件"));
        }
        self.installed
            .get(id)
            .map(imports::title)
            .ok_or_else(|| error("插件未安装"))
    }

    fn invoke(&self, id: &str, data: Vec<u8>) -> Result<Vec<u8>> {
        self.invoke_checked(id, data, None)
    }

    fn invoke_checked(&self, id: &str, data: Vec<u8>, check: runtime::Check) -> Result<Vec<u8>> {
        runtime::check(check)?;
        if self.is(id, Capability::Interactive) {
            return Err(error("请先截图框选屏幕区域"));
        }
        #[cfg(st_channel = "dev")]
        if let Some(local) = &self.local {
            return local.invoke(id, data, check);
        }
        let m = self.installed.get(id).ok_or_else(|| error("插件未安装"))?;
        self.programs.invoke(m, data, check)
    }

    pub fn translator(&self, settings: &Settings) -> Option<String> {
        let available = |id: &str| self.is(id, Capability::Translate) && self.enabled(id, settings);
        if let Some(id) = &settings.translator {
            return available(id).then(|| id.clone());
        }
        let mut ids = self.extension_ids().filter(|id| available(id));
        let id = ids.next()?;
        ids.next().is_none().then(|| id.to_owned())
    }

    pub(crate) fn can_capture(&self, id: &str) -> bool {
        #[cfg(st_channel = "dev")]
        if let Some(local) = &self.local {
            return local.plugins.get(id).is_some_and(|p| {
                !matches!(p.profile().capability, Capability::Ocr | Capability::Text)
            });
        }
        self.installed.get(id).is_some_and(|m| {
            m.capability != Capability::Ocr
                && (m.capability == Capability::Translate
                    || m.entrypoints.iter().any(|e| e == "screenshot"))
        })
    }
    pub(crate) fn extension_ids(&self) -> impl Iterator<Item = &str> {
        #[cfg(st_channel = "dev")]
        let dev = self
            .local
            .iter()
            .flat_map(|c| c.plugins.keys().map(String::as_str));
        #[cfg(not(st_channel = "dev"))]
        let dev = std::iter::empty();
        self.installed.keys().map(String::as_str).chain(dev)
    }

    pub fn can_translate(&self, settings: &Settings) -> bool {
        self.translator(settings).is_some()
    }

    pub fn translate_selection(
        &self,
        id: &str,
        request: crate::selection::Request,
    ) -> Result<Outcome> {
        let values = configuration::load(id)?.unwrap_or_default();
        if self.schema(id)?.prepare(&values).is_err() {
            return self.open_editor(id);
        }
        let replace = values
            .get("auto_replace")
            .is_none_or(|value| value == "true");
        request
            .translate(replace, |text, editable| {
                self.translate_text(
                    id,
                    &values,
                    text,
                    if editable {
                        Translation::Input
                    } else {
                        Translation::Read
                    },
                )
                .map(|reply| reply.text)
            })
            .map(Outcome::Selection)
    }

    fn translate_text(
        &self,
        id: &str,
        values: &configuration::Values,
        text: &str,
        mode: Translation,
    ) -> Result<protocol::TextReply> {
        if text.len() > 48 * 1024 || text.trim().is_empty() {
            return Err(error("请选择有效文字，最多 48 KiB"));
        }
        let values = self.schema(id)?.prepare(values)?;
        let data = Request::Text(text, mode).encode(&values)?;
        runtime::text_reply(&self.invoke(id, data)?)
    }

    pub fn translate_ocr(
        &self,
        id: &str,
        text: &str,
        source: String,
        target: String,
    ) -> Result<Outcome> {
        let mut values = configuration::load(id)?.unwrap_or_default();
        // Only this invocation uses the window's language choices.
        let mode = if source == "自动检测" {
            Translation::Detect
        } else {
            Translation::Read
        };
        values.insert("source".into(), source);
        values.insert("target".into(), target);
        let translated = self.translate_text(id, &values, text, mode)?;
        Ok(Outcome::Translation {
            text: translated.text,
            detected_source: translated.detected_source,
        })
    }

    pub fn run(&self, id: &str, frame: &Frame, engine: Recognition) -> Result<Outcome> {
        self.run_variant(id, frame, engine, 0)
    }

    pub fn run_variant(
        &self,
        id: &str,
        frame: &Frame,
        engine: Recognition,
        index: u32,
    ) -> Result<Outcome> {
        if self.is(id, Capability::Interactive) {
            return Err(error("请先截图框选屏幕区域"));
        }
        let name = self.plugin_name(id)?;
        let image = self.outputs_image(id);
        if self.is(id, Capability::Textpick)
            && let Some(original) = engine.text(self, frame)?
        {
            return Ok(Outcome::Text(name, original));
        }
        let mut variation = None;
        let values = if self.configurable(id) {
            let values = match configuration::load(id)? {
                Some(values) => values,
                None if image
                    || self.is(id, Capability::Textpick)
                    || self.is(id, Capability::Translate) =>
                {
                    configuration::Values::new()
                }
                None => return self.open_editor(id),
            };
            // Keep the capture open and ask for setup before OCR or a network request.
            // Local services may not require an API key.
            if self.is(id, Capability::Translate) && self.schema(id)?.prepare(&values).is_err() {
                return Ok(Outcome::TranslationSetup);
            }
            if self.is(id, Capability::Translate) {
                // Use the same local OCR and two-pane workflow as F7. Never
                // re-run OCR after a translation error or send the image.
                let source = match engine.text(self, frame)? {
                    Some(text) => text,
                    None => crate::ocr::recognize(frame)?,
                };
                return Ok(Outcome::Text(name, source));
            }
            let schema = self.schema(id)?;
            let mut prepared = schema.prepare(&values)?;
            variation = schema.apply_variation(&mut prepared, index);
            prepared
        } else {
            configuration::Values::new()
        };
        if image {
            return Ok(Outcome::Image(
                name,
                self.render_image(id, frame, &values)?,
                variation,
            ));
        }
        let raw = self.invoke_image(id, frame, &values)?;
        Ok(Outcome::Text(name, runtime::text(&raw)?))
    }

    fn invoke_image(
        &self,
        id: &str,
        frame: &Frame,
        values: &configuration::Values,
    ) -> Result<Vec<u8>> {
        self.invoke(
            id,
            Request::Image(output::png_bytes(frame)?).encode(values)?,
        )
    }

    pub(crate) fn render_image(
        &self,
        id: &str,
        frame: &Frame,
        values: &configuration::Values,
    ) -> Result<Frame> {
        if self.is(id, Capability::Watermark) {
            return self.apply_watermark(id, frame, values);
        }
        let raw = self.invoke_image(id, frame, values)?;
        let protocol::Reply::Image(bytes, format) = protocol::parse(&raw)? else {
            return Err(error("插件未返回图片"));
        };
        output::decode_image(bytes, format).map_err(|_| error("插件返回的图片无效或尺寸过大"))
    }

    pub fn execute(self, cmd: Command) -> Result<Outcome> {
        #[cfg(st_channel = "dev")]
        if let Some(local) = &self.local {
            if cmd != Command::ReloadLocal {
                return Err(error("开发模式仅支持重新加载本地插件配置"));
            }
            return Ok(Outcome::Updated(
                Self::local(&local.file)?,
                "本地插件配置已重载".into(),
            ));
        }
        User::current()?.files(|| self.execute_installed(cmd))
    }

    fn execute_installed(self, cmd: Command) -> Result<Outcome> {
        let dir = Self::directory()?;
        fs::create_dir_all(&dir)?;
        self.apply(&dir, cmd, download)
    }

    fn apply(
        mut self,
        dir: &Path,
        cmd: Command,
        get: impl Fn(&str, &str, usize) -> Result<Vec<u8>>,
    ) -> Result<Outcome> {
        let status = match cmd {
            Command::ReloadLocal => return Err(error("只有本地开发模式可以重载配置")),
            Command::Download(id) => {
                let r = self
                    .catalog
                    .get(&id)
                    .ok_or_else(|| error("插件目录已变化，请重新打开当前页面"))?
                    .clone();
                let bytes = get("github.com", &r.path(), r.size)?;
                self.install(dir, bytes, Some(&r), false)?
            }
            Command::Remove(id) => {
                let m = self.installed.get(&id).ok_or_else(|| error("插件未安装"))?;
                if imports::key(&id).is_some() {
                    let msg = format!("已卸载本地扩展 {}", m.name);
                    imports::remove(dir, m)?;
                    self.icons.remove(&id);
                    self.installed.remove(&id);
                    return Ok(Outcome::Updated(self, msg));
                }
                let path = dir.join(format!("{id}.stplugin"));
                if path.with_extension("backup").is_file() {
                    self.backups.remove(&id);
                    fs::remove_file(path.with_extension("backup"))?;
                }
                fs::remove_file(path)?;
                let msg = format!("已卸载 {}", m.name);
                self.installed.remove(&id);
                msg
            }
            Command::Rollback(id) => {
                if !self.backups.contains_key(&id) {
                    return Err(error("没有可用的旧版本"));
                }
                let bytes = package::read(&dir.join(format!("{id}.backup")), package::limit(&id))?;
                let (m, _) = package::inspect(&bytes, None)?;
                if m.id != id {
                    return Err(error("备份插件 ID 不匹配"));
                }
                self.install(dir, bytes, None, true)?
            }
        };
        Ok(Outcome::Updated(self, status))
    }

    fn install(
        &mut self,
        dir: &Path,
        data: Vec<u8>,
        expected: Option<&Release>,
        rollback: bool,
    ) -> Result<String> {
        let (m, _) = package::inspect(&data, expected)?;
        let path = dir.join(format!("{}.stplugin", m.id));
        if let Some(old) = self.incompatible.get(&m.id)
            && (!self.can_update(&m) || package::legacy(&path, &m.id).as_ref() != Some(old))
        {
            return Err(error("本地插件发生变化，请重启 ST"));
        }
        if let Some(previous) = self.installed.get(&m.id) {
            if !rollback && previous.version > m.version {
                return Err(error("已安装更高版本"));
            }
            let old = package::read(&path, package::limit(&m.id))?;
            if let Ok((verified, _)) = package::inspect(&old, None) {
                if verified != *previous {
                    return Err(error("本地插件发生变化，请重启 ST"));
                }
                if !rollback && previous.version == m.version {
                    return Err(error("已安装相同版本"));
                }
                output::write_image(&path.with_extension("backup"), &old)?;
                self.backups.insert(m.id.clone(), previous.version.clone());
            }
        }
        output::write_image(&path, &data)?;
        let action = if self.incompatible.remove(&m.id).is_some() {
            "已更新"
        } else {
            "已安装"
        };
        let msg = format!("{action} {} v{}", m.name, m.version);
        self.installed.insert(m.id.clone(), m);
        Ok(msg)
    }
}
