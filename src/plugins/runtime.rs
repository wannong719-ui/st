use super::{Manifest, error, package};
use crate::{capture::Frame, output};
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

pub fn run(path: &Path, expected: &Manifest, frame: Frame) -> Result<String> {
    super::require_normal_user()?;
    let bytes = package::read(path, package::MAX_PACKAGE)?;
    let (manifest, exe) = package::inspect(&bytes, None)?;
    if &manifest != expected {
        return Err(error("插件已变更，请重新打开 ST"));
    }
    let dir = tempfile::Builder::new().prefix("st-plugin-").tempdir()?;
    let program = dir.path().join("plugin.exe");
    fs::write(&program, exe)?;
    let png = output::png_bytes(&frame)?;
    let mut command = Command::new(&program);
    command
        .current_dir(dir.path())
        .stderr(Stdio::null())
        .creation_flags(0x08000000); // CREATE_NO_WINDOW
    communicate(command, png, Duration::from_secs(20))
}

pub(super) fn communicate(mut cmd: Command, png: Vec<u8>, timeout: Duration) -> Result<String> {
    let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()?;
    let mut input = child.stdin.take().unwrap();
    let output = child.stdout.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let start = Instant::now();
    let io = (|| {
        thread::Builder::new()
            .name("plugin-input".into())
            .spawn(move || {
                let _ = input.write_all(&png);
            })?;
        thread::Builder::new()
            .name("plugin-output".into())
            .spawn(move || {
                let mut buf = Vec::new();
                let result = output.take(65537).read_to_end(&mut buf).map(|_| buf);
                let _ = tx.send(result);
            })?;
        let buf = rx
            .recv_timeout(timeout)
            .map_err(|_| error("插件响应超时"))??;
        if buf.len() > 65536 {
            return Err(error("插件返回的内容过长"));
        }
        loop {
            if let Some(status) = child.try_wait()? {
                if !status.success() {
                    return Err(error("插件运行失败"));
                }
                break;
            }
            if start.elapsed() >= timeout {
                return Err(error("插件未按时退出"));
            }
            thread::sleep(Duration::from_millis(20));
        }
        #[derive(serde::Deserialize)]
        struct Reply {
            text: String,
        }
        let reply: Reply = serde_json::from_slice(&buf).map_err(|_| error("插件返回了无效数据"))?;
        if reply.text.contains('\0') {
            return Err(error("插件输出包含无效字符"));
        }
        Ok(reply.text)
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
    fn plugin_failure_and_timeout_are_bounded() {
        if std::env::var_os("ST_PLUGIN_TIMEOUT_PROBE").is_some() {
            thread::sleep(Duration::from_secs(10));
            return;
        }
        // Launch the test harness as a benign child. Its human-readable report is not JSON.
        let mut invalid = Command::new(std::env::current_exe().unwrap());
        invalid.arg("--list");
        assert!(communicate(invalid, vec![], Duration::from_secs(5)).is_err());
        let mut stalled = Command::new(std::env::current_exe().unwrap());
        stalled
            .args([
                "--exact",
                "plugins::runtime::tests::plugin_failure_and_timeout_are_bounded",
            ])
            .env("ST_PLUGIN_TIMEOUT_PROBE", "1");
        let start = Instant::now();
        assert!(communicate(stalled, vec![], Duration::from_millis(100)).is_err());
        assert!(start.elapsed() < Duration::from_secs(4));
    }
}
