use super::{Manifest, User, error, package, user};

use std::{
    fs,
    io::{Read, Write},
    os::windows::{ffi::OsStrExt, io::AsRawHandle, process::CommandExt},
    path::Path,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::{HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT},
        System::Threading::*,
    },
    core::{Error, Owned, PCWSTR, PWSTR, Result},
};

const TIMEOUT: Duration = Duration::from_secs(20);

pub fn installed(
    path: &Path,
    expected: &Manifest,
    arg: Option<&str>,
    data: Vec<u8>,
) -> Result<Vec<u8>> {
    let user = User::current()?;
    let dir = user.files(|| {
        let bytes = package::read(path, package::MAX_PACKAGE)?;
        let (manifest, exe) = package::inspect(&bytes, None)?;
        if &manifest != expected {
            return Err(error("插件已变更，请重新打开 ST"));
        }
        let dir = tempfile::Builder::new().prefix("st-plugin-").tempdir()?;
        fs::File::create_new(dir.path().join("plugin.exe"))?.write_all(&exe)?;
        Ok(dir)
    })?;
    let program = dir.path().join("plugin.exe");
    if let Some(token) = user.token() {
        // Never let TempDir recursively clean a user-writable tree as admin.
        let path = dir.keep();
        let result = invoke_limited(token, &program, arg, data);
        let _ = user.files(|| Ok(fs::remove_dir_all(path)?));
        return result;
    }
    let mut command = Command::new(&program);
    command
        .current_dir(dir.path())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW.0);
    invoke(command, arg, data)
}

fn plugin_failure(buf: &[u8]) -> windows::core::Error {
    #[derive(serde::Deserialize)]
    struct Failure {
        error: String,
    }
    if let Ok(reply) = serde_json::from_slice::<Failure>(buf)
        && !reply.error.trim().is_empty()
        && reply.error.chars().count() <= 100
        && !reply.error.chars().any(char::is_control)
    {
        return error(reply.error);
    }
    error("插件运行失败")
}

pub(super) fn text(buf: &[u8]) -> Result<String> {
    #[derive(serde::Deserialize)]
    struct Reply {
        text: String,
    }
    let reply: Reply = serde_json::from_slice(buf).map_err(|_| error("插件返回了无效数据"))?;
    if reply.text.contains('\0') {
        return Err(error("插件输出包含无效字符"));
    }
    Ok(reply.text)
}

pub(super) fn invoke(mut cmd: Command, arg: Option<&str>, data: Vec<u8>) -> Result<Vec<u8>> {
    if let Some(arg) = arg {
        cmd.arg(arg);
    }
    communicate(cmd, data, TIMEOUT, output_limit(arg))
}

fn output_limit(arg: Option<&str>) -> usize {
    if arg == Some("--st-layout") {
        2 * 1024 * 1024
    } else {
        65536
    }
}

// Command::spawn always inherits the process token, even on an impersonating
// thread. Start suspended with the explicit UAC token and verify before resume.
fn invoke_limited(
    token: HANDLE,
    program: &Path,
    arg: Option<&str>,
    data: Vec<u8>,
) -> Result<Vec<u8>> {
    let (stdin, input) = std::io::pipe()?;
    let (output, stdout) = std::io::pipe()?;
    let stderr = fs::File::create("NUL")?;
    let startup = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        dwFlags: STARTF_USESTDHANDLES | STARTF_USESHOWWINDOW,
        hStdInput: HANDLE(stdin.as_raw_handle()),
        hStdOutput: HANDLE(stdout.as_raw_handle()),
        hStdError: HANDLE(stderr.as_raw_handle()),
        ..Default::default()
    };
    let file: Vec<_> = program.as_os_str().encode_wide().chain(Some(0)).collect();
    let folder: Vec<_> = program
        .parent()
        .unwrap()
        .as_os_str()
        .encode_wide()
        .chain(Some(0))
        .collect();
    // Only a single protocol switch is accepted. Images and secrets use stdin.
    let mut args = String::from("plugin.exe");
    if let Some(arg) = arg {
        if !arg
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_=".contains(&b))
        {
            return Err(error("插件参数无效"));
        }
        args.push(' ');
        args.push_str(arg);
    }
    let mut args: Vec<_> = args.encode_utf16().chain(Some(0)).collect();
    let mut child = PROCESS_INFORMATION::default();
    unsafe {
        CreateProcessWithTokenW(
            token,
            CREATE_PROCESS_LOGON_FLAGS::default(),
            PCWSTR(file.as_ptr()),
            Some(PWSTR(args.as_mut_ptr())),
            CREATE_SUSPENDED | CREATE_NO_WINDOW,
            None,
            PCWSTR(folder.as_ptr()),
            &startup,
            &mut child,
        )?;
    }
    let process = unsafe { Owned::new(child.hProcess) };
    let thread = unsafe { Owned::new(child.hThread) };
    drop((stdin, stdout, stderr));
    if user::check_child(*process, token).is_err() || unsafe { ResumeThread(*thread) } == u32::MAX {
        terminate(*process);
        return Err(error("无法确认插件以普通用户权限运行，已停止启动"));
    }
    exchange(*process, input, output, data, TIMEOUT, output_limit(arg))
}

fn terminate(process: HANDLE) {
    unsafe {
        let _ = TerminateProcess(process, 1);
        WaitForSingleObject(process, 1000);
    }
}

fn communicate(
    mut cmd: Command,
    data: Vec<u8>,
    timeout: Duration,
    limit: usize,
) -> Result<Vec<u8>> {
    let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()?;
    let input = child.stdin.take().unwrap();
    let output = child.stdout.take().unwrap();
    exchange(
        HANDLE(child.as_raw_handle()),
        input,
        output,
        data,
        timeout,
        limit,
    )
}

fn exchange(
    process: HANDLE,
    mut input: impl Write + Send + 'static,
    output: impl Read + Send + 'static,
    data: Vec<u8>,
    timeout: Duration,
    limit: usize,
) -> Result<Vec<u8>> {
    let (tx, rx) = std::sync::mpsc::channel();
    let start = Instant::now();
    let io = (|| {
        thread::Builder::new()
            .name("plugin-input".into())
            .spawn(move || {
                let _ = input.write_all(&data);
            })?;
        thread::Builder::new()
            .name("plugin-output".into())
            .spawn(move || {
                let mut buf = Vec::new();
                let result = output
                    .take((limit + 1) as u64)
                    .read_to_end(&mut buf)
                    .map(|_| buf);
                let _ = tx.send(result);
            })?;
        let buf = rx
            .recv_timeout(timeout)
            .map_err(|_| error("插件响应超时"))??;
        if buf.len() > limit {
            return Err(error("插件返回的内容过长"));
        }
        let remaining = timeout.saturating_sub(start.elapsed()).as_millis() as u32;
        let mut code = 0;
        unsafe {
            match WaitForSingleObject(process, remaining) {
                WAIT_OBJECT_0 => GetExitCodeProcess(process, &mut code)?,
                WAIT_TIMEOUT => return Err(error("插件未按时退出")),
                _ => return Err(Error::from_thread()),
            }
        }
        if code != 0 {
            return Err(plugin_failure(&buf));
        }
        Ok(buf)
    })();
    if io.is_err() {
        terminate(process);
    }
    io
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugin_failures_accept_only_short_single_line_messages() {
        assert_eq!(
            plugin_failure(br#"{"error":"Check API key"}"#).message(),
            "Check API key"
        );
        for reply in [
            b"".as_slice(),
            br#"{"error":"line\nbreak"}"#,
            br#"{"text":"ok"}"#,
        ] {
            assert_eq!(plugin_failure(reply).message(), "插件运行失败");
        }
    }

    #[test]
    fn plugin_failure_and_timeout_are_bounded() {
        if std::env::var_os("ST_PLUGIN_TIMEOUT_PROBE").is_some() {
            thread::sleep(Duration::from_secs(10));
            return;
        }
        // Launch the test harness as a benign child. Its human-readable report is not JSON.
        let mut invalid = Command::new(std::env::current_exe().unwrap());
        invalid.arg("--list");
        let raw = communicate(invalid, vec![], Duration::from_secs(5), 65536).unwrap();
        assert!(text(&raw).is_err());
        let mut stalled = Command::new(std::env::current_exe().unwrap());
        stalled
            .args([
                "--exact",
                "plugins::runtime::tests::plugin_failure_and_timeout_are_bounded",
            ])
            .env("ST_PLUGIN_TIMEOUT_PROBE", "1");
        let start = Instant::now();
        assert!(communicate(stalled, vec![], Duration::from_millis(100), 65536).is_err());
        assert!(start.elapsed() < Duration::from_secs(4));
    }
}
