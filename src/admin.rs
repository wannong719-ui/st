use std::os::windows::ffi::OsStrExt;
use windows::{
    Win32::{
        Foundation::{ERROR_CANCELLED, HWND},
        UI::{
            Shell::{
                IsUserAnAdmin, SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW,
                ShellExecuteExW,
            },
            WindowsAndMessaging::SW_SHOWNORMAL,
        },
    },
    core::{PCWSTR, Result, w},
};

pub const RESTART: &str = "--admin-restart";
const UPDATE: &str = "--st-resume-update";

pub fn resuming_update(args: &[String]) -> bool {
    matches!(args, [_, restart, update] if restart == RESTART && update == UPDATE)
}

pub fn elevated() -> bool {
    // Checks the effective token, not whether the account can request elevation.
    unsafe { IsUserAnAdmin().as_bool() }
}

pub fn should_request(always: bool, restarting: bool, elevated: bool) -> bool {
    always && !restarting && !elevated
}

fn parameters(mode: usize) -> String {
    // Only pass the supported startup action through the UAC boundary.
    match crate::START_MODES.get(mode.wrapping_sub(1)) {
        Some(flag) => format!("{RESTART} {flag}"),
        None => RESTART.to_owned(),
    }
}

fn launch_result(result: Result<()>) -> Result<bool> {
    match result {
        Ok(()) => Ok(true),
        Err(e) if e.code() == ERROR_CANCELLED.to_hresult() => Ok(false),
        Err(e) => Err(e),
    }
}

/// The caller retains the tray and single-instance lease if consent is declined.
pub fn restart(owner: HWND, mode: usize) -> Result<bool> {
    let exe: Vec<_> = std::env::current_exe()?
        .as_os_str()
        .encode_wide()
        .chain(Some(0))
        .collect();
    let args: Vec<_> = parameters(mode).encode_utf16().chain(Some(0)).collect();
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        hwnd: owner,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(exe.as_ptr()),
        lpParameters: PCWSTR(args.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    launch_result(unsafe { ShellExecuteExW(&mut info) })
}

/// Ask the desktop shell to start the normal user's copy. A direct child
/// would inherit our elevated token, even with ShellExecute's "open" verb.
pub fn restart_normal(for_update: bool) -> Result<bool> {
    let args = if for_update {
        format!("{RESTART} {UPDATE}")
    } else {
        parameters(6)
    };
    launch_normal(&args, false).map_err(|e| {
        crate::log_error("启动普通权限进程", &e);
        windows::core::Error::new(
            windows::Win32::Foundation::E_FAIL,
            "无法通过桌面重新启动，请从托盘退出后在资源管理器中打开 ST。",
        )
    })?;
    Ok(true)
}

pub(crate) fn launch_normal(args: &str, background: bool) -> Result<()> {
    use windows::{
        Win32::{
            System::{Com::*, Variant::VARIANT},
            UI::Shell::*,
        },
        core::{BSTR, Interface},
    };
    let path = std::env::current_exe()?;
    let file = BSTR::from_wide(&path.as_os_str().encode_wide().collect::<Vec<_>>());
    let empty = VARIANT::default();
    unsafe {
        let shell: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_LOCAL_SERVER)?;
        let desktop: IServiceProvider = shell
            .FindWindowSW(&empty, &empty, SWC_DESKTOP, &mut 0, SWFO_NEEDDISPATCH)?
            .cast()?;
        let browser: IShellBrowser = desktop.QueryService(&SID_STopLevelBrowser)?;
        // The desktop view returns its background object only as IDispatch.
        let desktop_view: IDispatch = browser
            .QueryActiveShellView()?
            .GetItemObject(SVGIO_BACKGROUND)?;
        let view: IShellFolderViewDual = desktop_view.cast()?;
        let dispatch: IShellDispatch2 = view.Application()?.cast()?;
        if !background {
            let _ = CoAllowSetForegroundWindow(&dispatch, None);
        }
        dispatch.ShellExecute(
            &file,
            &VARIANT::from(args),
            &empty,
            &VARIANT::from("open"),
            &VARIANT::from(if background { 0i32 } else { SW_SHOWNORMAL.0 }),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::{Win32::Foundation::E_FAIL, core::Error};

    #[test]
    fn requests_elevation_only_on_first_normal_launch_when_enabled() {
        assert!(should_request(true, false, false));
        assert!(!should_request(false, false, false));
        assert!(!should_request(true, false, true));
        assert!(!should_request(true, true, false));
        assert!(!should_request(true, true, true));
    }

    #[test]
    fn update_restart_never_accepts_a_url_or_path() {
        let mut args = vec!["st.exe".into(), RESTART.into(), UPDATE.into()];
        assert!(resuming_update(&args));
        args.push("other.exe".into());
        assert!(!resuming_update(&args));
        assert!(!resuming_update(&args[..2]));
    }

    #[test]
    fn preserves_startup_action_and_distinguishes_cancel_from_failure() {
        assert_eq!(parameters(0), RESTART);
        assert_eq!(parameters(1), "--admin-restart --snip");
        assert_eq!(parameters(6), "--admin-restart --settings");
        assert!(launch_result(Ok(())).unwrap());
        assert!(!launch_result(Err(Error::from_hresult(ERROR_CANCELLED.to_hresult()))).unwrap());
        assert!(launch_result(Err(Error::from_hresult(E_FAIL))).is_err());
    }
}
