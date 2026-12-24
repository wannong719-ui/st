//! The registered stable build uses its own Data directory. Other copies
//! retain their channel's AppData locations, including before installation.
use std::{
    fs::{self, File},
    io,
    os::windows::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::{Path, PathBuf},
    sync::OnceLock,
};
use windows::{
    Win32::{
        Foundation::{E_FAIL, HANDLE, HLOCAL},
        Security::{
            Authorization::{
                ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
                SDDL_REVISION_1,
            },
            GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY,
            TOKEN_USER, TokenUser,
        },
        Storage::FileSystem::{
            CreateDirectoryW, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
            GetVolumeInformationByHandleW, MoveFileW,
        },
        System::Threading::{GetCurrentProcess, OpenProcessToken},
    },
    core::{Error, Owned, PCWSTR, PWSTR, Result},
};

static INSTALLED: OnceLock<PathBuf> = OnceLock::new();
const MARKER: &str = ".st-data-v1";

fn app_data(var: &str) -> Result<PathBuf> {
    std::env::var_os(var)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .map(|p| p.join(crate::settings::data_folder()))
        .ok_or_else(|| Error::new(E_FAIL, format!("无法定位 {var}")))
}

pub(crate) fn local() -> Result<PathBuf> {
    INSTALLED
        .get()
        .cloned()
        .map_or_else(|| app_data("LOCALAPPDATA"), Ok)
}

pub(crate) fn roaming() -> Result<PathBuf> {
    INSTALLED
        .get()
        .cloned()
        .map_or_else(|| app_data("APPDATA"), Ok)
}

// Called once after acquiring the single-instance lease, before loading settings
// or requesting elevation. A failed migration never publishes partial data.
pub(crate) fn initialize() -> Result<()> {
    if !crate::channel::STABLE {
        return Ok(());
    }
    let Some(dir) = crate::updates::install_dir()? else {
        return Ok(());
    };
    let root = dir.join("Data");
    let prepare = || -> Result<()> {
        if ready(&root)? {
            return Ok(());
        }
        let sid = account_sid()?;
        crate::plugins::as_normal_user(|| {
            migrate(
                &root,
                &app_data("APPDATA")?,
                &app_data("LOCALAPPDATA")?,
                &sid,
            )
        })
    };
    prepare().map_err(|e| {
        Error::new(
            e.code(),
            format!(
                "无法初始化本地数据目录 {}。原数据已保留，请检查目录权限和可用空间。{}",
                root.display(),
                e.message()
            ),
        )
    })?;
    let _ = INSTALLED.set(root);
    Ok(())
}

#[cfg(test)]
pub(crate) fn preview_install(dir: PathBuf) {
    INSTALLED.set(dir.join("Data")).unwrap();
}

fn ready(root: &Path) -> Result<bool> {
    let meta = match fs::symlink_metadata(root) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        other => other?,
    };
    if !meta.is_dir() || reparse(&meta) || !root.join(MARKER).is_file() {
        return Err(Error::new(E_FAIL, "Data 已被占用，请选择独立的安装目录。"));
    }
    Ok(true)
}

fn reparse(meta: &fs::Metadata) -> bool {
    meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0
}

fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain(Some(0)).collect()
}

fn account_sid() -> Result<String> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)?;
        let token = Owned::new(token);
        // TOKEN_USER followed by the variable-length SID (at most 68 bytes).
        let mut buffer = [0usize; 32];
        GetTokenInformation(
            *token,
            TokenUser,
            Some(buffer.as_mut_ptr().cast()),
            size_of_val(&buffer) as u32,
            &mut 0,
        )?;
        let user = &*buffer.as_ptr().cast::<TOKEN_USER>();
        let mut sid = PWSTR::null();
        ConvertSidToStringSidW(user.User.Sid, &mut sid)?;
        let _allocation = Owned::new(HLOCAL(sid.0.cast()));
        sid.to_string()
            .map_err(|_| Error::new(E_FAIL, "无法识别当前用户"))
    }
}

// Don't inherit a shared install folder's read permissions for screenshots.
fn private_dir(path: &Path, sid: &str) -> Result<()> {
    let sddl: Vec<_> = format!("D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;{sid})")
        .encode_utf16()
        .chain(Some(0))
        .collect();
    unsafe {
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            PCWSTR(sddl.as_ptr()),
            SDDL_REVISION_1,
            &mut descriptor,
            None,
        )?;
        let _allocation = Owned::new(HLOCAL(descriptor.0));
        let attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor.0,
            ..Default::default()
        };
        CreateDirectoryW(PCWSTR(wide(path).as_ptr()), Some(&attributes))?;
        let dir = File::options()
            .read(true)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0)
            .open(path)?;
        let mut flags = 0;
        GetVolumeInformationByHandleW(
            HANDLE(dir.as_raw_handle()),
            None,
            None,
            None,
            Some(&mut flags),
            None,
        )?;
        if flags & 8 == 0 {
            // FILE_PERSISTENT_ACLS
            return Err(Error::new(E_FAIL, "请使用支持文件权限的分区（如 NTFS）。"));
        }
    }
    Ok(())
}

fn migrate(root: &Path, roaming: &Path, local: &Path, sid: &str) -> Result<()> {
    let staging = tempfile::Builder::new()
        .prefix(".st-import-")
        .tempdir_in(root.parent().unwrap())?;
    let dir = staging.path().join("Data");
    private_dir(&dir, sid)?;
    copy_file(&roaming.join("settings.toml"), &dir.join("settings.toml"))?;
    copy_file(&local.join("errors.log"), &dir.join("errors.log"))?;
    for sub in ["history", "pins", "clipboard", "plugins"] {
        copy_dir(&local.join(sub), &dir.join(sub), sub)?;
    }
    fs::write(dir.join(MARKER), b"ST\n")?;
    // Same volume, no replace. A competing or pre-existing directory wins.
    unsafe { MoveFileW(PCWSTR(wide(&dir).as_ptr()), PCWSTR(wide(root).as_ptr())) }
}

fn copy_file(src: &Path, dest: &Path) -> io::Result<()> {
    let meta = match fs::symlink_metadata(src) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        other => other?,
    };
    if !meta.is_file() || reparse(&meta) {
        return Err(io::Error::other("数据文件不是普通文件"));
    }
    let mut input = File::open(src)?;
    let mut output = File::create_new(dest)?;
    io::copy(&mut input, &mut output)?;
    // Clipboard retention uses the modification time of each encrypted item.
    output.set_modified(meta.modified()?)
}

fn copy_dir(src: &Path, dest: &Path, kind: &str) -> io::Result<()> {
    fs::create_dir(dest)?;
    let meta = match fs::symlink_metadata(src) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        other => other?,
    };
    if !meta.is_dir() || reparse(&meta) {
        return Err(io::Error::other("数据目录不是普通文件夹"));
    }
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let to = dest.join(name);
        match (kind, name) {
            ("plugins", "settings") | ("settings", "installed") => {
                copy_dir(&entry.path(), &to, name)?;
            }
            ("plugins", "imported") => copy_dir(&entry.path(), &to, "local-packages")?,
            ("settings", "imported") => copy_dir(&entry.path(), &to, "local-settings")?,
            ("local-packages", _) if name.ends_with(".approval") || name.ends_with(".stplugin") => {
                copy_file(&entry.path(), &to)?
            }
            ("history" | "pins", "index.toml") | ("plugins", "catalog-v3.dat") => {
                copy_file(&entry.path(), &to)?
            }
            ("history" | "pins", _) if name.ends_with(".png") => copy_file(&entry.path(), &to)?,
            ("clipboard", _) if name.ends_with(".clip") => copy_file(&entry.path(), &to)?,
            ("plugins", _) if name.ends_with(".stplugin") || name.ends_with(".backup") => {
                copy_file(&entry.path(), &to)?
            }
            ("installed" | "local-settings", _) if name.ends_with(".dpapi") => {
                copy_file(&entry.path(), &to)?
            }
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imports_known_data_once_without_replacing_or_removing_files() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path().join("自定义 安装目录");
        let root = dir.join("Data");
        let roaming = temp.path().join("roaming");
        let local = temp.path().join("local");
        fs::create_dir(&dir)?;
        fs::create_dir(&roaming)?;
        fs::write(roaming.join("settings.toml"), b"restore_pins = true")?;
        let files = [
            "history/index.toml",
            "history/1-2.png",
            "pins/index.toml",
            "pins/3.png",
            "clipboard/1-2.clip",
            "plugins/st.translate.stplugin",
            "plugins/st.qrcode.backup",
            "plugins/catalog-v3.dat",
            "plugins/settings/installed/st.translate.dpapi",
            "plugins/imported/pkg-demo.flip.approval",
            "plugins/imported/example.stplugin",
            "plugins/settings/imported/pkg-demo.flip.dpapi",
            "errors.log",
        ];
        for name in files {
            let from = local.join(name);
            fs::create_dir_all(from.parent().unwrap())?;
            fs::write(from, name)?;
        }
        fs::write(local.join("plugins/other.exe"), b"ignore")?;
        let sid = account_sid()?;
        assert!(!ready(&root)?);
        migrate(&root, &roaming, &local, &sid)?;
        assert!(ready(&root)?);
        assert_eq!(
            fs::read(root.join("settings.toml"))?,
            fs::read(roaming.join("settings.toml"))?
        );
        for name in files {
            assert_eq!(fs::read(root.join(name))?, fs::read(local.join(name))?);
            assert_eq!(
                root.join(name).metadata()?.modified()?,
                local.join(name).metadata()?.modified()?
            );
        }
        assert!(!root.join("plugins/other.exe").exists());
        fs::write(root.join("settings.toml"), b"restore_pins = false")?;
        assert!(migrate(&root, &roaming, &local, &sid).is_err());
        assert_eq!(
            fs::read(root.join("settings.toml"))?,
            b"restore_pins = false"
        );
        assert_eq!(fs::read_dir(&dir)?.count(), 1);
        Ok(())
    }

    #[test]
    fn failed_import_leaves_no_partial_data_or_unrelated_changes() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path();
        let root = dir.join("Data");
        let local = dir.join("local");
        fs::create_dir(&local)?;
        fs::write(local.join("history"), b"not a folder")?;
        let sid = account_sid()?;
        assert!(migrate(&root, dir, &local, &sid).is_err());
        assert!(!root.exists());
        assert_eq!(fs::read_dir(dir)?.count(), 1);
        fs::create_dir(&root)?;
        assert!(ready(&root).is_err());
        Ok(())
    }

    #[test]
    fn clean_install_does_not_need_appdata_files() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let missing = temp.path().join("missing");
        let root = temp.path().join("Data");
        migrate(&root, &missing, &missing, &account_sid()?)?;
        assert!(ready(&root)?);
        assert!(!missing.exists());
        for name in ["history", "pins", "clipboard", "plugins"] {
            assert!(root.join(name).is_dir());
        }
        Ok(())
    }
}
