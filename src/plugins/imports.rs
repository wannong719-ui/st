//! Local packages are explicitly approved, never discovered by scanning loose EXEs.
//! They cannot enter the official catalog, updater, or signed elevation worker.
use super::*;
use crate::protection::protect;
use std::io::Cursor;
use windows::Win32::Foundation::HWND;

const APPROVAL_LIMIT: usize = 64 * 1024;
const LOCAL_LIMIT: usize = 256 * 1024 * 1024;
const MAX_ICON: usize = 256 * 1024;

#[derive(Clone, Debug)]
pub(crate) struct Inputs {
    pub icon: Option<std::sync::Arc<Vec<u8>>>,
    pub screenshot: bool,
    pub file: bool,
}

impl Inputs {
    pub(super) fn for_manifest(
        m: &Manifest,
        icon: Option<std::sync::Arc<Vec<u8>>>,
    ) -> Option<Self> {
        key(&m.id).map(|_| Self {
            icon,
            screenshot: m.capability == Capability::Translate
                || m.entrypoints.iter().any(|e| e == "screenshot"),
            file: m.capability == Capability::Translate
                || m.entrypoints.iter().any(|e| e == "image-file"),
        })
    }
}

fn valid_local_id(id: &str) -> bool {
    let part = |s: &str| {
        (1..=32).contains(&s.len())
            && s.as_bytes()[0].is_ascii_lowercase()
            && s.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    };
    id.split_once('.')
        .is_some_and(|(author, slug)| author != "st" && part(author) && part(slug))
}

// Use the approved digest in host-side IDs so stale commands, editor windows,
// saved credentials and enable switches cannot silently target different code.
pub(super) fn key(s: &str) -> Option<(&str, &str)> {
    let (id, hash) = s.split_once('@')?;
    (valid_local_id(id) && package::valid_digest(hash)).then_some((id, hash))
}

pub(super) fn title(m: &Manifest) -> String {
    if key(&m.id).is_some() {
        format!("{} · 本地", m.name)
    } else {
        m.name.clone()
    }
}

fn normal() -> Result<()> {
    if crate::admin::elevated() || development() {
        return Err(error("请以普通用户身份启动 ST 后使用本地扩展"));
    }
    Ok(())
}

fn clean(s: &str, max: usize) -> bool {
    !s.trim().is_empty()
        && s.chars().count() <= max
        && !s.chars().any(|c| {
            c.is_control() || matches!(c, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LocalManifest {
    capability: Option<Capability>,
    category: Option<Category>,
    permissions: Option<Vec<String>>,
    api_version: u32,
    id: String,
    name: String,
    description: String,
    version: Version,
    min_st_version: Version,
    platform: String,
    author: String,
    mode: String,
    input: String,
    output: String,
    entrypoints: Vec<String>,
    network: bool,
    settings: Option<serde_json::Value>,
    executable_sha256: String,
    homepage: Option<String>,
    icon: Option<String>,
    icon_sha256: Option<String>,
}

fn parse(raw: &[u8], digest: &str) -> Result<(Manifest, Option<String>)> {
    if raw.len() > 8192 || !package::valid_digest(digest) {
        return Err(error("本地扩展清单或摘要无效"));
    }
    let m: LocalManifest = serde_json::from_slice(raw)
        .map_err(|_| error("请检查 manifest.json，不能使用官方专属字段"))?;
    if !valid_local_id(&m.id) {
        return Err(error("本地扩展 ID 应为 author.name，st.* 仅供官方使用"));
    }
    let cap = m
        .capability
        .ok_or_else(|| error("旧版扩展清单缺少 capability，请向作者获取适用于 ST 0.8 的新版"))?;
    let category = m.category.unwrap_or(Category::Extension);
    let permissions = m.permissions.unwrap_or_default();
    if !clean(&m.name, 24)
        || !clean(&m.author, 48)
        || !clean(&m.description, 100)
        || m.homepage.as_ref().is_some_and(|url| {
            url.len() > 2048 || !url.starts_with("https://") || !configuration::valid_url(url)
        })
    {
        return Err(error("请检查 Windows x64 API v3 扩展能力、模式和入口"));
    }
    match (&m.icon, &m.icon_sha256) {
        (None, None) => (),
        (Some(name), Some(hash)) if name == "icon.png" && package::valid_digest(hash) => (),
        _ => return Err(error("本地扩展图标声明无效")),
    }
    let manifest = Manifest {
        api_version: m.api_version,
        id: format!("{}@{digest}", m.id),
        name: m.name,
        description: m.description,
        version: m.version,
        min_st_version: m.min_st_version,
        platform: m.platform,
        author: m.author,
        mode: m.mode,
        input: m.input,
        output: m.output,
        entrypoints: m.entrypoints,
        network: m.network,
        capability: cap,
        permissions,
        settings: m.settings,
        executable_sha256: m.executable_sha256,
        category: Some(category),
        icon: Some(match cap {
            Capability::Translate => Icon::Translate,
            Capability::Textpick => Icon::Textpick,
            Capability::Ocr => Icon::Ocr,
            _ => Icon::Extension,
        }),
        default_enabled: Some(false),
    };
    if let Some(schema) =
        package::validate_contract(&manifest, "请检查 Windows x64 API v3 扩展能力、模式和入口")?
        && manifest.network
        && schema.has_preview()
    {
        return Err(error("联网扩展不支持自动预览"));
    }
    if !package::compatible(&manifest) {
        return Err(error("此扩展需要更高版本的 ST"));
    }
    Ok((manifest, m.icon_sha256))
}

struct Checked {
    manifest: Manifest,
    raw: Vec<u8>,
    exe: Vec<u8>,
    icon: Option<Vec<u8>>,
}
fn inspect(bytes: &[u8], digest: &str) -> Result<Checked> {
    use zip::CompressionMethod::{Deflated, Stored};
    let invalid = || error("扩展包应仅含 manifest.json、plugin.exe 和可选的 icon.png");
    if !(22..=LOCAL_LIMIT).contains(&bytes.len()) {
        return Err(invalid());
    }
    // Check the directory count before allocating an index. Comparing it
    // again afterwards also rejects duplicate names merged by the ZIP reader.
    let end = &bytes[bytes.len() - 22..];
    let count = u16::from_le_bytes([end[10], end[11]]) as usize;
    if !end.starts_with(b"PK\x05\x06") || !(2..=3).contains(&count) || end[8..10] != end[10..12] {
        return Err(invalid());
    }
    let mut input = Cursor::new(bytes);
    let mut zip = package::archive(&mut input).map_err(|_| invalid())?;
    if count != zip.len() || zip.offset() != 0 {
        return Err(invalid());
    }
    for i in 0..zip.len() {
        let f = zip.by_index(i).map_err(|_| invalid())?;
        if !matches!(f.name_raw(), b"manifest.json" | b"plugin.exe" | b"icon.png")
            || !f.is_file()
            || f.is_symlink()
            || f.encrypted()
            || !matches!(f.compression(), Stored | Deflated)
            || f.unix_mode()
                .is_some_and(|mode| !matches!(mode & 0o170000, 0 | 0o100000))
        {
            return Err(invalid());
        }
    }
    let raw = package::entry(&mut zip, "manifest.json", 8192)?;
    let (manifest, icon) = parse(&raw, digest)?;
    if zip.len() != 2 + usize::from(icon.is_some()) {
        return Err(invalid());
    }
    let icon = if let Some(hash) = icon {
        let bytes = package::entry(&mut zip, "icon.png", MAX_ICON)?;
        let bad = || error("扩展图标须为 16 至 256 像素的正方形静态 PNG");
        if package::digest(&bytes)? != hash {
            return Err(bad());
        }
        let mut source = Cursor::new(bytes.as_slice());
        let decoder =
            image::codecs::png::PngDecoder::new(&mut source as &mut dyn output::ImageSource)
                .map_err(|_| bad())?;
        let (w, h) = image::ImageDecoder::dimensions(&decoder);
        if w != h || !(16..=256).contains(&w) || decoder.is_apng().map_err(|_| bad())? {
            return Err(bad());
        }
        let rgba = image::DynamicImage::from_decoder(decoder)
            .map_err(|_| bad())?
            .into_rgba8();
        // Cache only a bounded, premultiplied BGRA thumbnail in the protected receipt.
        let mut out = Vec::with_capacity(4096);
        for y in 0..32 {
            for x in 0..32 {
                let [r, g, b, a] = rgba.get_pixel((2 * x + 1) * w / 64, (2 * y + 1) * h / 64).0;
                for c in [b, g, r] {
                    out.push(((c as u16 * a as u16 + 127) / 255) as u8);
                }
                out.push(a);
            }
        }
        Some(out)
    } else {
        None
    };
    let exe = package::entry(&mut zip, "plugin.exe", LOCAL_LIMIT)?;
    package::check_program(&exe)?;
    if package::digest(&exe)? != manifest.executable_sha256 {
        return Err(error("本地扩展程序与清单中的摘要不一致"));
    }
    Ok(Checked {
        manifest,
        raw,
        exe,
        icon,
    })
}

#[derive(serde::Serialize, Deserialize)]
struct Approval {
    icon: Option<Vec<u8>>,
    channel: String,
    digest: String,
    manifest: String,
}

fn receipt(dir: &Path, id: &str) -> PathBuf {
    dir.join("imported").join(format!("pkg-{id}.approval"))
}
fn archive(dir: &Path, digest: &str) -> PathBuf {
    dir.join("imported").join(format!("{digest}.stplugin"))
}

fn authorization(dir: &Path, id: &str) -> Result<Approval> {
    let sealed = package::read(&receipt(dir, id), APPROVAL_LIMIT)?;
    let a: Approval = serde_json::from_slice(&protect(&sealed, false)?).map_err(error)?;
    if a.channel != crate::settings::data_folder() || !package::valid_digest(&a.digest) {
        return Err(error("本地扩展授权与当前应用不匹配"));
    }
    Ok(a)
}
fn approved_manifest(a: &Approval, id: &str) -> Result<Manifest> {
    let (m, _) = parse(a.manifest.as_bytes(), &a.digest)?;
    if key(&m.id).map(|k| k.0) != Some(id) {
        return Err(error("扩展授权 ID 不一致"));
    }
    Ok(m)
}
fn approved(dir: &Path, id: &str) -> Result<Manifest> {
    approved_manifest(&authorization(dir, id)?, id)
}
fn old_import(a: &Approval, id: &str) -> Option<(String, Version, String)> {
    let old: LocalManifest = serde_json::from_slice(a.manifest.as_bytes()).ok()?;
    (old.id == id && old.capability.is_none() && clean(&old.name, 24))
        .then(|| (format!("{id}@{}", a.digest), old.version, old.name))
}

pub(super) fn restore(dir: &Path, manager: &mut Manager) -> Result<()> {
    let root = dir.join("imported");
    if !root.is_dir() {
        return Ok(());
    }
    for file in fs::read_dir(root)?.flatten() {
        let name = file.file_name();
        if let Some(id) = name
            .to_str()
            .and_then(|s| s.strip_prefix("pkg-")?.strip_suffix(".approval"))
            && valid_local_id(id)
            && let Ok(a) = authorization(dir, id)
        {
            if let Ok(m) = approved_manifest(&a, id) {
                if let Some(icon) = a.icon.filter(|i| i.len() == 4096) {
                    manager.icons.insert(m.id.clone(), icon.into());
                }
                manager.installed.insert(m.id.clone(), m);
            } else if let Some(old) = old_import(&a, id) {
                manager.old_imports.insert(id.into(), old);
            }
        }
    }
    Ok(())
}

pub(crate) struct Candidate {
    icon: Option<Vec<u8>>,
    bytes: Vec<u8>,
    raw: Vec<u8>,
    manifest: Manifest,
    previous: Option<(String, Version)>,
    source: PathBuf,
}

impl Candidate {
    pub(crate) fn confirm(&self, owner: HWND) -> bool {
        let m = &self.manifest;
        let (id, digest) = key(&m.id).unwrap();
        let input = match m.input.as_str() {
            "text" => "文字",
            "region" => "屏幕选区",
            _ => "图片",
        };
        let output = match m.output.as_str() {
            "text" => "文字",
            "file" => "独立窗口和文件",
            _ => "图片",
        };
        let net = if m.network {
            "会联网（作者声明）"
        } else {
            "不联网（作者声明）"
        };
        let role = match m.capability {
            Capability::Ocr => "识别引擎",
            Capability::Textpick => "截图取词",
            Capability::Translate => "翻译与输入替换",
            Capability::Interactive => "屏幕采集、独立窗口和保存文件",
            Capability::Watermark => "水印处理与提取",
            Capability::Image => "图片处理",
            Capability::Text => "文字处理",
        };
        let change = match &self.previous {
            Some((old, version)) => {
                let (_, hash) = key(old).unwrap();
                format!(
                    "将替换 v{version}，请重新启用并配置。\r\n原 SHA-256\r\n{}\r\n{}",
                    &hash[..32],
                    &hash[32..]
                )
            }
            None => "首次导入，默认停用".into(),
        };
        let message = format!(
            "第三方 · 作者未验证。仅导入你信任的扩展。\r\n运行时拥有普通用户权限，可访问文件、剪贴板和网络。无系统沙箱。\r\n\r\n{}  v{}   ·   {}\r\nID  {id}\r\n{}\r\n{role}  ·  {input} → {output}    ·    {net}\r\n{change}\r\n文件  {}\r\nSHA-256\r\n{}\r\n{}",
            m.name,
            m.version,
            m.author,
            m.description,
            self.source.display(),
            &digest[..32],
            &digest[32..]
        );
        crate::popup::dialog::confirm(owner, "导入本地扩展？", &message, "确认导入", true)
    }
}

impl Manager {
    pub(crate) fn new_local_id(&self, previous: &Self) -> Option<&str> {
        self.installed
            .keys()
            .find(|k| key(k).is_some() && !previous.installed.contains_key(*k))
            .and_then(|k| key(k))
            .map(|k| k.0)
    }
    pub(super) fn imported(&self, id: &str) -> Option<&Manifest> {
        self.installed
            .values()
            .find(|m| key(&m.id).is_some_and(|(i, _)| i == id))
    }

    pub(crate) fn prepare_import(&self, path: PathBuf) -> Result<Outcome> {
        normal()?;
        if !path
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("stplugin"))
            || !path.is_file()
        {
            return Err(error("请选择 .stplugin 文件"));
        }
        let bytes = package::read(&path, LOCAL_LIMIT)?;
        let digest = package::digest(&bytes)?;
        let Checked {
            manifest,
            raw,
            icon,
            ..
        } = inspect(&bytes, &digest)?;
        let (id, _) = key(&manifest.id).unwrap();
        let previous = if let Some(old) = self.imported(id) {
            if old.id == manifest.id {
                return Err(error("此版本已导入，无需重复安装"));
            }
            if old.version >= manifest.version {
                return Err(error("同一 ID 只允许导入更高版本，不能覆盖同版本或降级"));
            }
            Some((old.id.clone(), old.version.clone()))
        } else if let Some((key, version, _)) = self.old_imports.get(id) {
            if manifest.version <= *version {
                return Err(error("请导入版本号更高的新版扩展"));
            }
            Some((key.clone(), version.clone()))
        } else {
            None
        };
        Ok(Outcome::Import(Box::new(Candidate {
            bytes,
            icon,
            raw,
            manifest,
            previous,
            source: path,
        })))
    }

    pub(crate) fn import(mut self, c: Box<Candidate>) -> Result<Outcome> {
        normal()?;
        let dir = Self::directory()?;
        let (id, hash) = key(&c.manifest.id).unwrap();
        let old = self.imported(id).cloned();
        let path = receipt(&dir, id);
        let legacy = self.old_imports.get(id);
        let prior = old.as_ref().map(|m| &m.id).or_else(|| legacy.map(|x| &x.0));
        if path.try_exists()? != prior.is_some()
            || old.as_ref().is_some_and(|m| {
                approved(&dir, id).as_ref().ok() != Some(m) || m.version >= c.manifest.version
            })
            || legacy.is_some_and(|value| {
                authorization(&dir, id)
                    .ok()
                    .and_then(|a| old_import(&a, id))
                    .as_ref()
                    != Some(value)
            })
            || prior != c.previous.as_ref().map(|(id, _)| id)
        {
            return Err(error("本地扩展已变化，请重新选择文件"));
        }
        let approval = Approval {
            icon: c.icon,
            channel: crate::settings::data_folder().into(),
            digest: hash.into(),
            manifest: String::from_utf8(c.raw).map_err(error)?,
        };
        let sealed = protect(&serde_json::to_vec(&approval).map_err(error)?, true)?;
        fs::create_dir_all(dir.join("imported"))?;
        let package = archive(&dir, hash);
        output::write_image(&package, &c.bytes)?;
        if let Err(e) = output::write_image(&path, &sealed) {
            let _ = fs::remove_file(package);
            return Err(e.into());
        }
        if let Some((old, _)) = c.previous {
            self.installed.remove(&old);
            self.icons.remove(&old);
            self.old_imports.remove(id);
            let _ = fs::remove_file(archive(&dir, key(&old).unwrap().1));
        }
        if let Some(icon) = approval.icon {
            self.icons.insert(c.manifest.id.clone(), icon.into());
        }
        if c.manifest.capability == Capability::Ocr {
            let msg = format!("已导入 {}，请在图文识别中选择此引擎", c.manifest.name);
            self.installed.insert(c.manifest.id.clone(), c.manifest);
            return Ok(Outcome::Updated(self, msg));
        }
        let msg = format!("已导入 {}，确认信任后打开右侧开关即可启用", c.manifest.name);
        self.installed.insert(c.manifest.id.clone(), c.manifest);
        Ok(Outcome::Updated(self, msg))
    }

    pub(crate) fn text_extensions(&self, settings: &Settings) -> Vec<(String, String)> {
        self.installed
            .values()
            .filter(|m| {
                key(&m.id).is_some()
                    && m.capability == Capability::Text
                    && self.enabled(&m.id, settings)
            })
            .map(|m| (m.id.clone(), title(m)))
            .collect()
    }

    pub(crate) fn run_text(&self, id: &str, text: &str) -> Result<Outcome> {
        if !self
            .installed
            .get(id)
            .is_some_and(|m| key(&m.id).is_some() && m.capability == Capability::Text)
            || text.trim().is_empty()
        {
            return Err(error("请选择有效文字和文字扩展"));
        }
        let values = if self.configurable(id) {
            self.schema(id)?
                .prepare(&configuration::load(id)?.unwrap_or_default())?
        } else {
            configuration::Values::new()
        };
        let result = self.invoke(id, Request::Text(text, Translation::Read).encode(&values)?)?;
        Ok(Outcome::Text(
            self.plugin_name(id)?,
            runtime::text(&result)?,
        ))
    }
}

pub(super) fn remove(dir: &Path, m: &Manifest) -> Result<()> {
    normal()?;
    let (id, hash) = key(&m.id).unwrap();
    if approved(dir, id)? != *m {
        return Err(error("本地扩展已变化，请重启 ST"));
    }
    fs::remove_file(receipt(dir, id))?;
    let _ = fs::remove_file(archive(dir, hash));
    Ok(())
}

pub(super) fn snapshot(expected: &Manifest) -> Result<Vec<u8>> {
    normal()?;
    let dir = Manager::directory()?;
    let (id, hash) = key(&expected.id).unwrap();
    let bytes = package::read(&archive(&dir, hash), LOCAL_LIMIT)?;
    if package::digest(&bytes)? != hash || approved(&dir, id)? != *expected {
        return Err(error("本地扩展已变更或卸载，请重新导入可信版本"));
    }
    Ok(bytes)
}

pub(super) fn executable(bytes: &[u8], expected: &Manifest) -> Result<Vec<u8>> {
    let (_, hash) = key(&expected.id).unwrap();
    let Checked {
        manifest: m, exe, ..
    } = inspect(bytes, hash)?;
    if m != *expected {
        return Err(error("本地扩展清单不匹配"));
    }
    Ok(exe)
}

pub(super) fn command(expected: &Manifest) -> Result<(std::process::Command, tempfile::TempDir)> {
    runtime::temporary_command(executable(&snapshot(expected)?, expected)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::Write;

    fn sample() -> serde_json::Value {
        json!({
            "api_version":3,"capability":"image","id":"demo.test","name":"测试","description":"测试单次任务",
            "version":"1.0.0","author":"Demo","min_st_version":"0.6.0",
            "platform":"windows-x86_64","mode":"once","input":"image","output":"text",
            "entrypoints":["screenshot"],"network":false,"executable_sha256":"0".repeat(64)
        })
    }

    fn bundle(raw: &[u8], exe: &[u8], extra: Option<&str>) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let opts = zip::write::SimpleFileOptions::default();
        for (name, bytes) in [("manifest.json", raw), ("plugin.exe", exe)] {
            zip.start_file(name, opts).unwrap();
            zip.write_all(bytes).unwrap();
        }
        if let Some(name) = extra {
            zip.start_file(name, opts).unwrap();
            zip.write_all(b"bad").unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    #[test]
    fn local_manifest_restricts_identity_privileges_and_entrypoints() {
        let check = |m: serde_json::Value| parse(&serde_json::to_vec(&m).unwrap(), &"a".repeat(64));
        assert!(check(sample()).is_ok());
        for patch in [
            json!({"id":"st.qrcode"}),
            json!({"id":"../demo.test"}),
            json!({"id":"demo.test@abc"}),
            json!({"id":"Demo.tool"}),
            json!({"api_version":2}),
            json!({"mode":"interactive"}),
            json!({"category":"ocr"}),
            json!({"default_enabled":true}),
            json!({"permissions":["screen_capture"]}),
            json!({"capability":null}),
            json!({"output":"url"}),
            json!({"min_st_version":"999.0.0"}),
            json!({"entrypoints":["history"]}),
            json!({"entrypoints":["screenshot","screenshot"]}),
            json!({"entrypoints":["text-result"]}),
            json!({"name":"a\nb"}),
            json!({"capability":"translate"}),
            json!({"icon":"other.png"}),
            json!({"executable_sha256":"invalid"}),
        ] {
            let mut m = sample();
            m.as_object_mut()
                .unwrap()
                .extend(patch.as_object().unwrap().clone());
            assert!(check(m).is_err(), "{patch}");
        }
    }

    #[test]
    fn local_icon_and_legacy_declarations_are_checked() -> Result<()> {
        let mut m = sample();
        m.as_object_mut().unwrap().remove("capability");
        let raw = serde_json::to_vec(&m).unwrap();
        assert!(
            parse(&raw, &"d".repeat(64))
                .err()
                .unwrap()
                .message()
                .contains("新版")
        );
        let mut icon = Cursor::new(vec![]);
        image::RgbaImage::from_pixel(16, 16, image::Rgba([255, 0, 0, 128]))
            .write_to(&mut icon, image::ImageFormat::Png)
            .unwrap();
        let bytes = icon.into_inner();
        let exe = fs::read(std::env::current_exe()?)?;
        let mut m = sample();
        m["executable_sha256"] = json!(package::digest(&exe)?);
        m["icon"] = json!("icon.png");
        m["icon_sha256"] = json!(package::digest(&bytes)?);
        let raw = serde_json::to_vec(&m).unwrap();
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        for (name, item) in [
            ("manifest.json", raw),
            ("icon.png", bytes),
            ("plugin.exe", exe),
        ] {
            zip.start_file(name, opts).unwrap();
            zip.write_all(&item)?;
        }
        let file = zip.finish().unwrap().into_inner();
        let icon = inspect(&file, &package::digest(&file)?)?.icon.unwrap();
        assert_eq!(icon.len(), 4096);
        assert_eq!(icon[..4], [0, 0, 128, 128]);
        Ok(())
    }

    #[test]
    fn package_whitelist_and_signed_store_are_independent() -> Result<()> {
        let mut m = sample();
        let exe = fs::read(std::env::current_exe()?)?;
        m["executable_sha256"] = json!(package::digest(&exe)?);
        let raw = serde_json::to_vec(&m).unwrap();
        let bytes = bundle(&raw, &exe, None);
        let hash = package::digest(&bytes)?;
        assert!(inspect(&bytes, &hash).is_ok());
        assert!(package::inspect(&bytes, None).is_err());
        for extra in ["signature.sig", "../file", "other", "icon.png"] {
            assert!(inspect(&bundle(&raw, b"bad", Some(extra)), &hash).is_err());
        }
        let mut wrong = exe;
        wrong[3] ^= 1;
        assert!(inspect(&bundle(&raw, &wrong, None), &hash).is_err());
        let temp = tempfile::tempdir()?;
        fs::write(temp.path().join("demo.test.stplugin"), &bytes)?;
        fs::create_dir(temp.path().join("imported"))?;
        fs::write(archive(temp.path(), &hash), bytes)?;
        assert!(Manager::at(temp.path())?.installed.is_empty());
        Ok(())
    }

    #[test]
    #[ignore = "run plugin-kit/Test-LocalExtensions.ps1 with the three trusted example binaries"]
    fn local_examples_lifecycle() -> Result<()> {
        let examples = PathBuf::from(std::env::var_os("ST_LOCAL_EXAMPLES").unwrap());
        let temp = tempfile::tempdir()?;
        crate::data::preview_install(temp.path().to_owned());
        let dir = Manager::directory()?;
        let mut settings = Settings::default();
        // Recreate a pre-0.8 receipt, including the absence of an icon and capability.
        let old_id = "example.hello-world";
        let mut old = sample();
        old["id"] = json!(old_id);
        old.as_object_mut().unwrap().remove("capability");
        let digest = "d".repeat(64);
        let old_key = format!("{old_id}@{digest}");
        let receipt_data = json!({"manifest":old.to_string(),"digest":digest,"channel":crate::settings::data_folder()});
        fs::create_dir_all(dir.join("imported"))?;
        fs::write(
            receipt(&dir, old_id),
            protect(&serde_json::to_vec(&receipt_data).unwrap(), true)?,
        )?;
        fs::write(archive(&dir, &digest), b"old archive")?;
        configuration::save(
            &old_key,
            configuration::Values::from([("secret".into(), "old".into())]),
        )?;
        settings.bind(&old_key, true, "Ctrl+F11".into());
        settings.plugins.entry(old_key.clone()).or_default().enabled = true;
        let mut manager = Manager::at(&dir)?;
        assert!(
            manager
                .migration_notice(Category::Extension)
                .unwrap()
                .contains("新版")
        );
        assert!(manager.installed.is_empty());
        assert!(manager.run_text(&old_key, "ST").is_err());
        for name in ["hello-world", "image-to-text", "image-to-image"] {
            let source = examples.join(format!("example.{name}-1.1.0.stplugin"));
            let copy = temp.path().join("本地 测试.stplugin");
            fs::copy(&source, &copy)?;
            let Outcome::Import(c) = manager.prepare_import(copy.clone())? else {
                panic!()
            };
            fs::remove_file(copy)?;
            let id = c.manifest.id.clone();
            assert!(!manager.installed.contains_key(&id));
            assert!(!archive(&dir, key(&id).unwrap().1).exists());
            let Outcome::Updated(next, _) = manager.clone().import(c)? else {
                panic!()
            };
            settings = next.install_settings(&manager, &settings).unwrap();
            assert!(!next.enabled(&id, &settings));
            assert!(next.prepare_import(source).is_err());
            assert!(
                next.rows(&settings)
                    .iter()
                    .all(|r| r.local.is_some() && !r.update)
            );
            settings.plugins.get_mut(&id).unwrap().enabled = true;
            manager = Manager::at(&dir)?;
            assert!(manager.enabled(&id, &settings));
            println!("verified {name} default off, approval, reload, duplicate prevention");
        }
        settings.write()?;
        let settings = Settings::load()?;
        assert_eq!(manager.shortcuts(&settings).len(), 2);
        assert_eq!(manager.text_extensions(&settings).len(), 1);
        assert!(manager.updates(Category::Extension, false).is_empty());
        let hello = manager.imported("example.hello-world").unwrap().id.clone();
        assert!(!archive(&dir, &digest).exists());
        assert_eq!(settings.binding(&hello).global, "Ctrl+F11");
        assert!(configuration::load(&hello)?.is_none());
        assert_eq!(configuration::load(&old_key)?.unwrap()["secret"], "old");
        assert!(manager.migration_notice(Category::Extension).is_none());
        println!(
            "verified legacy receipt quarantine, replacement, data preservation and secret isolation"
        );
        let Outcome::Text(_, greeting) = manager.run_text(&hello, "ST")? else {
            panic!()
        };
        assert_eq!(greeting, "你好，ST");
        // A warm cache must never substitute for the protected import approval.
        let approval = receipt(&dir, key(&hello).unwrap().0);
        let saved = fs::read(&approval)?;
        fs::remove_file(&approval)?;
        assert!(manager.run_text(&hello, "ST").is_err());
        fs::write(&approval, saved)?;
        assert!(matches!(manager.run_text(&hello, "ST")?, Outcome::Text(_, s) if s == greeting));
        let frame = Frame {
            bounds: Default::default(),
            width: 2,
            height: 1,
            pixels: vec![0, 0, 255, 255, 255, 0, 0, 255],
        };
        let size = manager
            .imported("example.image-to-text")
            .unwrap()
            .id
            .clone();
        let Outcome::Text(_, dimensions) = manager.run(&size, &frame, Recognition::Windows)? else {
            panic!()
        };
        assert_eq!(dimensions, "2 × 1");
        let flip = manager
            .imported("example.image-to-image")
            .unwrap()
            .id
            .clone();
        let editor = manager.preview_editor(&flip)?.unwrap();
        configuration::save(&flip, editor.values)?;
        let Outcome::Image(_, out, _) = manager.run(&flip, &frame, Recognition::Windows)? else {
            panic!()
        };
        assert_eq!(out.pixels, [255, 0, 0, 255, 0, 0, 255, 255]);
        println!("verified text, image-to-text and image preview with settings");
        let mut s = settings.clone();
        s.automatic = vec![flip.clone(), size.clone()];
        assert!(manager.automatic_actions(&s).is_err());
        s.automatic.pop();
        assert_eq!(
            manager
                .apply_actions(&manager.automatic_actions(&s)?, &frame)?
                .pixels,
            out.pixels
        );
        s.plugins.get_mut(&flip).unwrap().enabled = false;
        assert!(manager.automatic_actions(&s)?.is_empty());
        let stored = archive(&dir, key(&flip).unwrap().1);
        let original = fs::read(&stored)?;
        let Checked { raw, exe, .. } = inspect(&original, key(&flip).unwrap().1)?;
        let mut m: serde_json::Value = serde_json::from_slice(&raw).unwrap();
        let path = temp.path().join("new.stplugin");
        m["description"] = json!("new description");
        fs::write(&path, bundle(&serde_json::to_vec(&m).unwrap(), &exe, None))?;
        assert!(manager.prepare_import(path.clone()).is_err());
        m["version"] = json!("1.2.0");
        fs::write(&path, bundle(&serde_json::to_vec(&m).unwrap(), &exe, None))?;
        let Outcome::Import(candidate) = manager.prepare_import(path)? else {
            panic!()
        };
        let new_id = candidate.manifest.id.clone();
        let Outcome::Updated(next, _) = manager.clone().import(candidate)? else {
            panic!()
        };
        let settings = next.install_settings(&manager, &settings).unwrap();
        assert!(!next.enabled(&new_id, &settings));
        assert!(configuration::load(&new_id)?.is_none());
        assert!(!stored.exists());
        assert!(manager.run(&flip, &frame, Recognition::Windows).is_err());
        assert!(
            next.prepare_import(examples.join("example.image-to-image-1.1.0.stplugin"))
                .is_err()
        );
        let stored = archive(&dir, key(&size).unwrap().1);
        fs::write(&stored, b"changed")?;
        assert!(next.run(&size, &frame, Recognition::Windows).is_err());
        let Outcome::Updated(next, _) = next.execute(Command::Remove(size))? else {
            panic!()
        };
        assert!(!stored.exists());
        assert_eq!(Manager::at(&dir)?.installed.len(), 2);
        assert_eq!(next.installed.len(), 2);
        println!(
            "verified version checks, changed package rejection, settings isolation and removal"
        );
        Ok(())
    }
    #[test]
    #[ignore = "run plugin-kit/Test-OpenExtensions.ps1 with offline examples"]
    fn independent_providers() -> Result<()> {
        use configuration::{Action, Values};
        let examples = PathBuf::from(std::env::var_os("ST_OPEN_EXAMPLES").unwrap());
        let temp = tempfile::tempdir()?;
        crate::data::preview_install(temp.path().to_owned());
        let dir = Manager::directory()?;
        let mut manager = Manager::default();
        let mut s = Settings::default();
        for cap in ["ocr", "textpick", "translate", "interactive", "watermark"] {
            let source = examples.join(format!("example.{cap}-1.0.0.stplugin"));
            let Outcome::Import(c) = manager.prepare_import(source)? else {
                panic!()
            };
            let id = c.manifest.id.clone();
            let Outcome::Updated(next, _) = manager.clone().import(c)? else {
                panic!()
            };
            s = next.install_settings(&manager, &s).unwrap();
            assert!(!next.enabled(&id, &s));
            assert_eq!(s.binding(&id), Default::default());
            s.plugins.get_mut(&id).unwrap().enabled = true;
            manager = Manager::at(&dir)?;
        }
        assert!(manager.installed.keys().all(|id| key(id).is_some()));
        let id = |slug: &str| {
            manager
                .imported(&format!("example.{slug}"))
                .unwrap()
                .id
                .clone()
        };
        let (ocr, pick, tr, session, mark) = (
            id("ocr"),
            id("textpick"),
            id("translate"),
            id("interactive"),
            id("watermark"),
        );
        s.ocr_engine = crate::settings::OcrEngine::plugin(&ocr);
        let engine = manager.recognition(&s);
        let frame = output::from_image(image::DynamicImage::ImageRgba8(
            image::RgbaImage::from_pixel(640, 400, image::Rgba([255; 4])),
        ))?;
        assert_eq!(engine.text(&manager, &frame)?.as_deref(), Some("ST"));
        for route in [engine.clone(), Recognition::Windows] {
            let reply = manager.text_layout(&pick, frame.clone(), route)?;
            assert_eq!(reply.lines[0][0].5, "ST");
        }
        println!("verified independent OCR and textpick coordinates");
        assert_eq!(manager.translator(&s), Some(tr.clone()));
        let Outcome::Editor(editor) = manager.open_editor(&tr)? else {
            panic!()
        };
        manager.check_settings(&tr, Action::Test, editor.values.clone(), None)?;
        let Outcome::Checked(_, options) = manager.check_settings(
            &tr,
            Action::Fetch(2),
            editor.values.clone(),
            Some("model".into()),
        )?
        else {
            panic!()
        };
        assert_eq!(options, ["offline"]);
        for (op, expected) in [
            (Translation::Read, "text ST"),
            (Translation::Input, "input ST"),
        ] {
            assert_eq!(
                manager.translate_text(&tr, &editor.values, "ST", op)?.text,
                expected
            );
        }
        let Outcome::Translation {
            text,
            detected_source,
        } = manager.translate_ocr(&tr, "ST", "自动检测".into(), "中文".into())?
        else {
            panic!()
        };
        assert_eq!(text, "演示");
        assert_eq!(detected_source.as_deref(), Some("英语"));
        assert!(matches!(manager.run(&tr,&frame,engine)?,Outcome::Text(_,text) if text=="ST"));
        println!("verified text, input, detect, test, options and screenshot translation");
        assert!(manager.automatic_actions(&s)?.is_empty());
        s.automatic.push(mark.clone());
        let painted = manager.apply_actions(&manager.automatic_actions(&s)?, &frame)?;
        assert_ne!(painted.pixels, frame.pixels);
        configuration::save(&mark, Values::from([("hidden".into(), "true".into())]))?;
        let hidden = manager.apply_actions(&manager.automatic_actions(&s)?, &frame)?;
        assert!(matches!(
            manager.extract_watermark(&mark, &hidden)?,
            Outcome::Image(..)
        ));
        assert!(frame.pixels.iter().all(|&p| p == 255));
        s.automatic.push(mark.clone());
        assert!(manager.automatic_actions(&s).is_err());
        s.automatic.clear();
        println!("verified opt-in, transparent layers, BGRA, extraction and original preservation");
        s.bind(&pick, false, "Ctrl+F6".into());
        s.bind(&session, false, "Ctrl+F6".into());
        assert!(manager.bindings(&s, false).is_err());
        s.plugins.get_mut(&pick).unwrap().enabled = false;
        assert_eq!(manager.bindings(&s, false)?.len(), 1);
        assert_eq!(s.binding(&pick).capture, "Ctrl+F6");
        crate::settings::Request::Binding {
            id: pick.clone(),
            global: false,
            value: "Ctrl+F6".into(),
            replace: Some(session.clone()),
        }
        .update(&mut s)?;
        s.plugins.get_mut(&pick).unwrap().enabled = true;
        assert_eq!(manager.bindings(&s, false)?[0].0, pick);
        assert!(s.binding(&session).capture.is_empty());
        assert!(!manager.can_bind(&s, &ocr, true));
        println!("verified conflicting keys, disable and transfer");
        let bounds = windows::Win32::Foundation::RECT {
            left: 0,
            top: 0,
            right: 640,
            bottom: 400,
        };
        for cancel in [false, true] {
            let control = interactive::Control::default();
            let signal = control.clone();
            let trigger = std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_secs(1));
                if cancel {
                    signal.cancel()
                } else {
                    signal.stop()
                }
            });
            manager.interact(&session, bounds, control.clone(), true)?;
            trigger.join().unwrap();
            assert_eq!(control.stopped(), !cancel);
        }
        println!("verified simulated interactive stop and cancel");
        Ok(())
    }
}
