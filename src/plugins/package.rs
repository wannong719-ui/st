use super::{Manifest, Release, error, valid_id};
use std::{
    io::{Cursor, Read, Seek},
    path::Path,
};
use windows::core::Result;

pub const MAX_PACKAGE: usize = 64 * 1024 * 1024;
const MAX_MEDIUM: usize = 192 * 1024 * 1024;
pub const MAX_INDEX: usize = 256 * 1024;
pub(super) use crate::signature::{SIGNATURE_BYTES, digest};
const PUBLIC_KEY: &[u8] = include_bytes!("../../plugin-kit/publisher.blob");

// Only the signed Medium package embeds a detector and recognizer above 64 MiB.
pub(super) fn limit(id: &str) -> usize {
    if id == super::PADDLE_MEDIUM {
        MAX_MEDIUM
    } else {
        MAX_PACKAGE
    }
}

pub fn read(path: &Path, limit: usize) -> Result<Vec<u8>> {
    let file = std::fs::File::open(path)?;
    let size = file.metadata()?.len();
    bounded(file, size, limit)
}

fn bounded(input: impl Read, size: u64, limit: usize) -> Result<Vec<u8>> {
    if size > limit as u64 {
        return Err(error("文件超过大小限制"));
    }
    // Leave room to probe EOF (including the ZIP CRC check) without growing the buffer.
    let mut buf = Vec::with_capacity(size as usize + 1);
    input.take(size + 1).read_to_end(&mut buf)?;
    if buf.len() as u64 != size {
        return Err(error("文件大小与声明不符"));
    }
    Ok(buf)
}

pub(super) fn entry(
    zip: &mut zip::ZipArchive<impl Read + Seek>,
    name: &str,
    limit: usize,
) -> Result<Vec<u8>> {
    let file = zip.by_name(name).map_err(error)?;
    let size = file.size();
    bounded(file, size, limit)
}

pub fn verify(data: &[u8], signature: &[u8]) -> Result<()> {
    crate::signature::verify(PUBLIC_KEY, data, signature)
}

pub(super) fn validate_info(
    id: &str,
    name: &str,
    description: &str,
    version: &semver::Version,
) -> Result<()> {
    if !valid_id(id)
        || name.trim().is_empty()
        || name.chars().count() > 24
        || description.chars().count() > 100
        || name.contains(char::is_control)
        || description.contains(char::is_control)
        || !version.pre.is_empty()
        || !version.build.is_empty()
    {
        return Err(error("插件描述文件无效"));
    }
    Ok(())
}

pub(super) fn valid_digest(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
}

pub(super) fn compatible(m: &Manifest) -> bool {
    m.min_st_version <= semver::Version::parse(env!("CARGO_PKG_VERSION")).unwrap()
}

pub(super) fn valid_output(id: &str, category: super::Category, output: &str) -> bool {
    output == "text"
        || (output == "image"
            && category == super::Category::Extension
            && !matches!(
                id,
                "st.translate" | "st.textpick" | "st.qrcode" | super::PADDLE
            ))
}

pub(super) fn valid_contract(
    id: &str,
    category: super::Category,
    mode: &str,
    input: &str,
    output: &str,
    permissions: &[String],
) -> bool {
    if super::interactive::supports(id) {
        return mode == "interactive"
            && category == super::Category::Extension
            && input == "region"
            && output == "file"
            && permissions == ["screen_capture", "own_window", "save_file"];
    }
    mode == "once"
        && permissions.is_empty()
        && valid_output(id, category, output)
        && input
            == if id == "st.translate" {
                "text"
            } else {
                "image"
            }
}

pub(super) fn validate_manifest(manifest: &Manifest) -> Result<()> {
    validate_info(
        &manifest.id,
        &manifest.name,
        &manifest.description,
        &manifest.version,
    )?;
    if matches!(
        manifest.id.as_str(),
        super::PADDLE_TINY | super::PADDLE | super::PADDLE_MEDIUM
    ) && manifest.profile().category != super::Category::Ocr
    {
        return Err(error("识别引擎类别无效"));
    }
    let translation = manifest.id == "st.translate";
    if !valid_digest(&manifest.executable_sha256)
        || manifest.author.trim().is_empty()
        || manifest.author.contains(char::is_control)
        || manifest.author.chars().count() > 48
        || manifest.description.trim().is_empty()
        || !manifest.min_st_version.pre.is_empty()
        || !manifest.min_st_version.build.is_empty()
        || !cfg!(target_arch = "x86_64")
        || manifest.platform != "windows-x86_64"
        || manifest.api_version != 3
        || (manifest.mode == "interactive"
            && (manifest.category != Some(super::Category::Extension)
                || manifest.min_st_version < semver::Version::new(0, 7, 0)))
        || !valid_contract(
            &manifest.id,
            manifest.profile().category,
            &manifest.mode,
            &manifest.input,
            &manifest.output,
            &manifest.permissions,
        )
        || manifest.entrypoints
            != if translation {
                ["text-result"]
            } else {
                ["screenshot"]
            }
        || manifest.network != translation
        || (translation && manifest.settings.is_none())
        || (manifest.profile().category == super::Category::Ocr && manifest.settings.is_some())
    {
        return Err(error("插件与当前 ST 版本、系统架构或插件协议不兼容"));
    }
    if let Some(value) = &manifest.settings {
        let schema = super::configuration::Schema::parse(
            &serde_json::to_vec(value).map_err(error)?,
            manifest.output == "image",
        )?;
        super::interactive::check_settings(&manifest.id, &schema)?;
    }
    Ok(())
}

// Old packages supply signed identity and preferences only. Never load their code.
#[derive(Clone, PartialEq, serde::Deserialize)]
pub(super) struct Legacy {
    pub id: String,
    pub name: String,
    pub version: semver::Version,
    pub api_version: u32,
    pub category: Option<super::Category>,
    pub default_enabled: Option<bool>,
}

impl Legacy {
    pub fn category(&self) -> super::Category {
        self.category.unwrap_or(super::Category::Extension)
    }
}

pub(super) fn legacy(path: &Path, id: &str) -> Option<Legacy> {
    let read = || -> Result<Legacy> {
        let file = std::fs::File::open(path)?;
        if file.metadata()?.len() > MAX_PACKAGE as u64 {
            return Err(error("插件包过大"));
        }
        let mut zip = zip::ZipArchive::new(file).map_err(error)?;
        let raw = entry(&mut zip, "manifest.json", 8192)?;
        verify(&raw, &entry(&mut zip, "signature.sig", SIGNATURE_BYTES)?)?;
        serde_json::from_slice(&raw).map_err(error)
    };
    read()
        .ok()
        .filter(|m| m.id == id && matches!(m.api_version, 1 | 2))
}

// Opening ST only needs signed metadata. The executable is verified on install and every run.
pub fn metadata(path: &Path) -> Result<Manifest> {
    let file = std::fs::File::open(path)?;
    let size = file.metadata()?.len();
    if size > MAX_MEDIUM as u64 {
        return Err(error("插件包过大"));
    }
    let m = manifest(&mut zip::ZipArchive::new(file).map_err(error)?)?;
    if size > limit(&m.id) as u64 {
        return Err(error("插件包过大"));
    }
    Ok(m)
}

fn manifest(zip: &mut zip::ZipArchive<impl Read + Seek>) -> Result<Manifest> {
    if zip.len() != 3 {
        return Err(error("插件包文件数量错误"));
    }
    let raw = entry(zip, "manifest.json", 8192)?;
    let sig = entry(zip, "signature.sig", SIGNATURE_BYTES)?;
    verify(&raw, &sig)?;
    let entry: Manifest = serde_json::from_slice(&raw).map_err(error)?;
    validate_manifest(&entry)?;
    if !compatible(&entry) {
        return Err(error("插件需要更高版本的 ST"));
    }
    Ok(entry)
}

// Read only the three known ZIP entries. No archive path becomes a filesystem path.
pub fn inspect(data: &[u8], expected: Option<&Release>) -> Result<(Manifest, Vec<u8>)> {
    if data.len() > MAX_MEDIUM {
        return Err(error("插件包过大"));
    }
    if let Some(release) = expected
        && (release.size != data.len() || release.sha256 != digest(data)?)
    {
        return Err(error("下载的插件包与签名目录不一致"));
    }
    let mut zip = zip::ZipArchive::new(Cursor::new(data)).map_err(error)?;
    let manifest = manifest(&mut zip)?;
    if expected.is_some_and(|r| r.manifest != manifest) {
        return Err(error("插件元数据不匹配"));
    }
    let limit = limit(&manifest.id);
    if data.len() > limit {
        return Err(error("插件包过大"));
    }
    let exe = entry(&mut zip, "plugin.exe", limit)?;
    if digest(&exe)? != manifest.executable_sha256 {
        return Err(error("插件程序校验失败"));
    }
    check_program(&exe)?;
    Ok((manifest, exe))
}

pub(super) fn check_program(exe: &[u8]) -> Result<()> {
    let offset = exe
        .get(60..64)
        .map(|v| u32::from_le_bytes(v.try_into().unwrap()) as usize)
        .unwrap_or_default();
    if !exe.starts_with(b"MZ")
        || !exe
            .get(offset..)
            .is_some_and(|bytes| bytes.starts_with(b"PE\0\0\x64\x86"))
    {
        return Err(error("需要 Windows x64 可执行文件"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_only_complete_entries_within_limit() {
        assert_eq!(bounded(&b"abc"[..], 3, 3).unwrap(), b"abc");
        assert!(bounded(&b"ab"[..], 3, 3).is_err());
        assert!(bounded(&b"abcd"[..], 3, 3).is_err());
        assert!(bounded(std::io::empty(), u64::MAX, 3).is_err());
    }
}
