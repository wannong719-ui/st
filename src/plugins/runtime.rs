use super::{Manifest, error, package};

use std::{
    fs,
    io::{Read, Write},
    os::windows::process::CommandExt,
    path::Path,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use windows::core::Result;

pub fn installed(
    path: &Path,
    expected: &Manifest,
    arg: Option<&str>,
    data: Vec<u8>,
) -> Result<Vec<u8>> {
    super::require_normal_user()?;
    let bytes = package::read(path, package::MAX_PACKAGE)?;
    let (manifest, exe) = package::inspect(&bytes, None)?;
    if &manifest != expected {
        return Err(error("插件已变更，请重新打开 ST"));
    }
    let dir = tempfile::Builder::new().prefix("st-plugin-").tempdir()?;
    let program = dir.path().join("plugin.exe");
    fs::write(&program, exe)?;
    let mut command = Command::new(&program);
    command
        .current_dir(dir.path())
        .stderr(Stdio::null())
        .creation_flags(0x08000000); // CREATE_NO_WINDOW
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
    let limit = if arg == Some("--st-layout") {
        2 * 1024 * 1024
    } else {
        65536
    };
    communicate(cmd, data, Duration::from_secs(20), limit)
}

fn communicate(
    mut cmd: Command,
    data: Vec<u8>,
    timeout: Duration,
    limit: usize,
) -> Result<Vec<u8>> {
    let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()?;
    let mut input = child.stdin.take().unwrap();
    let output = child.stdout.take().unwrap();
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
        loop {
            if let Some(status) = child.try_wait()? {
                if !status.success() {
                    return Err(plugin_failure(&buf));
                }
                break;
            }
            if start.elapsed() >= timeout {
                return Err(error("插件未按时退出"));
            }
            thread::sleep(Duration::from_millis(20));
        }
        Ok(buf)
    })();
    if io.is_err() {
        let _ = child.kill();
        let _ = child.wait();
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
