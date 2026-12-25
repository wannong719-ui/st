use super::{Manager, Outcome, User, error, package, valid_id};
use crate::{output, protection::protect};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fs, path::PathBuf};
use windows::core::Result;

pub const MAX_FIELDS: usize = 10;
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

#[derive(Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChoiceDisplay {
    #[default]
    Menu,
    Inline,
    Buttons,
    Dots(Vec<Vec<u8>>),
    Colors(Vec<String>),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Field {
    show_when: Option<Condition>,
    max_length: Option<usize>,
    integer_range: Option<[i32; 2]>,
    #[serde(default)]
    pub display: ChoiceDisplay,
    #[serde(default)]
    pub preview: bool,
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
struct Condition {
    field: String,
    equals: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Schema {
    variation: Option<Condition>,
    require_one: Option<Vec<String>>,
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
        && super::unique(list.iter().map(String::as_str).collect())
        && list.iter().all(|v| !v.trim().is_empty() && clean(v, 160))
}

impl Condition {
    fn valid(&self, fields: &[Field]) -> bool {
        fields.iter().any(|f| {
            f.key == self.field
                && match f.kind {
                    Kind::Choice => f.choices.contains(&self.equals),
                    Kind::Toggle => matches!(self.equals.as_str(), "true" | "false"),
                    _ => false,
                }
        })
    }
}

impl Field {
    pub fn visible(&self, values: &Values) -> bool {
        self.show_when
            .as_ref()
            .is_none_or(|rule| values.get(&rule.field) == Some(&rule.equals))
    }

    fn validate_text(&self, value: &str) -> Result<()> {
        if let Some(limit) = self.max_length
            && value.chars().count() > limit
        {
            return Err(error(format!("{}最多 {limit} 个字", self.label)));
        }
        if let Some([min, max]) = self.integer_range
            && !value.is_empty()
        {
            let digits = self
                .default
                .strip_prefix(['+', '-'])
                .unwrap_or(&self.default);
            let preset =
                !digits.bytes().all(|b| b.is_ascii_digit()) && self.choices.contains(&self.default);
            if !(preset && value == self.default
                || value.parse::<i32>().is_ok_and(|n| (min..=max).contains(&n)))
            {
                let alternative = if preset {
                    format!("{}或", self.default)
                } else {
                    String::new()
                };
                return Err(error(format!(
                    "{}请输入{alternative} {min} 至 {max} 的整数",
                    self.label
                )));
            }
        }
        Ok(())
    }

    pub fn rows(&self) -> usize {
        match (&self.display, self.choices.len()) {
            (ChoiceDisplay::Dots(_), 9) => 3,
            (ChoiceDisplay::Dots(_), 6..) => 2,
            _ => 1,
        }
    }

    fn valid_display(&self) -> bool {
        if matches!(self.display, ChoiceDisplay::Inline) {
            return self.kind == Kind::Toggle
                && self.show_when.is_none()
                && self.section.is_empty()
                && self.label.chars().count() <= 7;
        }
        let count = self.choices.len();
        if self.kind != Kind::Choice || count < 2 {
            return matches!(self.display, ChoiceDisplay::Menu);
        }
        let short = |n| self.choices.iter().all(|s| s.chars().count() <= n);
        match &self.display {
            ChoiceDisplay::Menu => true,
            ChoiceDisplay::Inline => false,
            ChoiceDisplay::Buttons => count <= 6 && short(usize::min(10, 30 / count)),
            ChoiceDisplay::Colors(colors) => {
                count <= 6
                    && short(3)
                    && colors.len() == count
                    && colors
                        .iter()
                        .all(|s| s.len() == 6 && s.bytes().all(|b| b.is_ascii_hexdigit()))
            }
            ChoiceDisplay::Dots(patterns) => {
                count <= 10
                    && short(4)
                    && patterns.len() == count
                    && patterns
                        .iter()
                        .all(|p| (1..=15).contains(&p.len()) && p.iter().all(|&v| v < 15))
            }
        }
    }
}

impl Schema {
    pub(super) fn parse(bytes: &[u8], image: bool) -> Result<Self> {
        let invalid = || error("插件配置声明无效");
        let schema: Self = serde_json::from_slice(bytes).map_err(|_| invalid())?;
        let inline: Vec<_> = schema
            .fields
            .iter()
            .enumerate()
            .filter(|(_, f)| matches!(f.display, ChoiceDisplay::Inline))
            .map(|(i, _)| i)
            .collect();
        if !(1..=10).contains(&schema.rows())
            || schema.fields.len() > MAX_FIELDS
            || inline.len() > 3
            || inline.windows(2).any(|p| p[0] + 1 != p[1])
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
        for (index, f) in schema.fields.iter().enumerate() {
            if schema.fields[..index]
                .iter()
                .any(|previous| previous.key == f.key)
                || !f.valid_display()
                || f.preview
                    && (!image
                        || schema.variation.is_some()
                        || f.fetch
                        || !matches!(f.kind, Kind::Toggle | Kind::Choice | Kind::Text))
                || f.show_when.as_ref().is_some_and(|rule| {
                    !matches!(f.kind, Kind::Choice | Kind::Text)
                        || !f.section.is_empty()
                        || !rule.valid(&schema.fields[..index])
                })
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
                || (f.max_length.is_some() || f.integer_range.is_some())
                    && (f.kind != Kind::Text
                        || f.fetch
                        || f.max_length.is_some_and(|n| !(1..=4096).contains(&n))
                        || f.integer_range.is_some_and(|[min, max]| min > max)
                        || f.validate_text(&f.default).is_err()
                        || f.choices.iter().any(|v| f.validate_text(v).is_err()))
                || !matches!(f.kind, Kind::Text | Kind::Choice) && !f.choices.is_empty()
                || f.fetch && f.kind != Kind::Text
                || f.kind == Kind::Text
                    && !f.choices.is_empty()
                    && (f.fetch || !valid_options(&f.choices))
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
        if let Some(group) = &schema.require_one
            && (group.len() < 2
                || group.len() > MAX_FIELDS
                || !super::unique(group.iter().map(String::as_str).collect())
                || group.iter().any(|key| {
                    !schema
                        .fields
                        .iter()
                        .any(|f| f.key == *key && f.kind == Kind::Toggle)
                }))
        {
            return Err(invalid());
        }
        if let Some(rule) = &schema.variation
            && (!image
                || schema
                    .fields
                    .iter()
                    .any(|field| field.key == "st_variation")
                || !rule.valid(&schema.fields)
                || !schema.fields.iter().any(|f| {
                    f.key == rule.field && f.kind == Kind::Choice && f.show_when.is_none()
                }))
        {
            return Err(invalid());
        }
        Ok(schema)
    }

    pub fn has_preview(&self) -> bool {
        self.fields.iter().any(|f| f.preview)
    }

    // Reserve space for conditional controls so switching a parent never shifts it.
    pub fn rows(&self) -> usize {
        let inline = self
            .fields
            .iter()
            .filter(|f| matches!(f.display, ChoiceDisplay::Inline))
            .count();
        self.fields.iter().map(Field::rows).sum::<usize>() - inline.saturating_sub(1)
    }

    // Conditions can only reference earlier fields. Hiding a parent hides its descendants.
    pub fn visible(&self, i: usize, values: &Values) -> bool {
        let f = &self.fields[i];
        f.visible(values)
            && f.show_when.as_ref().is_none_or(|rule| {
                self.fields[..i]
                    .iter()
                    .position(|parent| parent.key == rule.field)
                    .is_some_and(|j| self.visible(j, values))
            })
    }

    // A variation belongs to one preview. Never write it to the user's saved settings.
    pub(super) fn apply_variation(&self, values: &mut Values, index: u32) -> Option<u32> {
        let rule = self.variation.as_ref()?;
        if values.get(&rule.field) != Some(&rule.equals) {
            return None;
        }
        values.insert("st_variation".into(), index.to_string());
        Some(index)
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
            if self.visible(i, values) {
                if value.is_empty() && f.required && action != Action::Fetch(i) {
                    return Err(error(format!("请填写{}", f.label)));
                }
                f.validate_text(value)?;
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
        if let Some(group) = &self.require_one
            && !group.iter().any(|key| values[key] == "true")
        {
            let labels = self
                .fields
                .iter()
                .filter(|f| group.contains(&f.key))
                .map(|f| f.label.as_str())
                .collect::<Vec<_>>()
                .join("、");
            return Err(error(format!("请至少开启一项（{labels}）")));
        }
        Ok(())
    }
}

pub(super) fn valid_url(url: &str) -> bool {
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
    let imported = super::imports::key(id).is_some();
    if !valid_id(id) && !imported {
        return Err(error("插件 ID 无效"));
    }
    let origin = if imported {
        "imported"
    } else if super::development() {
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
    let path = directory.join("settings").join(origin).join(if imported {
        format!("pkg-{id}.dpapi")
    } else {
        format!("{id}.dpapi")
    });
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
    let mut values = saved.values;
    if id == super::WATERMARK {
        super::layers::migrate_defaults(&mut values);
    }
    Ok(Some(values))
}

pub fn save(id: &str, values: Values) -> Result<()> {
    User::current()?.files(|| write_settings(id, values))?;
    if id == super::WATERMARK {
        super::layers::invalidate();
    }
    Ok(())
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
                self.outputs_image(id),
            );
        }
        let value = self
            .installed
            .get(id)
            .and_then(|m| m.settings.as_ref())
            .ok_or_else(missing)?;
        Schema::parse(
            &serde_json::to_vec(value).map_err(error)?,
            self.outputs_image(id),
        )
    }

    pub fn preview_editor(&self, id: &str) -> Result<Option<Editor>> {
        let mut schema = self.schema(id)?;
        // An individual image cannot alter the automatic output policy.
        if self.is(id, super::Capability::Watermark)
            && let Some(field) = schema.fields.iter_mut().find(|f| f.key == "auto")
        {
            field.preview = false;
        }
        if !self.outputs_image(id) || !schema.has_preview() {
            return Ok(None);
        }
        self.editor(id, schema).map(Some)
    }

    pub fn open_editor(&self, id: &str) -> Result<Outcome> {
        self.editor(id, self.schema(id)?).map(Outcome::Editor)
    }

    fn editor(&self, id: &str, schema: Schema) -> Result<Editor> {
        let name = self.plugin_name(id)?;
        let loaded = load(id);
        let failed = loaded.is_err();
        let saved = loaded.unwrap_or_default().unwrap_or_default();
        let mut values = Values::new();
        for f in &schema.fields {
            let value = saved.get(&f.key).unwrap_or(&f.default);
            let valid = match f.kind {
                Kind::Choice => f.choices.contains(value),
                Kind::Toggle => matches!(value.as_str(), "true" | "false"),
                _ => true,
            };
            values.insert(
                f.key.clone(),
                if valid {
                    value.to_owned()
                } else {
                    f.default.clone()
                },
            );
        }
        Ok(Editor {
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
        })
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
            assert!(Schema::parse(format!(r#"{{"fields":{fields}}}"#).as_bytes(), false).is_err());
        }
        assert!(valid_url("https://example.com/v1"));
        assert!(valid_url("http://127.0.0.1:8080/v1"));
        assert!(!valid_url("http://localhost.example.com/v1"));
        assert!(!valid_url("https://user@example.com/v1?key=123"));
        assert!(!valid_url("http://localhost:0/"));
    }

    #[test]
    fn conditional_choices_use_saved_values_and_require_a_valid_parent() {
        let spec = r#"{"fields":[
            {"key":"mode","label":"Mode","kind":"choice","choices":["a","b"],"default":"a"},
            {"key":"size","label":"Size","kind":"choice","choices":["S","M"],"default":"M",
             "display":"buttons","show_when":{"field":"mode","equals":"b"}}
        ]}"#;
        let schema = Schema::parse(spec.as_bytes(), false).unwrap();
        assert!(matches!(schema.fields[0].display, ChoiceDisplay::Menu));
        let mut values = schema
            .prepare(&Values::from([("size".into(), "S".into())]))
            .unwrap();
        assert!(!schema.fields[1].visible(&values));
        values.insert("mode".into(), "b".into());
        assert!(schema.fields[1].visible(&values));
        assert_eq!(values["size"], "S");
        for invalid in [
            spec.replace(r#""field":"mode""#, r#""field":"size""#),
            spec.replace(r#""field":"mode""#, r#""field":"missing""#),
            spec.replace(r#""equals":"b""#, r#""equals":"missing""#),
            spec.replace(r#""show_when""#, r#""section":"Hidden","show_when""#),
        ] {
            assert!(Schema::parse(invalid.as_bytes(), false).is_err());
        }
    }

    #[test]
    fn form_rules_apply_to_arbitrary_fields_and_text_plugins() {
        let spec = r#"{"require_one":["clip","disk"],"fields":[
            {"key":"clip","label":"复制","kind":"toggle","display":"inline","default":"true"},
            {"key":"disk","label":"保存","kind":"toggle","display":"inline","default":"false"},
            {"key":"prefix","label":"前缀","kind":"text","max_length":2},
            {"key":"scale","label":"比例","kind":"text","integer_range":[1,4],
             "default":"原始","choices":["原始","1","4"],"show_when":{"field":"clip","equals":"true"}},
            {"key":"anchor","label":"对齐","kind":"choice","default":"中",
             "choices":["A","B","C","D","中","E","F","G","H"],
             "display":{"dots":[[0],[2],[4],[5],[7],[9],[10],[12],[14]]}}
        ]}"#;
        let schema = Schema::parse(spec.as_bytes(), false).unwrap();
        assert_eq!(schema.rows(), 6);
        let mut v = schema.prepare(&Values::new()).unwrap();
        v.insert("prefix".into(), "💡图".into());
        v.insert("scale".into(), "3".into());
        assert!(schema.validate(&v, Action::Save).is_ok());
        v.insert("prefix".into(), "过长了".into());
        assert!(schema.validate(&v, Action::Save).is_err());
        v.insert("prefix".into(), "".into());
        for invalid in ["0", "5", "1.5", "a"] {
            v.insert("scale".into(), invalid.into());
            assert!(schema.validate(&v, Action::Save).is_err());
        }
        v.insert("clip".into(), "false".into());
        assert!(schema.validate(&v, Action::Save).is_err());
        v.insert("disk".into(), "true".into());
        assert!(schema.validate(&v, Action::Save).is_ok());
        for invalid in [
            spec.replace(r#"["clip","disk"]"#, r#"["clip","clip"]"#),
            spec.replace(r#"["clip","disk"]"#, r#"["clip","scale"]"#),
            spec.replace(r#"["clip","disk"]"#, r#"["clip","unknown"]"#),
            spec.replace("[1,4]", "[4,1]"),
            spec.replace("[1,4]", "[1,3]"),
            spec.replace("原始", "4294967296"),
            spec.replace(r#""max_length":2"#, r#""max_length":0"#),
            spec.replace(
                r#""kind":"text","max_length""#,
                r#""kind":"secret","max_length""#,
            ),
        ] {
            assert!(Schema::parse(invalid.as_bytes(), false).is_err());
        }
    }

    #[test]
    fn choice_graphics_must_match_the_options() {
        let parse = |display: &str| {
            let spec = r#"{"fields":[{"key":"k","label":"K","kind":"choice","default":"a","choices":["a","b"],"display":DISPLAY}]}"#;
            Schema::parse(spec.replace("DISPLAY", display).as_bytes(), false)
        };
        assert!(parse(r#"{"colors":["ff0044","FFFFFF"]}"#).is_ok());
        assert!(parse(r#"{"dots":[[7],[0,14]]}"#).is_ok());
        for invalid in [
            r#"{"dots":[[7]]}"#,
            r#"{"dots":[[0],[15]]}"#,
            r#"{"dots":[[],[9]]}"#,
            r#"{"colors":["000000"]}"#,
            r#"{"colors":["000000","gggggg"]}"#,
        ] {
            assert!(parse(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn preview_fields_are_opt_in_and_limited_to_image_controls() {
        let text = r#"{"fields":[{"key":"prefix","label":"名称","kind":"text","preview":true}]}"#;
        assert!(Schema::parse(text.as_bytes(), true).unwrap().has_preview());
        assert!(Schema::parse(text.as_bytes(), false).is_err());
        for invalid in [
            text.replace("text", "secret"),
            text.replace("text", "url"),
            text.replace(r#""preview":true"#, r#""preview":true,"fetch":true"#),
        ] {
            assert!(Schema::parse(invalid.as_bytes(), true).is_err());
        }
        let plain = text.replace(r#","preview":true"#, "");
        assert!(!Schema::parse(plain.as_bytes(), true).unwrap().has_preview());
    }

    #[test]
    fn preview_variation_requires_a_declared_image_choice() {
        let schema = r#"{"variation":{"field":"mode","equals":"scatter"},"fields":[{"key":"mode","kind":"choice","label":"Mode","choices":["scatter","fixed"],"default":"fixed"}]}"#;
        assert!(Schema::parse(schema.as_bytes(), false).is_err());
        for invalid in [
            schema.replace("mode", "st_variation"),
            schema.replacen("scatter", "unknown", 1),
            schema.replacen("mode", "other", 1),
        ] {
            assert!(Schema::parse(invalid.as_bytes(), true).is_err());
        }
        let rule = Schema::parse(schema.as_bytes(), true).unwrap();
        let mut values = rule.prepare(&Values::new()).unwrap();
        assert_eq!(rule.apply_variation(&mut values, 2), None);
        assert!(!values.contains_key("st_variation"));
        values.insert("mode".into(), "scatter".into());
        assert_eq!(rule.apply_variation(&mut values, 2), Some(2));
        assert_eq!(values["st_variation"], "2");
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
