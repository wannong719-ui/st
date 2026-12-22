//! Only a complete, user-requested update survives exit. No download URL,
//! destination path or executable name is read from this file.
use super::{Installed, MAX_EXE, SIGNATURE_BYTES, digest, signed_hash, stable_version};
use semver::Version;
use std::{
    fs,
    io::{ErrorKind, Read, Write},
    path::{Path, PathBuf},
};
use windows::{
    Win32::Foundation::E_FAIL,
    core::{Error, Result},
};

fn path() -> Result<PathBuf> {
    // Portable copies share AppData but must never consume each other's update.
    let exe = std::env::current_exe()?;
    let id = digest(exe.as_os_str().as_encoded_bytes())?;
    Ok(crate::data::local()?.join(format!(".st-update-{id}.pending")))
}

pub(super) fn save(tag: &str, signature: &[u8], bytes: &[u8]) -> Result<()> {
    write(&path()?, tag, signature, bytes)
}

pub(super) fn write(path: &Path, tag: &str, signature: &[u8], bytes: &[u8]) -> Result<()> {
    let dir = path.parent().unwrap();
    fs::create_dir_all(dir)?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    writeln!(file, "{tag}")?;
    file.write_all(signature)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    file.persist(path).map_err(|e| e.error)?;
    Ok(())
}

fn verify(mut data: Vec<u8>, current: &Version) -> Result<Option<Vec<u8>>> {
    let invalid = || Error::new(E_FAIL, "保存的更新不完整或签名无效，请重新检查更新");
    let end = data
        .iter()
        .take(49)
        .position(|&b| b == b'\n')
        .ok_or_else(invalid)?;
    let tag = std::str::from_utf8(&data[..end]).map_err(|_| invalid())?;
    let version = stable_version(tag).ok_or_else(invalid)?;
    if !version.cmp_precedence(current).is_gt() {
        return Ok(None);
    }
    let (sig, bytes) = data[end + 1..]
        .split_at_checked(SIGNATURE_BYTES)
        .ok_or_else(invalid)?;
    if !(1..=MAX_EXE).contains(&bytes.len()) {
        return Err(invalid());
    }
    let line = format!("{}  st.exe", digest(bytes)?);
    signed_hash(tag, line.as_bytes(), sig).ok_or_else(invalid)?;
    data.drain(..end + 1 + SIGNATURE_BYTES);
    Ok(Some(data))
}

pub(super) fn take(path: &Path, current: &Version) -> Result<Option<Vec<u8>>> {
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let limit = (MAX_EXE + SIGNATURE_BYTES + 50) as u64;
    let mut data = Vec::with_capacity(file.metadata()?.len().min(limit) as usize + 1);
    file.take(limit).read_to_end(&mut data)?;
    // Consume before launching so a failed start or rollback never loops.
    fs::remove_file(path)?;
    verify(data, current)
}

pub fn resume() -> Result<Option<Installed>> {
    if !crate::channel::STABLE || crate::admin::elevated() {
        return Ok(None);
    }
    let current = Version::parse(env!("CARGO_PKG_VERSION")).unwrap();
    take(&path()?, &current)?
        .map(|bytes| Installed::start(&bytes))
        .transpose()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn incomplete_tampered_and_stale_updates_never_launch_or_repeat() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("pending");
        let current = Version::new(1, 0, 0);
        assert!(take(&path, &current)?.is_none());
        for tag in ["v0.9.1", "v1.0.0"] {
            write(&path, tag, &[0; SIGNATURE_BYTES], b"old")?;
            assert!(take(&path, &current)?.is_none());
            assert!(!path.exists());
        }
        for tag in ["v1.0.1", "v1.1.0-beta.1", "../bad"] {
            write(&path, tag, &[0; SIGNATURE_BYTES], b"tampered")?;
            assert!(take(&path, &current).is_err());
            assert!(!path.exists());
        }
        fs::write(&path, b"v1.0.2\npartial")?;
        assert!(take(&path, &current).is_err());
        assert!(!path.exists());
        Ok(())
    }
}
