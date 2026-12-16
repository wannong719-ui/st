use super::{Manifest, Release, error, valid_id};
use std::{
    io::{Cursor, Read, Seek},
    path::Path,
};
use windows::{Win32::Security::Cryptography::*, core::Result};

pub const MAX_PACKAGE: usize = 64 * 1024 * 1024;
pub const MAX_INDEX: usize = 256 * 1024;
pub const SIGNATURE_BYTES: usize = 384;
const PUBLIC_KEY: &[u8] = include_bytes!("../../plugin-kit/publisher.blob");

pub fn read(path: &Path, limit: usize) -> Result<Vec<u8>> {
    bounded(std::fs::File::open(path)?, limit)
}

fn bounded(input: impl Read, limit: usize) -> Result<Vec<u8>> {
    let mut buf = Vec::new();
    input.take(limit as u64 + 1).read_to_end(&mut buf)?;
    if buf.len() > limit {
        return Err(error("文件超过大小限制"));
    }
    Ok(buf)
}

fn hash(data: &[u8]) -> Result<[u8; 32]> {
    let mut out = [0; 32];
    unsafe {
        BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, data, &mut out).ok()?;
    }
    Ok(out)
}
pub fn digest(data: &[u8]) -> Result<String> {
    Ok(hash(data)?.iter().map(|b| format!("{b:02x}")).collect())
}

pub fn verify(data: &[u8], signature: &[u8]) -> Result<()> {
    if signature.len() != SIGNATURE_BYTES {
        return Err(error("插件签名长度无效"));
    }
    let hash = hash(data)?;
    let padding = BCRYPT_PKCS1_PADDING_INFO {
        pszAlgId: BCRYPT_SHA256_ALGORITHM,
    };
    let mut key = BCRYPT_KEY_HANDLE::default();
    unsafe {
        BCryptImportKeyPair(
            BCRYPT_RSA_ALG_HANDLE,
            None,
            BCRYPT_RSAPUBLIC_BLOB,
            &mut key,
            PUBLIC_KEY,
            0,
        )
        .ok()?;
        let status = BCryptVerifySignature(
            key,
            Some((&raw const padding).cast()),
            &hash,
            signature,
            BCRYPT_PAD_PKCS1,
        );
        let _ = BCryptDestroyKey(key);
        status
            .ok()
            .map_err(|_| error("签名无效，请使用 ST 官方签名的插件和目录"))
    }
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

pub fn validate(manifest: &Manifest) -> Result<()> {
    validate_info(
        &manifest.id,
        &manifest.name,
        &manifest.description,
        &manifest.version,
    )?;
    if manifest.executable_sha256.len() != 64 {
        return Err(error("插件描述文件无效"));
    }
    if !cfg!(target_arch = "x86_64")
        || manifest.platform != "windows-x86_64"
        || manifest.api_version != 1
        || manifest.action != "image-to-text"
        || manifest.min_st_version > semver::Version::parse(env!("CARGO_PKG_VERSION")).unwrap()
    {
        return Err(error("插件与当前 ST 版本、系统架构或插件协议不兼容"));
    }
    Ok(())
}

// Opening ST only needs signed metadata. The executable is verified on install and every run.
pub fn metadata(path: &Path) -> Result<Manifest> {
    let file = std::fs::File::open(path)?;
    if file.metadata()?.len() > MAX_PACKAGE as u64 {
        return Err(error("插件包过大"));
    }
    manifest(&mut zip::ZipArchive::new(file).map_err(error)?)
}

fn manifest(zip: &mut zip::ZipArchive<impl Read + Seek>) -> Result<Manifest> {
    if zip.len() != 3 {
        return Err(error("插件包文件数量错误"));
    }
    let raw = bounded(zip.by_name("manifest.json").map_err(error)?, 8192)?;
    let sig = bounded(
        zip.by_name("signature.sig").map_err(error)?,
        SIGNATURE_BYTES,
    )?;
    verify(&raw, &sig)?;
    let entry: Manifest = serde_json::from_slice(&raw).map_err(error)?;
    validate(&entry)?;
    Ok(entry)
}

// Read only the three known ZIP entries. No archive path becomes a filesystem path.
pub fn inspect(data: &[u8], expected: Option<&Release>) -> Result<(Manifest, Vec<u8>)> {
    if data.len() > MAX_PACKAGE {
        return Err(error("插件包超过 64 MiB"));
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
    let exe = bounded(zip.by_name("plugin.exe").map_err(error)?, MAX_PACKAGE)?;
    if digest(&exe)? != manifest.executable_sha256 {
        return Err(error("插件程序校验失败"));
    }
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
    Ok((manifest, exe))
}
