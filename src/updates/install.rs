use super::{MAX_EXE, digest};
use std::{
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command},
    time::Duration,
};
use windows::{
    Win32::{
        Foundation::{E_FAIL, ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND},
        System::Registry::{
            HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegGetValueW, RegSetKeyValueW,
        },
    },
    core::{Error, PCWSTR, Result, w},
};

pub const UPDATED: &str = "--st-updated";
const UNINSTALL: PCWSTR =
    w!(r"Software\Microsoft\Windows\CurrentVersion\Uninstall\wannong719-ui.ST");

pub(crate) fn install_dir() -> Result<Option<PathBuf>> {
    registered_dir(UNINSTALL, &std::env::current_exe()?)
}

// A portable copy must not pick up another copy's data or update its registration.
fn registered_dir(key: PCWSTR, exe: &Path) -> Result<Option<PathBuf>> {
    let mut path = [0u16; 1024];
    let mut size = size_of_val(&path) as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key,
            w!("InstallLocation"),
            RRF_RT_REG_SZ,
            None,
            Some(path.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    if matches!(status, ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND) {
        return Ok(None);
    }
    status.ok()?;
    use std::os::windows::ffi::OsStringExt;
    let directory = std::ffi::OsString::from_wide(&path[..(size as usize / 2).saturating_sub(1)]);
    let directory = PathBuf::from(directory);
    Ok((directory.is_absolute() && directory.join("st.exe") == exe).then_some(directory))
}

fn sync_version(key: PCWSTR, exe: &Path, version: &str) -> Result<()> {
    if registered_dir(key, exe)?.is_none() {
        return Ok(());
    }
    let value: Vec<_> = version.encode_utf16().chain(Some(0)).collect();
    unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            key,
            w!("DisplayVersion"),
            REG_SZ.0,
            Some(value.as_ptr().cast()),
            size_of_val(value.as_slice()) as u32,
        )
        .ok()
    }
}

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
    pub(super) fn start(bytes: &[u8]) -> Result<Self> {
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
    pub fn monitor(self) -> Result<()> {
        self.monitor_with(|exe| {
            if let Err(err) = sync_version(UNINSTALL, exe, env!("CARGO_PKG_VERSION")) {
                crate::log_error("回退已安装应用版本号失败", &err);
            }
            Command::new(exe)
                .args([crate::admin::RESTART, "--settings"])
                .spawn()?;
            Ok(())
        })
    }

    fn monitor_with(mut self, restart: impl FnOnce(&Path) -> Result<()>) -> Result<()> {
        for _ in 0..100 {
            if let Some(status) = self.child.try_wait()? {
                if !status.success() {
                    restore(&self.backup, &self.exe)?;
                    restart(&self.exe)?;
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
    // An immediate user exit must not leave Windows showing the old version.
    if let Err(err) = sync_version(UNINSTALL, &exe, env!("CARGO_PKG_VERSION")) {
        crate::log_error("更新已安装应用版本号失败", &err);
    }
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
    fn only_the_registered_copy_updates_the_windows_version() -> Result<()> {
        use windows::Win32::System::Registry::RegDeleteKeyW;
        let name: Vec<_> = format!("Software\\ST.Install.Test.{}\0", std::process::id())
            .encode_utf16()
            .collect();
        let key = PCWSTR(name.as_ptr());
        let path = w!(r"D:\安装 目录\ST");
        let version = || {
            let mut value = [0u16; 32];
            let mut size = size_of_val(&value) as u32;
            unsafe {
                RegGetValueW(
                    HKEY_CURRENT_USER,
                    key,
                    w!("DisplayVersion"),
                    RRF_RT_REG_SZ,
                    None,
                    Some(value.as_mut_ptr().cast()),
                    Some(&mut size),
                )
                .ok()?;
            }
            Ok::<_, Error>(String::from_utf16_lossy(&value[..size as usize / 2 - 1]))
        };
        unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                key,
                w!("InstallLocation"),
                REG_SZ.0,
                Some(path.as_ptr().cast()),
                ((path.len() + 1) * 2) as u32,
            )
            .ok()?;
        }
        assert_eq!(
            registered_dir(key, Path::new(r"D:\Downloads\st.exe"))?,
            None
        );
        assert_eq!(
            registered_dir(key, Path::new(r"D:\安装 目录\ST\st.exe"))?,
            Some(PathBuf::from(r"D:\安装 目录\ST"))
        );
        sync_version(key, Path::new(r"D:\Downloads\st.exe"), "0.9.0")?;
        assert!(version().is_err());
        sync_version(key, Path::new(r"D:\安装 目录\ST\st.exe"), "0.9.0")?;
        assert_eq!(version()?, "0.9.0");
        unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, key).ok() }
    }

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
    fn failed_child_restores_original_before_restarting() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let exe = dir.path().join("st.exe");
        let backup = backup_path(&exe, "test");
        fs::write(&exe, b"previous")?;
        let child = replace(&exe, &backup, b"new", || {
            // A rejected test-harness argument simulates an early nonzero exit.
            Command::new(std::env::current_exe()?)
                .arg("--invalid-test-argument")
                .stderr(std::process::Stdio::null())
                .spawn()
        })?;
        let mut restarted = false;
        let result = Installed { child, exe, backup }.monitor_with(|restored| {
            assert_eq!(fs::read(restored)?, b"previous");
            restarted = true;
            Ok(())
        });
        assert!(restarted && result.is_err());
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
