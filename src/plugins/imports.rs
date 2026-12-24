//! Local packages are explicitly approved, never discovered by scanning loose EXEs.
//! They cannot enter the official catalog, updater, or signed elevation worker.
use super::*;
use crate::protection::protect;
use std::io::Cursor;
use windows::Win32::Foundation::HWND;

const APPROVAL_LIMIT: usize = 64 * 1024;
const MAX_ICON: usize = 256 * 1024;

#[derive(Clone, Debug)]
pub(crate) struct Inputs {
    pub screenshot: bool,
    pub file: bool,
}

impl Inputs {
    pub(super) fn for_manifest(m: &Manifest) -> Option<Self> {
        key(&m.id).map(|_| Self {
            screenshot: m.entrypoints.iter().any(|e| e == "screenshot"),
            file: m.entrypoints.iter().any(|e| e == "image-file"),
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
    if m.api_version != 3
        || m.mode != "once"
        || m.platform != "windows-x86_64"
        || !cfg!(target_arch = "x86_64")
        || !m.version.pre.is_empty()
        || !m.version.build.is_empty()
        || !m.min_st_version.pre.is_empty()
        || !m.min_st_version.build.is_empty()
        || !clean(&m.name, 24)
        || !clean(&m.author, 48)
        || !clean(&m.description, 100)
        || !package::valid_digest(&m.executable_sha256)
        || m.homepage.as_ref().is_some_and(|url| {
            url.len() > 2048 || !url.starts_with("https://") || !configuration::valid_url(url)
        })
    {
        return Err(error("仅支持符合 API v3 的 Windows x64 单次任务扩展"));
    }
    let entries = &m.entrypoints;
    let supported = match (m.input.as_str(), m.output.as_str()) {
        ("image", "text" | "image") => {
            entries.iter().all(|e| {
                matches!(
                    e.as_str(),
                    "screenshot" | "image-file" | "pin" | "history" | "hotkey"
                )
            }) && entries
                .iter()
                .any(|e| matches!(e.as_str(), "screenshot" | "image-file"))
        }
        ("text", "text") => entries == &["text-result"],
        _ => false,
    };
    if !supported
        || entries
            .iter()
            .collect::<std::collections::BTreeSet<_>>()
            .len()
            != entries.len()
    {
        return Err(error(
            "请使用截图或图片文件处理扩展，或文字结果页的文本处理扩展",
        ));
    }
    if let Some(value) = &m.settings {
        let schema = configuration::Schema::parse(
            &serde_json::to_vec(value).map_err(error)?,
            m.output == "image",
        )?;
        if m.network && schema.has_preview() {
            return Err(error("联网扩展不支持自动预览"));
        }
        if schema.test || schema.fields.iter().any(|f| f.fetch) {
            return Err(error("本地扩展不支持联网测试或动态获取选项"));
        }
    }
    match (&m.icon, &m.icon_sha256) {
        (None, None) => (),
        (Some(name), Some(hash)) if name == "icon.png" && package::valid_digest(hash) => (),
        _ => return Err(error("本地扩展图标声明无效")),
    }
    let manifest = Manifest {
        api_version: 3,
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
        permissions: Vec::new(),
        settings: m.settings,
        executable_sha256: m.executable_sha256,
        category: None,
        icon: None,
        default_enabled: Some(false),
    };
    if !package::compatible(&manifest) {
        return Err(error("此扩展需要更高版本的 ST"));
    }
    Ok((manifest, m.icon_sha256))
}

fn inspect(bytes: &[u8], digest: &str) -> Result<(Manifest, Vec<u8>, Vec<u8>)> {
    use zip::CompressionMethod::{Deflated, Stored};
    let invalid = || error("扩展包应仅含 manifest.json、plugin.exe 和可选的 icon.png");
    if !(22..=package::MAX_PACKAGE).contains(&bytes.len()) {
        return Err(invalid());
    }
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).map_err(|_| invalid())?;
    // zip indexes by name, which can otherwise hide duplicate entries.
    let end = &bytes[bytes.len() - 22..];
    if !end.starts_with(b"PK\x05\x06")
        || u16::from_le_bytes([end[10], end[11]]) as usize != zip.len()
        || !(2..=3).contains(&zip.len())
        || zip.offset() != 0
    {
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
    if let Some(hash) = icon {
        let bytes = package::entry(&mut zip, "icon.png", MAX_ICON)?;
        let bad = || error("扩展图标须为 16 至 256 像素的正方形静态 PNG");
        if package::digest(&bytes)? != hash {
            return Err(bad());
        }
        let decoder =
            image::codecs::png::PngDecoder::new(Cursor::new(&bytes)).map_err(|_| bad())?;
        let (w, h) = image::ImageDecoder::dimensions(&decoder);
        if w != h || !(16..=256).contains(&w) || decoder.is_apng().map_err(|_| bad())? {
            return Err(bad());
        }
        image::DynamicImage::from_decoder(decoder).map_err(|_| bad())?;
    }
    let exe = package::entry(&mut zip, "plugin.exe", package::MAX_PACKAGE)?;
    package::check_program(&exe)?;
    if package::digest(&exe)? != manifest.executable_sha256 {
        return Err(error("本地扩展程序与清单中的摘要不一致"));
    }
    Ok((manifest, raw, exe))
}

#[derive(serde::Serialize, Deserialize)]
struct Approval {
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

fn approved(dir: &Path, id: &str) -> Result<Manifest> {
    let sealed = package::read(&receipt(dir, id), APPROVAL_LIMIT)?;
    let a: Approval = serde_json::from_slice(&protect(&sealed, false)?).map_err(error)?;
    let (m, _) = parse(a.manifest.as_bytes(), &a.digest)?;
    if a.channel != crate::settings::data_folder() || key(&m.id).map(|k| k.0) != Some(id) {
        return Err(error("本地扩展授权与当前应用不匹配"));
    }
    Ok(m)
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
            && let Ok(m) = approved(dir, id)
        {
            manager.installed.insert(m.id.clone(), m);
        }
    }
    Ok(())
}

pub(crate) struct Candidate {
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
        let input = if m.input == "text" {
            "文字"
        } else {
            "图片"
        };
        let output = if m.output == "text" {
            "文字"
        } else {
            "图片"
        };
        let net = if m.network {
            "会联网，运行前会再次确认"
        } else {
            "不联网（作者声明）"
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
            "第三方 · 作者未验证。仅导入你信任的扩展。\r\n运行时拥有普通用户权限，可访问文件、剪贴板和网络。无系统沙箱。\r\n\r\n{}  v{}   ·   {}\r\nID  {id}\r\n{}\r\n输入与结果  {input} → {output}    ·    {net}\r\n{change}\r\n文件  {}\r\nSHA-256\r\n{}\r\n{}",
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
        let bytes = package::read(&path, package::MAX_PACKAGE)?;
        let digest = package::digest(&bytes)?;
        let (manifest, raw, _) = inspect(&bytes, &digest)?;
        let (id, _) = key(&manifest.id).unwrap();
        let previous = if let Some(old) = self.imported(id) {
            if old.id == manifest.id {
                return Err(error("此版本已导入，无需重复安装"));
            }
            if old.version >= manifest.version {
                return Err(error("同一 ID 只允许导入更高版本，不能覆盖同版本或降级"));
            }
            Some((old.id.clone(), old.version.clone()))
        } else {
            None
        };
        Ok(Outcome::Import(Box::new(Candidate {
            bytes,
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
        if path.try_exists()? != old.is_some()
            || old.as_ref().is_some_and(|m| {
                approved(&dir, id).as_ref().ok() != Some(m) || m.version >= c.manifest.version
            })
            || old.as_ref().map(|m| &m.id) != c.previous.as_ref().map(|(id, _)| id)
        {
            return Err(error("本地扩展已变化，请重新选择文件"));
        }
        let approval = Approval {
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
        if let Some(old) = old {
            self.installed.remove(&old.id);
            let _ = fs::remove_file(archive(&dir, key(&old.id).unwrap().1));
        }
        let msg = format!("已导入 {}，确认信任后打开右侧开关即可启用", c.manifest.name);
        self.installed.insert(c.manifest.id.clone(), c.manifest);
        Ok(Outcome::Updated(self, msg))
    }

    pub(crate) fn text_extensions(&self, settings: &Settings) -> Vec<(String, String)> {
        self.installed
            .values()
            .filter(|m| key(&m.id).is_some() && m.input == "text" && self.enabled(&m.id, settings))
            .map(|m| (m.id.clone(), title(m)))
            .collect()
    }

    pub(crate) fn run_text(&self, id: &str, text: &str) -> Result<Outcome> {
        if !self
            .installed
            .get(id)
            .is_some_and(|m| key(&m.id).is_some() && m.input == "text")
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

pub(super) fn invoke(expected: &Manifest, data: Vec<u8>) -> Result<Vec<u8>> {
    use windows::{
        Win32::UI::WindowsAndMessaging::*,
        core::{HSTRING, w},
    };
    normal()?;
    let dir = Manager::directory()?;
    let (id, hash) = key(&expected.id).unwrap();
    let bytes = package::read(&archive(&dir, hash), package::MAX_PACKAGE)?;
    if package::digest(&bytes)? != hash || approved(&dir, id)? != *expected {
        return Err(error("本地扩展已变更或卸载，请重新导入可信版本"));
    }
    let (m, _, exe) = inspect(&bytes, hash)?;
    if m != *expected {
        return Err(error("本地扩展清单不匹配"));
    }
    drop(bytes);
    if m.network {
        let input = if m.input == "text" {
            "文字"
        } else {
            "图片"
        };
        let text = format!(
            "将把本次{input}和该扩展的配置交给「{}」处理。\n作者声明会联网，数据可能发送到外部服务。是否继续？",
            m.name
        );
        if unsafe {
            MessageBoxW(
                None,
                &HSTRING::from(text),
                w!("ST · 本地扩展联网确认"),
                MB_OKCANCEL | MB_DEFBUTTON2 | MB_ICONWARNING,
            )
        } != IDOK
        {
            return Err(error("已取消本次调用"));
        }
    }
    let (command, _dir) = runtime::temporary_command(exe)?;
    runtime::invoke(&m.id, command, data, m.output == "image")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::Write;

    fn sample() -> serde_json::Value {
        json!({
            "api_version":3,"id":"demo.test","name":"测试","description":"测试单次任务",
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
            json!({"permissions":[]}),
            json!({"output":"url"}),
            json!({"min_st_version":"999.0.0"}),
            json!({"entrypoints":["history"]}),
            json!({"entrypoints":["screenshot","screenshot"]}),
            json!({"entrypoints":["text-result"]}),
            json!({"name":"a\nb"}),
            json!({"settings":{"fields":[{"kind":"text","key":"x","label":"X","fetch":true}]}}),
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
        let mut manager = Manager::default();
        let mut settings = Settings::default();
        for name in ["hello-world", "image-to-text", "image-to-image"] {
            let source = examples.join(format!("example.{name}-1.0.0.stplugin"));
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
        let Outcome::Text(_, greeting) = manager.run_text(&hello, "ST")? else {
            panic!()
        };
        assert_eq!(greeting, "你好，ST");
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
        let stored = archive(&dir, key(&flip).unwrap().1);
        let original = fs::read(&stored)?;
        let (_, raw, exe) = inspect(&original, key(&flip).unwrap().1)?;
        let mut m: serde_json::Value = serde_json::from_slice(&raw).unwrap();
        let path = temp.path().join("new.stplugin");
        m["description"] = json!("new description");
        fs::write(&path, bundle(&serde_json::to_vec(&m).unwrap(), &exe, None))?;
        assert!(manager.prepare_import(path.clone()).is_err());
        m["version"] = json!("1.1.0");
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
            next.prepare_import(examples.join("example.image-to-image-1.0.0.stplugin"))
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
}
