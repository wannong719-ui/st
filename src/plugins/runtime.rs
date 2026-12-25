use super::{Manifest, User, error, package, protocol};

use std::{
    fs,
    io::{Read, Write},
    os::windows::{io::AsRawHandle, process::CommandExt},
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
    core::{Error, Result},
};

pub(super) const TIMEOUT: Duration = Duration::from_secs(20);

pub(super) fn timeout(id: &str) -> Duration {
    // Medium processes dense screenshots line by line on the CPU.
    if id == super::PADDLE_MEDIUM {
        Duration::from_secs(60)
    } else {
        TIMEOUT
    }
}

pub fn installed(path: &Path, expected: &Manifest, data: Vec<u8>) -> Result<Vec<u8>> {
    let user = User::current()?;
    let bytes = user.files(|| package::read(path, package::limit(&expected.id)))?;
    if let Some(token) = user.token() {
        return super::worker::request(&user, token, expected, bytes, data, None);
    }
    run_signed(bytes, expected, data)
}

pub(super) fn run_signed(bytes: Vec<u8>, expected: &Manifest, data: Vec<u8>) -> Result<Vec<u8>> {
    let (command, _dir) = signed_command(bytes, expected)?;
    invoke(
        &expected.id,
        command,
        data,
        expected.output == "image",
        expected.capability,
    )
}

pub(super) fn signed_command(
    bytes: Vec<u8>,
    expected: &Manifest,
) -> Result<(Command, tempfile::TempDir)> {
    if crate::admin::elevated() {
        return Err(error("无法以普通用户身份运行插件"));
    }
    let (manifest, exe) = package::inspect(&bytes, None)?;
    drop(bytes);
    if &manifest != expected {
        return Err(error("插件已变更，请重新打开 ST"));
    }
    temporary_command(exe)
}

pub(super) fn temporary_command(exe: Vec<u8>) -> Result<(Command, tempfile::TempDir)> {
    let dir = tempfile::Builder::new().prefix("st-plugin-").tempdir()?;
    let program = dir.path().join("plugin.exe");
    fs::File::create_new(&program)?.write_all(&exe)?;
    drop(exe);
    let mut command = Command::new(&program);
    command
        .current_dir(dir.path())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW.0);
    Ok((command, dir))
}

fn plugin_failure(buf: &[u8]) -> windows::core::Error {
    if let Ok(protocol::Reply::Failure(message)) = protocol::parse(buf) {
        return error(message);
    }
    error("插件运行失败")
}

pub(super) fn text(buf: &[u8]) -> Result<String> {
    Ok(text_reply(buf)?.text)
}

pub(super) fn text_reply(buf: &[u8]) -> Result<protocol::TextReply> {
    match protocol::parse(buf)? {
        protocol::Reply::Text(reply) => Ok(reply),
        _ => Err(error("插件未返回文字")),
    }
}

pub(super) fn invoke(
    id: &str,
    mut cmd: Command,
    data: Vec<u8>,
    image: bool,
    cap: super::Capability,
) -> Result<Vec<u8>> {
    cmd.arg("--st-v3");
    communicate(
        cmd,
        data,
        if cap == super::Capability::Ocr && super::imports::key(id).is_some() {
            Duration::from_secs(60)
        } else {
            timeout(id)
        },
        protocol::max_output(image),
        super::imports::key(id).is_some(),
    )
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
    local: bool,
) -> Result<Vec<u8>> {
    let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()?;
    let _job = local
        .then(|| super::interactive::attach(&child))
        .transpose()
        .inspect_err(|_| {
            let _ = child.kill();
            let _ = child.wait();
        })?;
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
                for part in data.chunks(64 * 1024) {
                    if input.write_all(part).is_err() {
                        break;
                    }
                }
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
            #[cfg(test)]
            eprintln!("Plugin exit {code:#x}, output bytes {}", buf.len());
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
        let failure = |message: &str| {
            let header = serde_json::to_vec(&serde_json::json!({"type":"error","message":message,"code":"INVALID_CONFIG","retryable":false,"bytes":0})).unwrap();
            plugin_failure(&[&(header.len() as u32).to_le_bytes()[..], &header].concat()).message()
        };
        assert_eq!(failure("Check API key"), "Check API key");
        assert_eq!(failure("line\nbreak"), "插件运行失败");
        assert_eq!(
            plugin_failure(br#"{"error":"legacy"}"#).message(),
            "插件运行失败"
        );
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
        let raw = communicate(invalid, vec![], Duration::from_secs(5), 65536, true).unwrap();
        assert!(text(&raw).is_err());
        let mut stalled = Command::new(std::env::current_exe().unwrap());
        stalled
            .args([
                "--exact",
                "plugins::runtime::tests::plugin_failure_and_timeout_are_bounded",
            ])
            .env("ST_PLUGIN_TIMEOUT_PROBE", "1");
        let start = Instant::now();
        assert!(communicate(stalled, vec![], Duration::from_millis(100), 65536, true).is_err());
        assert!(start.elapsed() < Duration::from_secs(4));
    }
}
