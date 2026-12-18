pub(crate) mod configuration;
#[cfg(st_channel = "dev")]
mod development;
mod package;
mod recognition;
mod runtime;
mod user;
pub(crate) mod worker;
pub(crate) use recognition::{LayoutReply, PADDLE, Recognition};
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

#[derive(Clone, Deserialize, serde::Serialize, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub id: String,
    pub name: String,
    pub description: String,
    pub version: Version,
    min_st_version: Version,
    api_version: u32,
    platform: String,
    action: String,
    executable_sha256: String,
}

#[derive(Clone, Deserialize)]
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
    #[derive(Deserialize)]
    struct Index {
        schema_version: u32,
        plugins: Vec<Release>,
    }
    let index: Index = serde_json::from_slice(data).map_err(error)?;
    if index.schema_version != 1 {
        return Err(error("插件目录需要新版 ST"));
    }
    let mut items = BTreeMap::new();
    for r in index.plugins {
        if !valid_id(&r.manifest.id) || r.sha256.len() != 64 || r.size > package::MAX_PACKAGE {
            return Err(error("插件目录条目无效"));
        }
        if package::validate(&r.manifest).is_ok()
            && items.insert(r.manifest.id.clone(), r).is_some()
        {
            return Err(error("插件目录存在重复 ID"));
        }
    }
    Ok(items)
}

#[derive(Clone, Default)]
pub struct Manager {
    #[cfg(st_channel = "dev")]
    local: Option<development::Catalog>,
    installed: BTreeMap<String, Manifest>,
    catalog: BTreeMap<String, Release>,
    backups: std::collections::BTreeSet<String>,
    access_error: Option<&'static str>,
}

// Only the catalog crosses back from a background refresh. An installation
// or rollback may have changed the active plugins in the meantime.
pub struct Catalog(BTreeMap<String, Release>);

fn download(host: &str, path: &str, limit: usize) -> Result<Vec<u8>> {
    match network::get(host, path, limit)? {
        network::Response::Body(body) => Ok(body),
        network::Response::Status(404) => {
            Err(error("GitHub 上暂时找不到该文件，请稍后重新进入扩展管理"))
        }
        network::Response::Status(status) => Err(error(format!("GitHub 返回 HTTP {status}"))),
    }
}

pub fn refresh_catalog() -> Result<Catalog> {
    User::current()?.files(|| {
        let dir = Manager::directory()?;
        fs::create_dir_all(&dir)?;
        fetch_catalog(&dir, download)
    })
}

fn fetch_catalog(
    dir: &Path,
    get: impl Fn(&str, &str, usize) -> Result<Vec<u8>>,
) -> Result<Catalog> {
    let fetch = |name: &str, limit| {
        get(
            "raw.githubusercontent.com",
            &format!("/wannong719-ui/st-plugins/refs/heads/catalog/{name}"),
            limit,
        )
    };
    let mut bytes = fetch("index.sig", package::SIGNATURE_BYTES)?;
    bytes.extend(fetch("index.json", package::MAX_INDEX)?);
    let entries = catalog(&bytes)?;
    output::write_image(&dir.join("catalog.dat"), &bytes)?;
    Ok(Catalog(entries))
}

#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    ReloadLocal,
    Download(String),
    Remove(String),
    Rollback(String),
}
pub enum Outcome {
    Updated(Manager, String),
    Text(String, String),
    Selection(Option<String>),
    Layout(usize, Result<LayoutReply>),
    Editor(configuration::Editor),
    Checked(configuration::Action, Vec<String>),
}

#[derive(Clone)]
pub struct Shortcut {
    pub id: String,
    pub name: String,
    pub pinned: bool,
}
#[derive(Clone, Debug)]
pub struct Row {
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
            .installed
            .values()
            .filter(|m| {
                self.catalog
                    .get(&m.id)
                    .is_some_and(|r| r.manifest.version > m.version)
            })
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
        *self = updated;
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
            &dir.join("catalog.dat"),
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
            if let Ok(manifest) = package::metadata(&path)
                && manifest.id == id
            {
                if path.with_extension("backup").is_file() {
                    state.backups.insert(id.into());
                }
                state.installed.insert(manifest.id.clone(), manifest);
            }
        }
        Ok(state)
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
                    .filter(|r| !self.installed.contains_key(&r.manifest.id))
                    .map(|r| &r.manifest),
            )
            .map(|m| Row {
                id: m.id.clone(),
                name: m.name.clone(),
                description: m.description.clone(),
                version: m.version.clone(),
                installed: self.installed.contains_key(&m.id),
                configurable: m.api_version == 2,
                update: self
                    .catalog
                    .get(&m.id)
                    .is_some_and(|r| r.manifest.version > m.version),
                rollback: self.backups.contains(&m.id),
                tool: s.plugins.get(&m.id).copied().unwrap_or_default(),
            })
            .collect()
    }

    pub fn download_prompt(&self, id: &str) -> Option<String> {
        let candidate = self.catalog.get(id)?;
        let m = &candidate.manifest;
        Some(format!(
            "下载安装「{}」v{}（{:.1} KiB）？\n\n{}\n\n适用于 Windows x64。调用时会将选区或所选图片传给插件，返回文字。插件以普通用户权限运行，未使用沙箱。",
            m.name,
            m.version,
            candidate.size as f64 / 1024.,
            m.description
        ))
    }

    pub fn shortcuts(&self, s: &Settings) -> Vec<Shortcut> {
        let make = |id: &String, name: &String| {
            let tool = s.plugins.get(id).copied().unwrap_or_default();
            (tool.enabled && id != PADDLE).then(|| Shortcut {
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
                .filter_map(|p| make(&p.id, &p.name))
                .collect();
        }
        self.installed
            .values()
            .filter_map(|m| make(&m.id, &m.name))
            .collect()
    }

    pub fn configurable(&self, id: &str) -> bool {
        #[cfg(st_channel = "dev")]
        if let Some(local) = &self.local {
            return local.plugins.get(id).is_some_and(|p| p.configurable);
        }
        self.installed.get(id).is_some_and(|m| m.api_version == 2)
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
            .map(|m| m.name.clone())
            .ok_or_else(|| error("插件未安装"))
    }

    fn invoke(&self, id: &str, arg: Option<&str>, data: Vec<u8>) -> Result<Vec<u8>> {
        #[cfg(st_channel = "dev")]
        if let Some(local) = &self.local {
            return local.invoke(id, arg, data);
        }
        let m = self.installed.get(id).ok_or_else(|| error("插件未安装"))?;
        runtime::installed(
            &Self::directory()?.join(format!("{id}.stplugin")),
            m,
            arg,
            data,
        )
    }

    pub fn can_translate(&self, settings: &Settings) -> bool {
        self.configurable("st.translate")
            && settings
                .plugins
                .get("st.translate")
                .is_none_or(|tool| tool.enabled)
    }

    pub fn translate_selection(&self, request: crate::selection::Request) -> Result<Outcome> {
        const ID: &str = "st.translate";
        let Some(values) = configuration::load(ID)? else {
            return self.open_editor(ID);
        };
        let replace = values
            .get("auto_replace")
            .is_none_or(|value| value == "true");
        request
            .translate(replace, |text, editable| {
                self.translate_text(&values, text, editable)
            })
            .map(Outcome::Selection)
    }

    fn translate_text(
        &self,
        values: &configuration::Values,
        text: &str,
        editable: bool,
    ) -> Result<String> {
        if text.len() > 48 * 1024 || text.trim().is_empty() {
            return Err(error("请选择有效文字，最多 48 KiB"));
        }
        let mut data = configuration::encode(values)?;
        data.push(b'\n');
        data.extend_from_slice(text.as_bytes());
        let mode = if editable { "--st-input" } else { "--st-text" };
        runtime::text(&self.invoke("st.translate", Some(mode), data)?)
    }

    pub fn translate_picked(&self, text: &str) -> Result<Outcome> {
        let values = configuration::load("st.translate")?
            .ok_or_else(|| error("请先在扩展管理中配置 AI 翻译"))?;
        let translated = self.translate_text(&values, text, false)?;
        Ok(Outcome::Text("取词翻译".into(), translated))
    }

    pub fn run(&self, id: &str, frame: &Frame, engine: Recognition) -> Result<Outcome> {
        let name = self.plugin_name(id)?;
        let (mut data, arg) = if self.configurable(id) {
            let values = match configuration::load(id)? {
                Some(values) => values,
                None if id == "st.textpick" => configuration::Values::new(),
                None => return self.open_editor(id),
            };
            if matches!(id, "st.textpick" | "st.translate")
                && let Some(original) = engine.text(self, frame)?
            {
                let text = if id == "st.translate" && !original.trim().is_empty() {
                    // Only recognized text goes to the translator. A translation error
                    // must not trigger a second request through the OCR fallback.
                    let translated = self.translate_text(&values, &original, false)?;
                    if values.get("show_original").is_some_and(|v| v == "true") {
                        let source = original.replace("\r\n", "\n").replace('\n', "\r\n");
                        format!("译文\r\n{translated}\r\n\r\n原文\r\n{source}")
                    } else {
                        translated
                    }
                } else {
                    original
                };
                return Ok(Outcome::Text(name, text));
            }
            let mut line = configuration::encode(&values)?;
            line.push(b'\n');
            (line, Some("--st-run"))
        } else {
            (vec![], None)
        };
        let png = output::png_bytes(frame)?;
        if data.is_empty() {
            data = png;
        } else {
            data.extend_from_slice(&png);
        }
        Ok(Outcome::Text(
            name,
            runtime::text(&self.invoke(id, arg, data)?)?,
        ))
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
                    .ok_or_else(|| error("插件目录已变化，请重新进入扩展管理"))?
                    .clone();
                let bytes = get("github.com", &r.path(), r.size)?;
                self.install(dir, bytes, Some(&r), false)?
            }
            Command::Remove(id) => {
                let m = self.installed.get(&id).ok_or_else(|| error("插件未安装"))?;
                let path = dir.join(format!("{id}.stplugin"));
                if self.backups.remove(&id) {
                    fs::remove_file(path.with_extension("backup"))?;
                }
                fs::remove_file(path)?;
                let msg = format!("已卸载 {}", m.name);
                self.installed.remove(&id);
                msg
            }
            Command::Rollback(id) => {
                if !self.backups.contains(&id) {
                    return Err(error("没有可用的旧版本"));
                }
                let bytes = package::read(&dir.join(format!("{id}.backup")), package::MAX_PACKAGE)?;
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
        if let Some(previous) = self.installed.get(&m.id) {
            if !rollback && previous.version > m.version {
                return Err(error("已安装更高版本"));
            }
            let old = package::read(&path, package::MAX_PACKAGE)?;
            if let Ok((verified, _)) = package::inspect(&old, None) {
                if verified != *previous {
                    return Err(error("本地插件发生变化，请重启 ST"));
                }
                if !rollback && previous.version == m.version {
                    return Err(error("已安装相同版本"));
                }
                output::write_image(&path.with_extension("backup"), &old)?;
                self.backups.insert(m.id.clone());
            }
        }
        output::write_image(&path, &data)?;
        let msg = format!("已安装 {} v{}", m.name, m.version);
        self.installed.insert(m.id.clone(), m);
        Ok(msg)
    }
}
