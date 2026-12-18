//! Explicit Debug-only catalog. Signed packages and their cache are never opened here.
use super::{Manager, Row, Settings, error, package, require_normal_user, runtime};
use semver::Version;
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
};
use windows::core::Result;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    plugins: Vec<Plugin>,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Plugin {
    pub(super) id: String,
    pub(super) name: String,
    description: String,
    version: Version,
    executable: PathBuf,
    category: Option<super::Category>,
    icon: Option<super::Icon>,
    default_enabled: Option<bool>,
    #[serde(default)]
    pub(super) configurable: bool,
}

#[derive(Clone)]
pub(super) struct Catalog {
    pub(super) file: PathBuf,
    pub(super) plugins: BTreeMap<String, Plugin>,
}

impl Manager {
    pub(super) fn local(path: &Path) -> Result<Self> {
        require_normal_user()?;
        let file = path
            .canonicalize()
            .map_err(|e| error(format!("无法打开 {}：{e}", path.display())))?;
        let bytes = package::read(&file, package::MAX_INDEX)?;
        let config: Config =
            toml::from_str(std::str::from_utf8(&bytes).map_err(error)?).map_err(error)?;
        let mut plugins = BTreeMap::new();
        for p in config.plugins {
            package::validate_info(&p.id, &p.name, &p.description, &p.version)?;
            if p.configurable && p.profile().category == super::Category::Ocr {
                return Err(error("OCR 引擎需要使用 API 1"));
            }
            if plugins.contains_key(&p.id) {
                return Err(error(format!("重复的本地插件 ID：{}", p.id)));
            }
            p.program(file.parent().unwrap())?;
            plugins.insert(p.id.clone(), p);
        }
        eprintln!(
            "[ST] 本地插件开发模式，已加载 {} 个插件：{}",
            plugins.len(),
            file.display()
        );
        Ok(Self {
            local: Some(Catalog { file, plugins }),
            ..Self::default()
        })
    }
}

impl Plugin {
    pub(super) fn profile(&self) -> super::Profile {
        let legacy = super::Profile::legacy(&self.id);
        super::Profile {
            category: self.category.unwrap_or(legacy.category),
            icon: self.icon.unwrap_or(legacy.icon),
            default_enabled: self.default_enabled.unwrap_or(true),
        }
    }
    pub(super) fn program(&self, root: &Path) -> Result<PathBuf> {
        let path = &self.executable;
        if !path
            .components()
            .all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
            || !path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
        {
            return Err(error(format!("{} 需要配置目录下的相对 EXE 路径", self.id)));
        }
        let program = root.join(path).canonicalize().map_err(|e| {
            error(format!(
                "请先编译 {}，无法打开 {}：{e}",
                self.id,
                path.display()
            ))
        })?;
        if !program.starts_with(root)
            || !program.is_file()
            || !program
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
        {
            return Err(error(format!("{} 的 EXE 必须位于配置目录内", self.id)));
        }
        Ok(program)
    }
}

impl Catalog {
    pub(super) fn rows(&self, settings: &Settings) -> Vec<Row> {
        self.plugins
            .values()
            .map(|p| Row {
                profile: p.profile(),
                id: p.id.clone(),
                name: p.name.clone(),
                description: p.description.clone(),
                version: p.version.clone(),
                installed: true,
                configurable: p.configurable,
                update: false,
                rollback: false,
                tool: p.profile().tool(settings, &p.id),
            })
            .collect()
    }

    pub(super) fn invoke(&self, id: &str, arg: Option<&str>, data: Vec<u8>) -> Result<Vec<u8>> {
        require_normal_user()?;
        let plugin = self
            .plugins
            .get(id)
            .ok_or_else(|| error("未配置该本地插件"))?;
        // Resolve again after each rebuild. Keep the original filename for debugger symbols.
        let program = plugin.program(self.file.parent().unwrap())?;
        eprintln!("[ST] {id} → {}", program.display());
        let mut command = Command::new(&program);
        command
            .current_dir(program.parent().unwrap())
            .stderr(Stdio::inherit());
        runtime::invoke(command, arg, data)
    }
}
