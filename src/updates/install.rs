use super::{MAX_EXE, digest};
use std::{
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command},
    time::Duration,
};
use windows::{
    Win32::Foundation::E_FAIL,
    core::{Error, Result},
};

pub const UPDATED: &str = "--st-updated";

pub struct Installed {
    child: Child,
    exe: PathBuf,
    backup: PathBuf,
}

fn file_hash(path: &Path) -> Result<String> {
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(MAX_EXE as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_EXE {
        return Err(Error::new(E_FAIL, "程序文件过大，请手动更新"));
    }
    digest(&bytes)
}

fn backup_path(exe: &Path, hash: &str) -> PathBuf {
    exe.with_file_name(format!(".st-{hash}.old"))
}

// A scanner or the Windows loader may briefly have the image open
// without FILE_SHARE_DELETE. Retry only sharing violations.
fn rename_image(from: &Path, to: &Path) -> io::Result<()> {
    use windows::Win32::Foundation::ERROR_SHARING_VIOLATION;
    for _ in 0..10 {
        match fs::rename(from, to) {
            Err(e) if e.raw_os_error() == Some(ERROR_SHARING_VIOLATION.0 as i32) => {
                std::thread::sleep(Duration::from_millis(30));
            }
            result => return result,
        }
    }
    fs::rename(from, to)
}

// Windows allows renaming a running image, but does not allow overwriting it.
// Stage on the same volume and keep the original until the new process starts.
fn replace<T>(
    exe: &Path,
    backup: &Path,
    bytes: &[u8],
    launch: impl FnOnce() -> io::Result<T>,
) -> Result<T> {
    let mut stage = tempfile::NamedTempFile::new_in(exe.parent().unwrap())?;
    stage.write_all(bytes)?;
    stage.as_file().sync_all()?;
    if backup.try_exists()? {
        return Err(Error::new(E_FAIL, "上次更新的备份仍在，请稍后重试"));
    }
    rename_image(exe, backup)?;
    let install = stage
        .persist_noclobber(exe)
        .map_err(|e| e.error)
        .and_then(|file| {
            drop(file);
            launch()
        });
    match install {
        Ok(child) => Ok(child),
        Err(e) => {
            restore(backup, exe)?;
            Err(e.into())
        }
    }
}

fn restore(backup: &Path, exe: &Path) -> Result<()> {
    rename_image(backup, exe).map_err(|_| {
        Error::new(
            E_FAIL,
            format!("未能自动恢复，请将备份改回原文件名。\n{}", backup.display()),
        )
    })
}

impl Installed {
    pub fn start(bytes: &[u8]) -> Result<Self> {
        if crate::admin::elevated() || !crate::channel::STABLE {
            return Err(Error::new(E_FAIL, "请使用普通权限运行正式版后更新"));
        }
        let exe = std::env::current_exe()?;
        let hash = file_hash(&exe)?;
        let backup = backup_path(&exe, &hash);
        let child = replace(&exe, &backup, bytes, || {
            Command::new(&exe)
                .args([crate::admin::RESTART, UPDATED, &hash])
                .spawn()
        })?;
        Ok(Self { child, exe, backup })
    }

    // Only monitor the child after dropping the single-instance lease.
    pub fn monitor(mut self) -> Result<()> {
        for _ in 0..100 {
            if let Some(status) = self.child.try_wait()? {
                if !status.success() {
                    restore(&self.backup, &self.exe)?;
                    Command::new(&self.exe)
                        .args([crate::admin::RESTART, "--settings"])
                        .spawn()?;
                    return Err(Error::new(E_FAIL, "新版启动失败，已恢复原版本"));
                }
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Ok(())
    }
}

// Never accept a deletion path from the command line. Only remove a matching,
// content-addressed backup next to the successfully started executable.
pub fn cleanup(args: &[String]) -> bool {
    let [_, crate::admin::RESTART, UPDATED, hash] =
        args.iter().map(String::as_str).collect::<Vec<_>>()[..]
    else {
        return false;
    };
    if crate::admin::elevated() || hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return false;
    }
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let backup = backup_path(&exe, hash);
    let hash = hash.to_owned();
    let _ = std::thread::Builder::new()
        .name("st-update-cleanup".into())
        .spawn(move || {
            std::thread::sleep(Duration::from_secs(6));
            if file_hash(&backup).is_ok_and(|actual| actual == hash) {
                let _ = fs::remove_file(backup);
            }
        });
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn replaces_a_running_windows_image() -> Result<()> {
        // Run only a throwaway copy of the test harness, never the installed ST.
        if std::env::var_os("ST_SWAP_TEST_CHILD").is_some() {
            let exe = std::env::current_exe()?;
            fs::write(exe.with_extension("ready"), b"")?;
            for _ in 0..250 {
                if exe.with_extension("done").exists() {
                    return Ok(());
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            panic!("parent did not finish replacement");
        }
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("st.exe");
        let backup = backup_path(&path, "test");
        fs::copy(std::env::current_exe()?, &path)?;
        let mut child = Command::new(&path)
            .args([
                "--exact",
                "updates::install::tests::replaces_a_running_windows_image",
            ])
            .env("ST_SWAP_TEST_CHILD", "1")
            .stdout(std::process::Stdio::null())
            .spawn()?;
        for _ in 0..250 {
            if path.with_extension("ready").exists() {
                break;
            }
            assert!(child.try_wait()?.is_none());
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(path.with_extension("ready").exists());
        let result = replace(&path, &backup, b"replacement", || Ok(()));
        assert!(child.try_wait()?.is_none());
        fs::write(path.with_extension("done"), b"")?;
        assert!(child.wait()?.success());
        result?;
        assert_eq!(fs::read(&path)?, b"replacement");
        assert_eq!(file_hash(&backup)?, file_hash(&std::env::current_exe()?)?);
        Ok(())
    }

    #[test]
    fn swaps_only_after_staging_and_rolls_back_on_launch_error() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("测试 ST.exe");
        let backup = backup_path(&path, "sample");
        fs::write(&path, b"original")?;
        assert!(
            replace(&path, &backup, b"new", || Err::<(), _>(io::Error::other(
                "launch failed"
            )))
            .is_err()
        );
        assert_eq!(fs::read(&path)?, b"original");
        assert!(!backup.exists());
        replace(&path, &backup, b"new", || Ok(()))?;
        assert_eq!(fs::read(&path)?, b"new");
        assert_eq!(fs::read(&backup)?, b"original");
        assert!(replace(&path, &backup, b"third", || Ok(())).is_err());
        restore(&backup, &path)?;
        assert_eq!(fs::read(&path)?, b"original");
        Ok(())
    }
}
