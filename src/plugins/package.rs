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

// Use one ZIP reader for on-disk metadata and in-memory verified packages.
// Reading the directory must not require loading the entire OCR executable.
pub(super) trait Source: Read + Seek {}
impl<T: Read + Seek> Source for T {}
type Archive<'a> = zip::ZipArchive<&'a mut dyn Source>;

pub(super) fn archive(input: &mut dyn Source) -> zip::result::ZipResult<Archive<'_>> {
    zip::ZipArchive::new(input)
}

pub(super) fn entry(zip: &mut Archive<'_>, name: &str, limit: usize) -> Result<Vec<u8>> {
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

pub(super) fn validate_manifest(manifest: &Manifest) -> Result<()> {
    validate_info(
        &manifest.id,
        &manifest.name,
        &manifest.description,
        &manifest.version,
    )?;
    if manifest.author.trim().is_empty()
        || manifest.author.contains(char::is_control)
        || manifest.author.chars().count() > 48
        || manifest.description.trim().is_empty()
        || (manifest.mode == "interactive"
            && (manifest.category != Some(super::Category::Extension)
                || manifest.min_st_version < semver::Version::new(0, 7, 0)))
    {
        return Err(error(INCOMPATIBLE));
    }
    validate_contract(manifest, INCOMPATIBLE)?;
    Ok(())
}

const INCOMPATIBLE: &str = "插件与当前 ST 版本、系统架构或插件协议不兼容";

// Both sources implement the same protocol. Identity and installation policy
// are validated separately, before an extension is made available.
pub(super) fn validate_contract(
    manifest: &Manifest,
    message: &str,
) -> Result<Option<super::configuration::Schema>> {
    use super::Capability;
    if !valid_digest(&manifest.executable_sha256)
        || !manifest.version.pre.is_empty()
        || !manifest.version.build.is_empty()
        || !manifest.min_st_version.pre.is_empty()
        || !manifest.min_st_version.build.is_empty()
        || !cfg!(target_arch = "x86_64")
        || manifest.platform != "windows-x86_64"
        || manifest.api_version != 3
        || (manifest.capability == Capability::Interactive && manifest.network)
        || !manifest.capability.valid(
            manifest.profile().category,
            &manifest.mode,
            &manifest.input,
            &manifest.output,
            &manifest.permissions,
        )
        || !manifest.capability.entries(&manifest.entrypoints)
        || (manifest.capability == Capability::Translate && manifest.settings.is_none())
        || (manifest.capability == Capability::Ocr && manifest.settings.is_some())
    {
        return Err(error(message));
    }
    if let Some(value) = &manifest.settings {
        let schema = super::configuration::Schema::parse(
            &serde_json::to_vec(value).map_err(error)?,
            manifest.output == "image",
        )?;
        manifest.capability.schema(&schema)?;
        return Ok(Some(schema));
    }
    Ok(None)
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

fn signed_manifest(zip: &mut Archive<'_>) -> Result<Vec<u8>> {
    let raw = entry(zip, "manifest.json", 8192)?;
    verify(&raw, &entry(zip, "signature.sig", SIGNATURE_BYTES)?)?;
    Ok(raw)
}

fn current_manifest(raw: &[u8], count: usize, size: usize) -> Result<Manifest> {
    if count != 3 {
        return Err(error("插件包文件数量错误"));
    }
    let m: Manifest = serde_json::from_slice(raw).map_err(error)?;
    validate_manifest(&m)?;
    if !compatible(&m) {
        return Err(error("插件需要更高版本的 ST"));
    }
    if size > limit(&m.id) {
        return Err(error("插件包过大"));
    }
    Ok(m)
}

// Verify once even when the file turns out to be an obsolete package.
// Only a signed manifest with no capability field can supply migration data.
pub(super) enum Metadata {
    Current(Box<Manifest>),
    Legacy(Legacy),
}

pub(super) fn metadata(path: &Path) -> Result<Metadata> {
    let mut file = std::fs::File::open(path)?;
    let size = file.metadata()?.len();
    if size > MAX_MEDIUM as u64 {
        return Err(error("插件包过大"));
    }
    let mut zip = archive(&mut file).map_err(error)?;
    let raw = signed_manifest(&mut zip)?;
    match current_manifest(&raw, zip.len(), size as usize) {
        Ok(m) => Ok(Metadata::Current(Box::new(m))),
        Err(err) => {
            if let Ok(meta) = serde_json::from_slice::<serde_json::Value>(&raw)
                && meta.get("capability").is_none()
                && let Ok(old) = serde_json::from_slice::<Legacy>(&raw)
                && matches!(old.api_version, 1..=3)
            {
                return Ok(Metadata::Legacy(old));
            }
            Err(err)
        }
    }
}

pub(super) fn legacy(path: &Path, id: &str) -> Option<Legacy> {
    match metadata(path).ok()? {
        Metadata::Legacy(m) if m.id == id => Some(m),
        _ => None,
    }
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
    let mut input = Cursor::new(data);
    let (manifest, mut zip) = signed_archive(&mut input)?;
    if expected.is_some_and(|r| r.manifest != manifest) {
        return Err(error("插件元数据不匹配"));
    }
    let exe = executable(&mut zip, &manifest)?;
    Ok((manifest, exe))
}

pub(super) fn signed_archive<'a>(input: &'a mut Cursor<&[u8]>) -> Result<(Manifest, Archive<'a>)> {
    let size = input.get_ref().len();
    let mut zip = archive(input).map_err(error)?;
    let raw = signed_manifest(&mut zip)?;
    Ok((current_manifest(&raw, zip.len(), size)?, zip))
}

pub(super) fn executable(zip: &mut Archive<'_>, manifest: &Manifest) -> Result<Vec<u8>> {
    let limit = limit(&manifest.id);
    let exe = entry(zip, "plugin.exe", limit)?;
    if digest(&exe)? != manifest.executable_sha256 {
        return Err(error("插件程序校验失败"));
    }
    check_program(&exe)?;
    Ok(exe)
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
