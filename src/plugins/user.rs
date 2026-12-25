//! The plugin store and the child process must use the same non-elevated identity.
use super::error;
use windows::{
    Win32::{
        Foundation::{HANDLE, LUID},
        Security::*,
        System::Threading::{
            GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
        },
        UI::WindowsAndMessaging::{GetShellWindow, GetWindowThreadProcessId},
    },
    core::{Owned, Result},
};

fn process_token(process: HANDLE, access: TOKEN_ACCESS_MASK) -> Result<Owned<HANDLE>> {
    let mut token = HANDLE::default();
    unsafe {
        OpenProcessToken(process, access, &mut token)?;
        Ok(Owned::new(token))
    }
}

// Each call uses the fixed-size Windows type corresponding to its information class.
unsafe fn info<T: Default>(token: HANDLE, class: TOKEN_INFORMATION_CLASS) -> Result<T> {
    let mut value = T::default();
    let mut len = 0;
    unsafe {
        GetTokenInformation(
            token,
            class,
            Some(std::ptr::from_mut(&mut value).cast()),
            size_of::<T>() as u32,
            &mut len,
        )?;
    }
    Ok(value)
}

fn elevated(token: HANDLE) -> Result<bool> {
    Ok(unsafe { info::<TOKEN_ELEVATION>(token, TokenElevation)? }.TokenIsElevated != 0)
}

fn check_limited(token: HANDLE) -> Result<()> {
    if elevated(token)?
        || unsafe { info::<TOKEN_ELEVATION_TYPE>(token, TokenElevationType)? }
            != TokenElevationTypeLimited
    {
        return Err(error("插件需要同一账户的普通用户权限"));
    }
    Ok(())
}

// The authentication LUID identifies a particular Windows logon, even if the
// same account is signed in twice. Compare against the limited half of UAC.
#[derive(Clone, Copy, PartialEq)]
struct Logon {
    id: LUID,
    session: u32,
}

impl Logon {
    fn limited(token: HANDLE) -> Result<Self> {
        check_limited(token)?;
        Ok(Self {
            id: unsafe { info::<TOKEN_STATISTICS>(token, TokenStatistics)? }.AuthenticationId,
            session: unsafe { info(token, TokenSessionId)? },
        })
    }

    fn verify_primary(self, token: HANDLE) -> Result<()> {
        if unsafe { info::<TOKEN_TYPE>(token, TokenType)? } != TokenPrimary
            || Self::limited(token)? != self
        {
            return Err(error("插件需要当前登录会话的普通用户权限"));
        }
        Ok(())
    }
}

fn desktop_token() -> Result<Owned<HANDLE>> {
    let mut pid = 0;
    unsafe {
        let shell = GetShellWindow();
        if shell.is_invalid() || GetWindowThreadProcessId(shell, Some(&mut pid)) == 0 {
            return Err(error("无法定位当前桌面会话"));
        }
        let desktop = Owned::new(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid)?);
        process_token(*desktop, TOKEN_QUERY | TOKEN_DUPLICATE)
    }
}

fn limited_primary(linked: HANDLE) -> Result<Owned<HANDLE>> {
    let logon = Logon::limited(linked)?;
    // TokenLinkedToken commonly returns only SecurityIdentification. Windows
    // may accept it for impersonation but reject subsequent file operations.
    // Use it as proof of identity, never as an impersonation token for I/O.
    let desktop = (unsafe { info::<TOKEN_TYPE>(linked, TokenType)? } != TokenPrimary)
        .then(desktop_token)
        .transpose()?;
    let source = desktop.as_deref().copied().unwrap_or(linked);
    logon.verify_primary(source)?;
    let mut primary = HANDLE::default();
    unsafe {
        DuplicateTokenEx(
            source,
            TOKEN_QUERY | TOKEN_DUPLICATE,
            None,
            SecurityImpersonation,
            TokenPrimary,
            &mut primary,
        )?;
        Ok(Owned::new(primary))
    }
}

pub(super) fn check_child(process: HANDLE, expected: HANDLE) -> Result<()> {
    let child = process_token(process, TOKEN_QUERY)?;
    Logon::limited(expected)?.verify_primary(*child)
}

// Never relay plugin output as privileged keystrokes into another elevated program.
pub(crate) fn can_replace_in(pid: u32) -> bool {
    if !crate::admin::elevated() {
        return true;
    }
    unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).map(|h| Owned::new(h)) }
        .and_then(|process| process_token(*process, TOKEN_QUERY))
        .and_then(|token| elevated(*token))
        .is_ok_and(|elevated| !elevated)
}

pub(super) struct User(Option<Owned<HANDLE>>);

impl User {
    pub fn current() -> Result<Self> {
        let token = process_token(unsafe { GetCurrentProcess() }, TOKEN_QUERY)?;
        if !elevated(*token)? && !crate::admin::elevated() {
            return Ok(Self(None));
        }
        let linked: TOKEN_LINKED_TOKEN = unsafe { info(*token, TokenLinkedToken) }
            .map_err(|_| error("无法取得普通用户权限，请在「常规」中以普通用户身份重启 ST"))?;
        let limited = unsafe { Owned::new(linked.LinkedToken) };
        Ok(Self(Some(limited_primary(*limited)?)))
    }

    pub fn token(&self) -> Option<HANDLE> {
        self.0.as_deref().copied()
    }

    pub fn files<T>(&self, work: impl FnOnce() -> Result<T>) -> Result<T> {
        let Some(token) = self.token() else {
            return work();
        };
        struct Restore;
        impl Drop for Restore {
            fn drop(&mut self) {
                if unsafe { RevertToSelf() }.is_err() {
                    std::process::abort();
                }
            }
        }
        unsafe { ImpersonateLoggedOnUser(token)? };
        let _restore = Restore;
        work()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_handles_cannot_authorize_plugin_start() {
        assert!(check_limited(HANDLE::default()).is_err());
        assert!(check_child(HANDLE::default(), HANDLE::default()).is_err());
    }

    #[test]
    fn identification_token_requires_matching_desktop_before_file_access() -> Result<()> {
        let process = process_token(
            unsafe { GetCurrentProcess() },
            TOKEN_QUERY | TOKEN_DUPLICATE,
        )?;
        // Service runners and unsplit standard accounts have no interactive UAC pair.
        if unsafe { info::<TOKEN_ELEVATION_TYPE>(*process, TokenElevationType)? }
            != TokenElevationTypeLimited
            || unsafe { GetShellWindow() }.is_invalid()
        {
            return Ok(());
        }
        let mut token = HANDLE::default();
        unsafe { DuplicateToken(*process, SecurityIdentification, &mut token)? };
        let identification = unsafe { Owned::new(token) };
        let logon = Logon::limited(*identification)?;
        assert!(logon.verify_primary(*identification).is_err());
        let other = Logon {
            session: logon.session ^ 1,
            ..logon
        };
        assert!(other.verify_primary(*process).is_err());
        let mut other = logon;
        other.id.LowPart ^= 1;
        assert!(other.verify_primary(*process).is_err());

        let primary = limited_primary(*identification)?;
        logon.verify_primary(*primary)?;
        let user = User(Some(primary));
        let dir = tempfile::tempdir()?;
        user.files(|| {
            std::fs::create_dir_all(dir.path())?;
            let cache = dir.path().join("catalog-v3.dat");
            crate::output::write_image(&cache, b"cache")?;
            assert_eq!(std::fs::read(cache)?, b"cache");
            assert_eq!(std::fs::read_dir(dir.path())?.count(), 1);
            Ok(())
        })?;
        if let Some(path) = std::env::var_os("ST_PLUGIN_STORE_FIXTURE") {
            let store = std::path::Path::new(&path);
            let normal = crate::plugins::Manager::at(store)?;
            let restricted = user.files(|| crate::plugins::Manager::at(store))?;
            assert!(!normal.installed.is_empty());
            assert_eq!(normal.installed, restricted.installed);
            assert!(normal.catalog.keys().eq(restricted.catalog.keys()));
            println!(
                "Installed: {}, catalog: {}",
                restricted.installed.len(),
                restricted.catalog.len()
            );
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires a split-token desktop, signed ST_PLUGIN_STORE_FIXTURE and ST_QR_FIXTURE"]
    fn desktop_worker_runs_settings_and_screenshot_plugins() -> Result<()> {
        use crate::plugins::{Manager, package, runtime, worker};
        let token = desktop_token()?;
        Logon::limited(*token)?;
        let user = User(Some(limited_primary(*token)?));
        let store = std::path::PathBuf::from(std::env::var_os("ST_PLUGIN_STORE_FIXTURE").unwrap());
        let manager = user.files(|| Manager::at(&store))?;
        let png = std::fs::read(std::env::var_os("ST_QR_FIXTURE").unwrap())?;
        let mut configured = 0;
        let mut recognized = false;
        for (id, manifest) in &manager.installed {
            let bytes = user.files(|| {
                package::read(&store.join(format!("{id}.stplugin")), package::limit(id))
            })?;
            let call = |data: &[u8]| {
                worker::request(
                    &user,
                    user.token().unwrap(),
                    manifest,
                    bytes.clone(),
                    super::super::Request::Image(data.to_vec()).encode(&Default::default())?,
                    None,
                    None,
                )
            };
            if id == crate::plugins::PADDLE {
                if let Some(image) = std::env::var_os("ST_IMAGE_TRANSLATION_FIXTURE") {
                    let text = runtime::text(&call(&std::fs::read(image)?)?)?;
                    assert!(text.to_lowercase().contains("hello"));
                    println!("{id}: OCR OK");
                }
            } else if manager.configurable(id) {
                let schema = manifest.settings.as_ref().unwrap();
                assert!(!schema["fields"].as_array().unwrap().is_empty());
                println!("{id}: settings OK");
                configured += 1;
            } else if id == "st.qrcode" {
                assert_eq!(runtime::text(&call(&png)?)?, "ST local plugin test");
                println!("{id}: image OK");
                recognized = true;
                let mut tampered = manifest.clone();
                tampered.name.push('!');
                let err = worker::request(
                    &user,
                    user.token().unwrap(),
                    &tampered,
                    bytes,
                    super::super::Request::Image(png.clone()).encode(&Default::default())?,
                    None,
                    None,
                )
                .unwrap_err();
                assert!(err.message().contains("插件已变更"));
            }
        }
        assert!(configured > 0 && recognized);
        Ok(())
    }

    #[test]
    fn file_access_restores_the_calling_thread_on_error() -> Result<()> {
        let admin = crate::admin::elevated();
        let user = match User::current() {
            Ok(user) => user,
            Err(_) if admin => {
                assert!(crate::plugins::Manager::load()?.access_error().is_some());
                return Ok(());
            }
            Err(err) => return Err(err),
        };
        assert_eq!(user.token().is_some(), admin);
        let failure = user.files(|| {
            assert!(!crate::admin::elevated());
            Err::<(), _>(error("test error"))
        });
        assert_eq!(failure.unwrap_err().message(), "test error");
        assert_eq!(crate::admin::elevated(), admin);
        Ok(())
    }
}
