//! Explicit Debug-only catalog. Signed packages and their cache are never opened here.
use super::{Manager, Row, Settings, error, package, require_normal_user, runtime};
use semver::Version;
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    os::windows::process::CommandExt,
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
    capability: super::Capability,
    pub(super) name: String,
    description: String,
    version: Version,
    executable: PathBuf,
    category: Option<super::Category>,
    icon: Option<super::Icon>,
    default_enabled: Option<bool>,
    api_version: u32,
    mode: Option<String>,
    input: Option<String>,
    #[serde(default)]
    permissions: Vec<String>,
    settings: Option<PathBuf>,
    pub(super) output: Option<String>,
    #[serde(skip)]
    pub(super) schema: Option<Vec<u8>>,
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
        for mut p in config.plugins {
            package::validate_info(&p.id, &p.name, &p.description, &p.version)?;
            if p.api_version != 3 {
                return Err(error("开发插件必须声明 api_version = 3"));
            }
            if !p.capability.valid(
                p.profile().category,
                p.mode.as_deref().unwrap_or("once"),
                p.input
                    .as_deref()
                    .unwrap_or(if p.capability == super::Capability::Translate {
                        "text"
                    } else {
                        "image"
                    }),
                p.output.as_deref().unwrap_or("text"),
                &p.permissions,
            ) {
                return Err(error("开发插件输出类型无效"));
            }
            if let Some(path) = &p.settings {
                let root = file.parent().unwrap();
                let full = root.join(path).canonicalize()?;
                if !full.starts_with(root)
                    || path.is_absolute()
                    || p.profile().category == super::Category::Ocr
                {
                    return Err(error("开发插件配置文件无效"));
                }
                let bytes = package::read(&full, 8192)?;
                let schema = super::configuration::Schema::parse(
                    &bytes,
                    p.output.as_deref() == Some("image"),
                )?;
                p.capability.schema(&schema)?;
                p.schema = Some(bytes);
            }
            if p.capability == super::Capability::Translate && p.schema.is_none() {
                return Err(error("翻译插件缺少配置清单"));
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
        super::Profile {
            capability: self.capability,
            image_output: self.output.as_deref() == Some("image"),
            category: self.category.unwrap_or(super::Category::Extension),
            icon: self.icon.unwrap_or(super::Icon::Extension),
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
                local: None,
                profile: p.profile(),
                id: p.id.clone(),
                name: p.name.clone(),
                description: p.description.clone(),
                version: p.version.clone(),
                installed: true,
                configurable: p.schema.is_some(),
                update: false,
                rollback: false,
                tool: p.profile().tool(settings, &p.id),
            })
            .collect()
    }

    pub(super) fn command(&self, id: &str) -> Result<Command> {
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
            .creation_flags(windows::Win32::System::Threading::CREATE_NO_WINDOW.0)
            .stderr(Stdio::inherit());
        Ok(command)
    }
    pub(super) fn invoke(&self, id: &str, data: Vec<u8>, check: runtime::Check) -> Result<Vec<u8>> {
        let command = self.command(id)?;
        runtime::invoke(
            id,
            command,
            data,
            self.plugins[id].output.as_deref() == Some("image"),
            self.plugins[id].capability,
            check,
        )
    }
}
