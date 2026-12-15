mod network;
mod package;
mod runtime;
#[cfg(test)]
mod tests;

use crate::{capture::Frame, extensions::Tool, output, settings::Settings};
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

#[derive(Clone, Deserialize, Debug, PartialEq, Eq)]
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
    installed: BTreeMap<String, Manifest>,
    catalog: BTreeMap<String, Release>,
    backups: std::collections::BTreeSet<String>,
}
#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    Refresh,
    Import(PathBuf),
    Download(String),
    Remove(String),
    Rollback(String),
    CheckApp,
}
pub enum Outcome {
    Updated(Manager, String),
    Text(String, String),
    AppVersion(String),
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
    pub update: bool,
    pub rollback: bool,
    pub tool: Tool,
}

impl Manager {
    fn directory() -> Result<PathBuf> {
        Ok(PathBuf::from(
            std::env::var_os("LOCALAPPDATA").ok_or_else(|| error("无法定位插件目录"))?,
        )
        .join("ST")
        .join("plugins"))
    }

    pub fn load() -> Self {
        if crate::admin::elevated() {
            return Self::default();
        }
        Self::directory()
            .map(|dir| Self::at(&dir))
            .unwrap_or_default()
    }

    fn at(dir: &Path) -> Self {
        let mut state = Self::default();
        if let Ok(cache) = package::read(
            &dir.join("catalog.dat"),
            package::MAX_INDEX + package::SIGNATURE_BYTES,
        ) && let Ok(entries) = catalog(&cache)
        {
            state.catalog = entries
        }
        let Ok(files) = fs::read_dir(dir) else {
            return state;
        };
        for file in files.flatten() {
            let path = file.path();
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
        state
    }

    pub fn rows(&self, s: &Settings) -> Vec<Row> {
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
            "下载安装「{}」v{}（{:.1} KiB）？\n\n{}\n\n适用于 Windows x64。调用时会将选区或所选图片传给插件，返回文字。插件以当前用户权限运行，未使用沙箱。",
            m.name,
            m.version,
            candidate.size as f64 / 1024.,
            m.description
        ))
    }

    pub fn shortcuts(&self, s: &Settings) -> Vec<Shortcut> {
        if crate::admin::elevated() {
            return vec![];
        }
        self.installed
            .values()
            .filter_map(|m| {
                let tool = s.plugins.get(&m.id).copied().unwrap_or_default();
                tool.enabled.then(|| Shortcut {
                    id: m.id.clone(),
                    name: m.name.clone(),
                    pinned: tool.pinned,
                })
            })
            .collect()
    }

    pub fn run(&self, id: &str, frame: Frame) -> Result<Outcome> {
        let m = self.installed.get(id).ok_or_else(|| error("插件未安装"))?;
        let path = Self::directory()?.join(format!("{id}.stplugin"));
        Ok(Outcome::Text(
            m.name.clone(),
            runtime::run(&path, m, frame)?,
        ))
    }

    pub fn execute(self, cmd: Command) -> Result<Outcome> {
        if cmd == Command::CheckApp {
            #[derive(Deserialize)]
            struct Latest {
                tag_name: String,
            }
            let body = network::get(
                "api.github.com",
                "/repos/wannong719-ui/st/releases/latest",
                1024 * 1024,
            )?;
            let latest: Latest = serde_json::from_slice(&body).map_err(error)?;
            let version = Version::parse(latest.tag_name.trim_start_matches('v')).map_err(error)?;
            return Ok(Outcome::AppVersion(
                if version > Version::parse(env!("CARGO_PKG_VERSION")).unwrap() {
                    format!("发现新版本 v{version}，可在 GitHub Releases 下载。")
                } else {
                    format!("当前已是最新版本（v{}）。", env!("CARGO_PKG_VERSION"))
                },
            ));
        }
        require_normal_user()?;
        let dir = Self::directory()?;
        fs::create_dir_all(&dir)?;
        self.apply(&dir, cmd, network::get)
    }

    fn apply(
        mut self,
        dir: &Path,
        cmd: Command,
        get: impl Fn(&str, &str, usize) -> Result<Vec<u8>>,
    ) -> Result<Outcome> {
        let status = match cmd {
            Command::CheckApp => unreachable!(),
            Command::Refresh => {
                let fetch = |name: &str, limit| {
                    get(
                        "raw.githubusercontent.com",
                        &format!("/wannong719-ui/st-plugins/main/{name}"),
                        limit,
                    )
                };
                let mut bytes = fetch("index.sig", package::SIGNATURE_BYTES)?;
                bytes.extend(fetch("index.json", package::MAX_INDEX)?);
                let entries = catalog(&bytes)?;
                output::write_image(&dir.join("catalog.dat"), &bytes)?;
                self.catalog = entries;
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
            Command::Import(path) => {
                let bytes = package::read(&path, package::MAX_PACKAGE)?;
                self.install(dir, bytes, None, false)?
            }
            Command::Download(id) => {
                let r = self
                    .catalog
                    .get(&id)
                    .ok_or_else(|| error("请先刷新插件目录"))?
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
