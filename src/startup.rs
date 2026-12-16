use std::{os::windows::ffi::OsStrExt, path::Path};
use windows::{
    Win32::{
        Foundation::{E_FAIL, ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND},
        System::Registry::{
            HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW,
            RegSetKeyValueW,
        },
    },
    core::{Error, PCWSTR, Result, w},
};

const RUN: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
const NAME: PCWSTR = crate::channel::ID.startup;
pub const FLAG: &str = "--autostart";

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub enum Status {
    #[default]
    Off,
    On,
    Moved,
}

// Use the Run value as the source of truth, including for portable copies.
pub fn status() -> Result<Status> {
    if crate::channel::DEV {
        return Ok(Status::Off);
    }
    read(RUN, &command(&std::env::current_exe()?))
}

pub fn set(enabled: bool) -> Result<()> {
    if crate::channel::DEV {
        return Err(Error::new(E_FAIL, "开发版不支持开机启动"));
    }
    update(RUN, &command(&std::env::current_exe()?), enabled)
}

fn command(path: &Path) -> Vec<u16> {
    std::iter::once(b'"' as u16)
        .chain(path.as_os_str().encode_wide())
        .chain(format!("\" {FLAG}\0").encode_utf16())
        .collect()
}

fn read(key: PCWSTR, command: &[u16]) -> Result<Status> {
    let mut data = [0_u16; 261];
    let mut size = size_of_val(&data) as u32;
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key,
            NAME,
            RRF_RT_REG_SZ,
            None,
            Some(data.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    if matches!(result, ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND) {
        return Ok(Status::Off);
    }
    result.ok()?;
    let value = &data[..size as usize / 2];
    if value == command {
        Ok(Status::On)
    } else if value.starts_with(&[b'"' as u16])
        && value.ends_with(&format!("\" {FLAG}\0").encode_utf16().collect::<Vec<_>>())
    {
        Ok(Status::Moved)
    } else {
        Err(Error::new(
            E_FAIL,
            "Windows 中已有同名启动项，未对它进行更改",
        ))
    }
}

fn update(key: PCWSTR, command: &[u16], enabled: bool) -> Result<()> {
    let state = read(key, command)?;
    if enabled {
        if command.len() > 261 {
            return Err(Error::new(
                E_FAIL,
                "启动命令超过 Windows 的 260 字符限制，请将 ST 移到较短的路径",
            ));
        }
        unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                key,
                NAME,
                REG_SZ.0,
                Some(command.as_ptr().cast()),
                size_of_val(command) as u32,
            )
            .ok()
        }
    } else if state != Status::Off {
        unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, key, NAME).ok() }
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Registry::RegDeleteKeyW;

    #[test]
    fn roundtrip_in_isolated_registry_key() -> Result<()> {
        let name: Vec<_> = format!("Software\\ST.Autostart.Test.{}\0", std::process::id())
            .encode_utf16()
            .collect();
        let key = PCWSTR(name.as_ptr());
        let exe = command(Path::new(r"D:\测试 目录\st.exe"));
        assert_eq!(
            String::from_utf16_lossy(&exe),
            "\"D:\\测试 目录\\st.exe\" --autostart\0"
        );
        assert_eq!(read(key, &exe)?, Status::Off);
        update(key, &exe, true)?;
        assert_eq!(read(key, &exe)?, Status::On);
        let moved = command(Path::new(r"D:\st.exe"));
        assert_eq!(read(key, &moved)?, Status::Moved);
        update(key, &moved, true)?;
        assert_eq!(read(key, &moved)?, Status::On);
        update(key, &moved, false)?;
        assert_eq!(read(key, &moved)?, Status::Off);
        unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, key).ok() }
    }
}
