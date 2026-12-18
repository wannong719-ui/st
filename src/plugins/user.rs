//! The plugin store and the child process must use the same non-elevated identity.
use super::error;
use windows::{
    Win32::{
        Foundation::HANDLE,
        Security::*,
        System::Threading::{
            GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
        },
    },
    core::{Owned, Result},
};

fn process_token(process: HANDLE) -> Result<Owned<HANDLE>> {
    let mut token = HANDLE::default();
    unsafe {
        OpenProcessToken(process, TOKEN_QUERY, &mut token)?;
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

pub(super) fn check_child(process: HANDLE) -> Result<()> {
    check_limited(*process_token(process)?)
}

// Never relay plugin output as privileged keystrokes into another elevated program.
pub(crate) fn can_replace_in(pid: u32) -> bool {
    if !crate::admin::elevated() {
        return true;
    }
    unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).map(|h| Owned::new(h)) }
        .and_then(|process| process_token(*process))
        .and_then(|token| elevated(*token))
        .is_ok_and(|elevated| !elevated)
}

pub(super) struct User(Option<Owned<HANDLE>>);

impl User {
    pub fn current() -> Result<Self> {
        let token = process_token(unsafe { GetCurrentProcess() })?;
        if !elevated(*token)? && !crate::admin::elevated() {
            return Ok(Self(None));
        }
        // Only use the UAC pair of our own process. A desktop shell may belong
        // to a different account when elevation required alternate credentials.
        let linked: TOKEN_LINKED_TOKEN = unsafe { info(*token, TokenLinkedToken) }
            .map_err(|_| error("无法取得普通用户权限，请在「常规」中以普通用户身份重启 ST"))?;
        let limited = unsafe { Owned::new(linked.LinkedToken) };
        check_limited(*limited)?;
        Ok(Self(Some(limited)))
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
        assert!(check_child(HANDLE::default()).is_err());
    }

    #[test]
    fn file_access_restores_the_calling_thread_on_error() -> Result<()> {
        let admin = crate::admin::elevated();
        let user = match User::current() {
            Ok(user) => user,
            Err(_) if admin => {
                assert!(!crate::plugins::available());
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
