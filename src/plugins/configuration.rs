use super::{Manager, Outcome, User, error, package, valid_id};
use crate::{output, protection::protect};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::PathBuf,
};
use windows::core::Result;

pub const MAX_FIELDS: usize = 9;
pub type Values = BTreeMap<String, String>;

#[derive(Deserialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Text,
    Url,
    Secret,
    Choice,
    Toggle,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Field {
    pub key: String,
    pub label: String,
    pub kind: Kind,
    #[serde(default)]
    pub default: String,
    #[serde(default)]
    pub hint: String,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub choices: Vec<String>,
    #[serde(default)]
    pub fetch: bool,
    #[serde(default)]
    pub section: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Schema {
    pub fields: Vec<Field>,
    #[serde(default)]
    pub test: bool,
    #[serde(default)]
    pub note: String,
}

fn clean(text: &str, len: usize) -> bool {
    text.chars().count() <= len && !text.contains(char::is_control)
}
fn valid_options(list: &[String]) -> bool {
    (1..=256).contains(&list.len())
        && list.iter().collect::<BTreeSet<_>>().len() == list.len()
        && list.iter().all(|v| !v.trim().is_empty() && clean(v, 160))
}

impl Schema {
    pub(super) fn parse(bytes: &[u8]) -> Result<Self> {
        let invalid = || error("插件配置声明无效");
        let schema: Self = serde_json::from_slice(bytes).map_err(|_| invalid())?;
        let mut keys = BTreeSet::new();
        if !(1..=MAX_FIELDS).contains(&schema.fields.len())
            || !clean(&schema.note, 48)
            || schema
                .fields
                .iter()
                .skip(1)
                .filter(|f| !f.section.is_empty())
                .count()
                > 1
        {
            return Err(invalid());
        }
        for f in &schema.fields {
            if !keys.insert(&f.key)
                || !(1..=48).contains(&f.key.len())
                || !f
                    .key
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'_')
                || f.label.trim().is_empty()
                || !clean(&f.label, 10)
                || !clean(&f.hint, 48)
                || !clean(&f.section, 14)
                || !clean(&f.default, 512)
                || f.fetch && f.kind != Kind::Text
                || match f.kind {
                    Kind::Secret => !f.default.is_empty(),
                    Kind::Toggle => !matches!(f.default.as_str(), "true" | "false"),
                    Kind::Choice => !valid_options(&f.choices) || !f.choices.contains(&f.default),
                    _ => false,
                }
            {
                return Err(invalid());
            }
        }
        Ok(schema)
    }

    // Reuse only declared, still valid fields. Never forward deleted keys.
    pub(super) fn prepare(&self, saved: &Values) -> Result<Values> {
        let values = self
            .fields
            .iter()
            .map(|f| {
                (
                    f.key.clone(),
                    saved.get(&f.key).unwrap_or(&f.default).clone(),
                )
            })
            .collect();
        self.validate(&values, Action::Save)?;
        Ok(values)
    }

    pub fn validate(&self, values: &Values, action: Action) -> Result<()> {
        if values.len() != self.fields.len() {
            return Err(error("插件配置与清单不匹配"));
        }
        for (i, f) in self.fields.iter().enumerate() {
            let value = values.get(&f.key).ok_or_else(|| error("插件配置不完整"))?;
            if value.is_empty() && f.required && action != Action::Fetch(i) {
                return Err(error(format!("请填写{}", f.label)));
            }
            if !clean(value, 4096)
                || match f.kind {
                    Kind::Choice => !f.choices.contains(value),
                    Kind::Toggle => !matches!(value.as_str(), "true" | "false"),
                    Kind::Url => !value.is_empty() && !valid_url(value),
                    Kind::Secret => !value.bytes().all(|b| b.is_ascii_graphic()),
                    Kind::Text => false,
                }
            {
                return Err(error(format!("请检查{}的格式", f.label)));
            }
        }
        Ok(())
    }
}

fn valid_url(url: &str) -> bool {
    let Some((scheme, rest)) = url.split_once("://") else {
        return false;
    };
    let (addr, path) = rest.split_once('/').unwrap_or((rest, ""));
    let (host, port) = addr.split_once(':').unwrap_or((addr, "80"));
    !host.is_empty()
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-".contains(&b))
        && port.parse::<u16>().is_ok_and(|v| v != 0)
        && path
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._~/".contains(&b))
        && (scheme == "https"
            || scheme == "http"
                && matches!(
                    host.to_ascii_lowercase().as_str(),
                    "localhost" | "127.0.0.1"
                ))
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    Save,
    Test,
    Fetch(usize),
}

pub struct Editor {
    pub id: String,
    pub name: String,
    pub schema: Schema,
    pub values: Values,
    pub notice: String,
    pub failed: bool,
    pub revealed: Option<usize>,
    pub edited_while_busy: bool,
}

#[derive(Serialize, Deserialize)]
struct Saved {
    scope: String,
    values: Values,
}

fn location(id: &str) -> Result<(PathBuf, String)> {
    if !valid_id(id) {
        return Err(error("插件 ID 无效"));
    }
    let origin = if super::development() {
        "local"
    } else {
        "installed"
    };
    #[cfg(not(test))]
    let directory = Manager::directory()?;
    #[cfg(test)]
    let directory = {
        thread_local! {static DIR:tempfile::TempDir=tempfile::tempdir().unwrap();}
        DIR.with(|dir| dir.path().to_owned())
    };
    let path = directory
        .join("settings")
        .join(origin)
        .join(format!("{id}.dpapi"));
    Ok((
        path,
        format!("{}/{origin}/{id}", crate::settings::data_folder()),
    ))
}
pub(super) fn encode(values: &Values) -> Result<Vec<u8>> {
    let bytes = serde_json::to_vec(values).map_err(|_| error("无法编码插件配置"))?;
    if bytes.len() > 32768 {
        return Err(error("插件配置内容过长"));
    }
    Ok(bytes)
}

pub(crate) fn load(id: &str) -> Result<Option<Values>> {
    User::current()?.files(|| read_settings(id))
}

fn read_settings(id: &str) -> Result<Option<Values>> {
    let (path, scope) = location(id)?;
    if !path.try_exists()? {
        return Ok(None);
    }
    let encrypted = package::read(&path, 65536)?;
    let data = protect(&encrypted, false)?;
    let saved: Saved = serde_json::from_slice(&data).map_err(|_| error("插件配置损坏"))?;
    if saved.scope != scope {
        return Err(error("插件配置与当前渠道不匹配"));
    }
    Ok(Some(saved.values))
}

pub fn save(id: &str, values: Values) -> Result<()> {
    User::current()?.files(|| write_settings(id, values))
}

fn write_settings(id: &str, values: Values) -> Result<()> {
    let (path, scope) = location(id)?;
    encode(&values)?;
    let data =
        serde_json::to_vec(&Saved { scope, values }).map_err(|_| error("无法保存插件配置"))?;
    let encrypted = protect(&data, true)?;
    fs::create_dir_all(path.parent().unwrap())?;
    output::write_image(&path, &encrypted)?;
    Ok(())
}

impl Manager {
    pub(super) fn schema(&self, id: &str) -> Result<Schema> {
        let missing = || error("插件不支持配置");
        #[cfg(st_channel = "dev")]
        if let Some(local) = &self.local {
            return Schema::parse(
                local
                    .plugins
                    .get(id)
                    .and_then(|p| p.schema.as_deref())
                    .ok_or_else(missing)?,
            );
        }
        let value = self
            .installed
            .get(id)
            .and_then(|m| m.settings.as_ref())
            .ok_or_else(missing)?;
        Schema::parse(&serde_json::to_vec(value).map_err(error)?)
    }

    pub fn open_editor(&self, id: &str) -> Result<Outcome> {
        let schema = self.schema(id)?;
        let name = self.plugin_name(id)?;
        let loaded = load(id);
        let failed = loaded.is_err();
        let saved = loaded.unwrap_or_default().unwrap_or_default();
        let mut values = Values::new();
        for f in &schema.fields {
            let value = saved
                .get(&f.key)
                .filter(|v| match f.kind {
                    Kind::Choice => f.choices.contains(v),
                    Kind::Toggle => matches!(v.as_str(), "true" | "false"),
                    _ => true,
                })
                .unwrap_or(&f.default);
            values.insert(f.key.clone(), value.clone());
        }
        Ok(Outcome::Editor(Editor {
            id: id.into(),
            name,
            schema,
            values,
            revealed: None,
            edited_while_busy: false,
            failed,
            notice: if failed {
                "配置读取失败，请重新填写后保存".into()
            } else {
                String::new()
            },
        }))
    }

    pub fn check_settings(
        &self,
        id: &str,
        action: Action,
        values: Values,
        field: Option<String>,
    ) -> Result<Outcome> {
        use super::protocol::{self, Reply, Request};
        let schema = self.schema(id)?;
        schema.validate(&values, action)?;
        let request = match action {
            Action::Test if schema.test => Request::Test,
            Action::Fetch(i)
                if schema
                    .fields
                    .get(i)
                    .is_some_and(|f| f.fetch && field.as_ref() == Some(&f.key)) =>
            {
                Request::Options(&schema.fields[i].key)
            }
            _ => return Err(error("无效的配置操作")),
        };
        let raw = self.invoke(id, request.encode(&values)?)?;
        let options = match (action, protocol::parse(&raw)?) {
            (Action::Test, Reply::None) => vec![],
            (Action::Fetch(_), Reply::Options(list)) if valid_options(&list) => list,
            _ => return Err(error("插件响应格式错误")),
        };
        Ok(Outcome::Checked(action, options))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_unsafe_or_ambiguous_fields() {
        for fields in [
            r#"[]"#,
            r#"[{"key":"k","label":"K","kind":"secret","default":"plain"}]"#,
            r#"[{"key":"k","label":"X","kind":"text"},{"key":"k","label":"Y","kind":"text"}]"#,
            r#"[{"key":"k","label":"K","kind":"choice","choices":["A"],"default":"B"}]"#,
        ] {
            assert!(Schema::parse(format!(r#"{{"fields":{fields}}}"#).as_bytes()).is_err());
        }
        assert!(valid_url("https://example.com/v1"));
        assert!(valid_url("http://127.0.0.1:8080/v1"));
        assert!(!valid_url("http://localhost.example.com/v1"));
        assert!(!valid_url("https://user@example.com/v1?key=123"));
        assert!(!valid_url("http://localhost:0/"));
    }

    #[test]
    fn saved_settings_are_encrypted_and_bound_to_the_plugin() -> Result<()> {
        if crate::admin::elevated() {
            return Ok(());
        }
        let id = "st.demo";
        let values = Values::from([("token".into(), "synthetic-test-secret".into())]);
        save(id, values.clone())?;
        let (path, _) = location(id)?;
        let blob = fs::read(&path)?;
        assert!(!String::from_utf8_lossy(&blob).contains("synthetic-test-secret"));
        assert_eq!(load(id)?, Some(values));
        fs::copy(path, location("st.other")?.0)?;
        assert!(load("st.other").is_err());
        assert!(location("../bad").is_err());
        Ok(())
    }
}
