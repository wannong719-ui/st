//! A session owns one ordinary-user child. The only capture input is a desktop
//! rectangle. Never read, open or execute a path supplied by the plugin.
use super::{Manager, User, configuration, error, package, protocol, runtime, worker};
use std::{
    io::{Read, Write},
    os::windows::io::AsRawHandle,
    process::{Child, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU8, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::{HANDLE, RECT},
        System::JobObjects::*,
    },
    core::{Owned, Result},
};

pub(crate) fn supports(id: &str) -> bool {
    matches!(id, "st.recording" | "st.scroll")
}

pub(super) fn check_settings(id: &str, schema: &configuration::Schema) -> Result<()> {
    if supports(id) && (schema.test || schema.fields.iter().any(|f| f.fetch)) {
        return Err(error("交互插件不支持后台测试或获取选项"));
    }
    Ok(())
}

#[derive(Default)]
struct Signals {
    command: AtomicU8,
    stopped: AtomicBool,
}

#[derive(Clone, Default)]
pub(crate) struct Control(Arc<Signals>);
impl Control {
    pub fn stop(&self) {
        self.0.command.fetch_max(1, Ordering::Relaxed);
    }
    pub fn cancel(&self) {
        self.0.command.store(2, Ordering::Relaxed);
    }
    pub(super) fn current(&self) -> u8 {
        self.0.command.load(Ordering::Relaxed)
    }

    // A stop request can precede the last frame. Only a validated "stopped"
    // event releases the screen for another capture. Keep the preview alive.
    pub(crate) fn stopped(&self) -> bool {
        self.0.stopped.load(Ordering::Relaxed)
    }
    pub(super) fn mark_stopped(&self) {
        self.0.stopped.store(true, Ordering::Relaxed);
    }
    fn poll(&self, just_stopped: bool) -> Result<u8> {
        if just_stopped {
            self.mark_stopped();
        }
        Ok(self.current())
    }
}

// Each preview keeps its own child and result. Only the newest session can
// still be capturing, since stopped is irreversible and launches are serialized.
#[derive(Default)]
pub(crate) struct Sessions(Vec<(Control, crate::Pending<()>)>);

impl Sessions {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn capturing(&self) -> bool {
        self.0.last().is_some_and(|(control, _)| !control.stopped())
    }

    pub fn add(&mut self, control: Control, task: crate::Pending<()>) {
        debug_assert!(!self.capturing());
        self.0.push((control, task));
    }

    // Never choose an arbitrary preview for the tray's discard command.
    pub fn tray_target(&self) -> Option<&Control> {
        let (control, _) = self.0.last()?;
        (self.len() == 1 || !control.stopped()).then_some(control)
    }

    pub fn reap(&mut self, mut on_error: impl FnMut(windows::core::Error)) {
        self.0.retain(|(_, task)| match task.take_result() {
            None => true,
            Some(result) => {
                if let Err(error) = result {
                    on_error(error);
                }
                false
            }
        });
    }

    pub fn shutdown(&mut self) {
        // Signal all children before waiting for any one of them.
        for (control, _) in &self.0 {
            control.cancel();
        }
        for (_, task) in self.0.drain(..) {
            let _ = task.worker.join();
        }
    }
}

fn start(bounds: RECT, settings: &configuration::Values) -> Result<Vec<u8>> {
    configuration::encode(settings)?;
    let width = bounds.right.checked_sub(bounds.left).filter(|n| *n > 0);
    let height = bounds.bottom.checked_sub(bounds.top).filter(|n| *n > 0);
    let (Some(width), Some(height)) = (width, height) else {
        return Err(error("请框选有效的屏幕区域"));
    };
    #[derive(serde::Serialize)]
    struct Region {
        x: i32,
        y: i32,
        width: i32,
        height: i32,
    }
    #[derive(serde::Serialize)]
    struct Start<'a> {
        r#type: &'static str,
        bytes: u32,
        settings: &'a configuration::Values,
        region: Region,
    }
    let data = serde_json::to_vec(&Start {
        r#type: "start",
        bytes: 0,
        settings,
        region: Region {
            x: bounds.left,
            y: bounds.top,
            width,
            height,
        },
    })
    .map_err(error)?;
    if data.len() > protocol::HEADER {
        return Err(error("插件配置过大"));
    }
    Ok(data)
}

impl Manager {
    pub(crate) fn interact(
        &self,
        id: &str,
        bounds: RECT,
        control: Control,
        light: bool,
    ) -> Result<()> {
        if !supports(id) {
            return Err(error("不支持此交互插件"));
        }
        let mut settings = if self.configurable(id) {
            self.schema(id)?
                .prepare(&configuration::load(id)?.unwrap_or_default())?
        } else {
            Default::default()
        };
        if id == "st.recording" {
            settings.insert(
                "st_appearance".into(),
                if light { "light" } else { "dark" }.into(),
            );
        }
        let data = start(bounds, &settings)?;
        #[cfg(st_channel = "dev")]
        if let Some(local) = &self.local {
            return run(local.command(id)?, data, &mut |stopped| {
                control.poll(stopped)
            });
        }
        let expected = self.installed.get(id).ok_or_else(|| error("插件未安装"))?;
        let user = User::current()?;
        let bytes = user.files(|| {
            package::read(
                &Self::directory()?.join(format!("{id}.stplugin")),
                package::limit(id),
            )
        })?;
        if let Some(token) = user.token() {
            return worker::request(&user, token, expected, bytes, data, Some(&control)).map(drop);
        }
        let (command, _dir) = runtime::signed_command(bytes, expected)?;
        run(command, data, &mut |stopped| control.poll(stopped))
    }
}

const TICK: Duration = Duration::from_millis(50);
const READY: Duration = Duration::from_secs(10);
const IDLE: Duration = Duration::from_secs(15);
const EXIT: Duration = Duration::from_secs(3);

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Event {
    #[serde(rename = "type")]
    kind: String,
    bytes: usize,
    #[serde(default)]
    message: String,
}

#[derive(PartialEq, Eq, Clone, Copy, Debug)]
enum State {
    Starting,
    Ready,
    Recording,
    Paused,
    Stopped,
    Done,
}

impl State {
    fn next(self, data: &[u8]) -> Result<Self> {
        use State::*;
        let e: Event = serde_json::from_slice(data).map_err(error)?;
        if e.bytes != 0 || (e.kind != "error" && !e.message.is_empty()) || self == Done {
            return Err(error("无效的交互插件消息"));
        }
        Ok(match (self, e.kind.as_str()) {
            (Starting, "ready") => Ready,
            (Ready, "recording") | (Paused, "resumed") => Recording,
            (Recording, "paused") => Paused,
            (Recording | Paused, "stopped") => Stopped,
            (Stopped, "completed") | (_, "cancelled") => Done,
            (_, "heartbeat") if self != Starting => self,
            (_, "error") => {
                return Err(error(
                    if e.message.is_empty()
                        || e.message.chars().count() > 160
                        || e.message.contains(char::is_control)
                    {
                        "交互插件运行失败"
                    } else {
                        &e.message
                    },
                ));
            }
            _ => return Err(error("交互插件状态顺序无效")),
        })
    }
}

fn send(out: &mut impl Write, data: &[u8]) -> std::io::Result<()> {
    out.write_all(&(data.len() as u32).to_le_bytes())?;
    out.write_all(data)?;
    out.flush()
}

fn receive(input: &mut impl Read) -> Result<Option<Vec<u8>>> {
    let mut prefix = [0; 4];
    if input.read(&mut prefix[..1])? == 0 {
        return Ok(None);
    }
    input.read_exact(&mut prefix[1..])?;
    let n = u32::from_le_bytes(prefix) as usize;
    if !(1..=2048).contains(&n) {
        return Err(error("插件状态消息长度无效"));
    }
    let mut data = vec![0; n];
    input.read_exact(&mut data)?;
    Ok(Some(data))
}

// A blocked write, partial stdout frame, or inherited handle must not prevent
// cancellation. Close the job before joining the bounded pipe pumps.
fn attach(child: &Child) -> Result<Owned<HANDLE>> {
    unsafe {
        let job = Owned::new(CreateJobObjectW(None, None)?);
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        SetInformationJobObject(
            *job,
            JobObjectExtendedLimitInformation,
            (&raw const info).cast(),
            std::mem::size_of_val(&info) as u32,
        )?;
        AssignProcessToJobObject(*job, HANDLE(child.as_raw_handle()))?;
        Ok(job)
    }
}

pub(super) fn run(
    mut command: Command,
    data: Vec<u8>,
    control: &mut dyn FnMut(bool) -> Result<u8>,
) -> Result<()> {
    if control(false)? != 0 {
        return Ok(());
    }
    let mut child = command
        .arg("--st-v3")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let job = attach(&child).inspect_err(|_| {
        let _ = child.kill();
        let _ = child.wait();
    })?;
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let (tx, events) = mpsc::sync_channel(8);
    let (commands, rx) = mpsc::sync_channel::<Vec<u8>>(2);
    let mut commands = Some(commands);
    let writer = crate::spawn_task(
        "st-session-in",
        Box::new(move || {
            if send(&mut stdin, &data).is_ok() {
                for msg in rx {
                    if send(&mut stdin, &msg).is_err() {
                        break;
                    }
                }
            }
        }),
    )?;
    let reader = crate::spawn_task(
        "st-session-out",
        Box::new(move || {
            // Empty messages are forbidden on the wire. Reserve the empty
            // buffer for a clean EOF, distinct from a broken or truncated pipe.
            while let Ok(event) = receive(&mut stdout) {
                let done = event.is_none();
                if tx.send(event.unwrap_or_default()).is_err() || done {
                    break;
                }
            }
        }),
    )?;
    let result = (|| {
        let mut state = State::Starting;
        let mut just_stopped = false;
        let mut sent = 0;
        let mut deadline = Instant::now() + READY;
        let mut requested = None;
        let mut eof = false;
        loop {
            let now = Instant::now();
            if now >= deadline || requested.is_some_and(|limit| now >= limit) {
                return Err(error("交互插件响应超时，已结束进程"));
            }
            let action = control(std::mem::take(&mut just_stopped))?;
            if action > sent && state != State::Done && !(action == 1 && state == State::Stopped) {
                let msg: &[u8] = if action == 1 {
                    br#"{"type":"stop","bytes":0}"#
                } else {
                    br#"{"type":"cancel","bytes":0}"#
                };
                if let Some(tx) = &commands {
                    let _ = tx.try_send(msg.to_vec());
                }
                requested = Some(now + if action == 1 { READY } else { EXIT });
                sent = action;
            }
            if eof {
                if let Some(status) = child.try_wait()? {
                    return if status.success() {
                        Ok(())
                    } else {
                        Err(error("交互插件异常退出"))
                    };
                }
                std::thread::sleep(TICK);
                continue;
            }
            match events.recv_timeout(TICK) {
                Ok(data) if !data.is_empty() => {
                    let next = state.next(&data)?;
                    just_stopped = state != State::Stopped && next == State::Stopped;
                    state = next;
                    deadline = now
                        + if state == State::Done {
                            commands = None;
                            EXIT
                        } else {
                            IDLE
                        };
                    if state == State::Done || (state == State::Stopped && sent == 1) {
                        requested = None;
                    }
                }
                Ok(_) if state == State::Done => eof = true,
                Err(mpsc::RecvTimeoutError::Timeout) => (),
                _ => return Err(error("交互插件提前断开")),
            }
        }
    })();
    drop(job);
    drop(commands);
    drop(events);
    let _ = child.wait();
    let _ = reader.join();
    let _ = writer.join();
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Pending;

    #[test]
    fn previews_finish_out_of_order_without_unlocking_an_active_capture() -> Result<()> {
        let mut sessions = Sessions::default();
        let start = |sessions: &mut Sessions| -> Result<_> {
            assert!(!sessions.capturing());
            let control = Control::default();
            let (tx, rx) = mpsc::channel();
            let task = Pending::start("capture", None, Box::new(move || rx.recv().unwrap()))?;
            sessions.add(control.clone(), task);
            assert!(sessions.capturing());
            Ok((control, tx))
        };
        let (first, save) = start(&mut sessions)?;
        sessions.tray_target().unwrap().stop();
        assert!(sessions.capturing());
        first.mark_stopped();
        assert!(sessions.tray_target().unwrap().stopped());

        let (second, fail) = start(&mut sessions)?;
        second.mark_stopped();
        assert!(sessions.tray_target().is_none());
        let (third, finish) = start(&mut sessions)?;
        sessions.tray_target().unwrap().stop();
        assert_eq!(
            (first.current(), second.current(), third.current()),
            (1, 0, 1)
        );

        let deadline = Instant::now() + EXIT;
        let mut errors = vec![];
        fail.send(Err(error("预览异常退出"))).unwrap();
        while errors.is_empty() {
            assert!(Instant::now() < deadline);
            sessions.reap(|e| errors.push(e.message()));
            std::thread::yield_now();
        }
        assert_eq!(errors, ["预览异常退出"]);
        assert_eq!(sessions.len(), 2);
        assert!(sessions.capturing());
        third.mark_stopped();
        assert!(sessions.tray_target().is_none());
        save.send(Ok(())).unwrap();
        finish.send(Ok(())).unwrap();
        while !sessions.is_empty() {
            assert!(Instant::now() < deadline);
            sessions.reap(|e| panic!("{e}"));
            std::thread::yield_now();
        }
        assert!(sessions.tray_target().is_none());
        Ok(())
    }

    #[test]
    fn shutdown_cancels_previews_and_capture_before_joining() -> Result<()> {
        let mut sessions = Sessions::default();
        let first = Control::default();
        let second = Control::default();
        let active = second.clone();
        let (tx, rx) = mpsc::channel();
        let task = Pending::start(
            "preview",
            None,
            Box::new(move || {
                let deadline = Instant::now() + EXIT;
                while active.current() != 2 && Instant::now() < deadline {
                    std::thread::sleep(TICK);
                }
                tx.send(active.current()).unwrap();
                Ok(())
            }),
        )?;
        sessions.add(first.clone(), task);
        first.mark_stopped();
        sessions.add(
            second,
            Pending::start("capture", None, Box::new(|| Ok(())))?,
        );
        sessions.shutdown();
        assert_eq!(first.current(), 2);
        assert_eq!(rx.try_recv().unwrap(), 2);
        assert_eq!(sessions.len(), 0);
        Ok(())
    }

    fn bounds() -> RECT {
        RECT {
            left: -1920,
            top: -50,
            right: -1280,
            bottom: 430,
        }
    }

    #[test]
    fn sends_only_physical_region_and_settings() -> Result<()> {
        let mut settings = configuration::Values::new();
        settings.insert("format".into(), "gif".into());
        let data = start(bounds(), &settings)?;
        let value: serde_json::Value = serde_json::from_slice(&data).unwrap();
        assert_eq!(
            value,
            serde_json::json!({
                "type":"start","bytes":0,"settings":{"format":"gif"},
                "region":{"x":-1920,"y":-50,"width":640,"height":480}
            })
        );
        assert!(start(RECT::default(), &settings).is_err());
        assert!(
            start(
                RECT {
                    left: i32::MIN,
                    right: i32::MAX,
                    ..bounds()
                },
                &settings
            )
            .is_err()
        );
        Ok(())
    }

    #[test]
    fn restricts_status_order_payloads_and_termination() -> Result<()> {
        let mut state = State::Starting;
        for kind in [
            "ready",
            "recording",
            "paused",
            "heartbeat",
            "resumed",
            "stopped",
            "completed",
        ] {
            let data = format!(r#"{{"type":"{kind}","bytes":0}}"#);
            state = state.next(data.as_bytes())?;
        }
        assert_eq!(state, State::Done);
        for data in [
            r#"{"type":"completed","bytes":0}"#,
            r#"{"type":"heartbeat","bytes":0}"#,
            r#"{"type":"ready","bytes":1}"#,
            r#"{"type":"ready","bytes":0,"path":"x.exe"}"#,
            r#"{"type":"cancelled","type":"ready","bytes":0}"#,
        ] {
            assert!(State::Starting.next(data.as_bytes()).is_err());
        }
        let cancel = br#"{"type":"cancelled","bytes":0}"#;
        assert_eq!(State::Paused.next(cancel)?, State::Done);
        assert!(state.next(cancel).is_err());
        assert!(receive(&mut &u32::MAX.to_le_bytes()[..]).is_err());
        assert!(receive(&mut &[2, 0, 0, 0, 1][..]).is_err());
        let control = Control::default();
        let session = control.clone();
        assert!(!session.stopped());
        control.stop();
        assert_eq!(control.poll(false)?, 1);
        assert!(!session.stopped());
        assert_eq!(control.poll(true)?, 1);
        assert!(session.stopped());
        control.cancel();
        control.stop();
        assert_eq!(control.current(), 2);
        Ok(())
    }

    #[test]
    fn rejects_incomplete_child() -> Result<()> {
        use std::os::windows::process::CommandExt;
        let mut cmd = Command::new("cmd.exe");
        cmd.creation_flags(windows::Win32::System::Threading::CREATE_NO_WINDOW.0)
            .args(["/D", "/C", "exit", "0"]);
        assert!(run(cmd, start(bounds(), &Default::default())?, &mut |_| Ok(0)).is_err());
        Ok(())
    }

    #[test]
    fn cancel_kills_a_child_stalled_mid_header() -> Result<()> {
        use std::os::windows::process::CommandExt;
        let mut cmd = Command::new("powershell.exe");
        cmd.creation_flags(windows::Win32::System::Threading::CREATE_NO_WINDOW.0)
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "[Console]::OpenStandardOutput().WriteByte(10); Start-Sleep -Seconds 60; #",
            ]);
        let now = Instant::now();
        let err = run(cmd, vec![b' '; protocol::HEADER], &mut |_| {
            Ok(if now.elapsed() > Duration::from_millis(500) {
                2
            } else {
                0
            })
        })
        .unwrap_err();
        assert!(err.message().contains("超时"));
        assert!(now.elapsed() < READY);
        Ok(())
    }

    #[cfg(st_channel = "dev")]
    #[test]
    #[ignore = "requires the st-plugins protocol session example"]
    fn development_session() -> Result<()> {
        let file = std::path::Path::new("../st-plugins/plugins/common/protocol/interactive.toml");
        let manager = Manager::local(file)?;
        let now = Instant::now();
        manager.interact("st.recording", bounds(), Control::default(), false)?;
        assert!(now.elapsed() >= Duration::from_secs(20));
        Ok(())
    }
}
