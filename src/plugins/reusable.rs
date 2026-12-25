//! A single short-lived, sequential watermark worker. Never starts elevated.
//! The zero-capacity channel hands a request only to a live, idle worker.
use super::{Manager, WATERMARK, error, package, protocol, runtime};
use std::{
    io::{Read, Write},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver, SyncSender},
    },
    time::Duration,
};
use windows::core::Result;

const IDLE: Duration = Duration::from_secs(30);
#[derive(Default)]
pub(super) struct Session(Mutex<Option<Worker>>);
struct Worker {
    jobs: Option<SyncSender<Vec<u8>>>,
    replies: Receiver<std::io::Result<Vec<u8>>>,
    io: Option<std::thread::JoinHandle<()>>,
    child: Arc<Mutex<Child>>,
}

fn exchange(
    input: &mut impl Write,
    output: &mut impl Read,
    data: Vec<u8>,
) -> std::io::Result<Vec<u8>> {
    input.write_all(&(data.len() as u32).to_le_bytes())?;
    for part in data.chunks(64 * 1024) {
        input.write_all(part)?;
    }
    let bad = || std::io::Error::from(std::io::ErrorKind::InvalidData);
    let mut len = [0; 4];
    output.read_exact(&mut len)?;
    let n = u32::from_le_bytes(len) as usize;
    if !(1..=protocol::HEADER).contains(&n) {
        return Err(bad());
    }
    let mut raw = vec![0; 4 + n];
    raw[..4].copy_from_slice(&len);
    output.read_exact(&mut raw[4..])?;
    let bytes = protocol::stream_size(&raw[4..]).ok_or_else(bad)?;
    // Reuse the sent frame for the same-size BGRA response. Read the
    // bounded payload in place without clearing a second full image.
    let used = raw.len() + bytes;
    let mut reply = if data.capacity() >= used {
        data
    } else {
        vec![0; used]
    };
    reply.resize(used, 0);
    reply[..raw.len()].copy_from_slice(&raw);
    output.read_exact(&mut reply[raw.len()..])?;
    Ok(reply)
}

impl Worker {
    fn start(mut command: Command, dir: Option<tempfile::TempDir>) -> Result<Self> {
        let mut child = command
            .arg("--st-stream-v3")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let mut input = child.stdin.take().unwrap();
        let mut output = child.stdout.take().unwrap();
        let child = Arc::new(Mutex::new(child));
        let process = child.clone();
        // Only one request can hold the session lock. A timed-out worker
        // is discarded together with its reply channel.
        let (jobs, rx) = mpsc::sync_channel(0);
        let (reply, replies) = mpsc::channel();
        let io = std::thread::Builder::new()
            .name("watermark-io".into())
            .spawn(move || {
                while let Ok(data) = rx.recv_timeout(IDLE) {
                    let result = exchange(&mut input, &mut output, data);
                    let failed = result.is_err();
                    if reply.send(result).is_err() || failed {
                        break;
                    }
                }
                drop(input);
                let mut child = process.lock().unwrap();
                let _ = child.kill();
                let _ = child.wait();
                drop(dir);
            })?;
        Ok(Self {
            jobs: Some(jobs),
            replies,
            child,
            io: Some(io),
        })
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.jobs.take();
        // Serial requests hold the session lock until the response or timeout.
        // Wait for the idle loop to release the executable and its temporary folder.
        if let Some(io) = self.io.take() {
            let _ = io.join();
        }
    }
}

impl Manager {
    fn watermark_worker(&self) -> Result<Worker> {
        #[cfg(st_channel = "dev")]
        if let Some(local) = &self.local {
            return Worker::start(local.command(WATERMARK)?, None);
        }
        let manifest = self
            .installed
            .get(WATERMARK)
            .ok_or_else(|| error("水印插件未安装"))?;
        let path = Self::directory()?.join(format!("{WATERMARK}.stplugin"));
        let bytes = package::read(&path, package::MAX_PACKAGE)?;
        let (cmd, dir) = runtime::signed_command(bytes, manifest)?;
        Worker::start(cmd, Some(dir))
    }

    pub(super) fn watermark_request(&self, id: &str, data: Vec<u8>) -> Result<Vec<u8>> {
        // Retain the existing restricted-token broker for an elevated ST.
        if id != WATERMARK || crate::admin::elevated() {
            return self.invoke(id, data);
        }
        let mut slot = self.layers.session.0.lock().unwrap();
        let mut job = data;
        if let Some(worker) = slot.as_ref() {
            match worker.jobs.as_ref().unwrap().send(job) {
                Ok(()) => return finish(&mut slot),
                Err(e) => job = e.0,
            }
        }
        let worker = self.watermark_worker()?;
        worker
            .jobs
            .as_ref()
            .unwrap()
            .send(job)
            .map_err(|_| error("无法启动水印插件"))?;
        *slot = Some(worker);
        finish(&mut slot)
    }
}

fn finish(slot: &mut Option<Worker>) -> Result<Vec<u8>> {
    let result = slot
        .as_ref()
        .unwrap()
        .replies
        .recv_timeout(runtime::TIMEOUT)
        .map_err(|_| error("水印插件未响应"))
        .and_then(|r| {
            r.map_err(|err| match err.kind() {
                std::io::ErrorKind::InvalidData => error("水印插件响应格式无效"),
                _ => err.into(),
            })
        });
    if result.is_err()
        && let Some(worker) = slot.take()
    {
        let _ = worker.child.lock().unwrap().kill();
    }
    result
}

#[test]
fn stream_rejects_invalid_frames_before_reading_the_body() {
    for header in [
        r#"{"type":"progress","percent":25,"bytes":0}"#,
        r#"{"type":"layer","bytes":67108865}"#,
        r#"{"type":"bgra","bytes":0}"#,
        r#"{"type":"image","bytes":1}"#,
        r#"{"type":"text","value":"ok","bytes":1}"#,
    ] {
        let mut frame = (header.len() as u32).to_le_bytes().to_vec();
        frame.extend(header.as_bytes());
        let err = exchange(&mut vec![], &mut frame.as_slice(), vec![0]).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    }
}

#[cfg(all(test, st_channel = "dev"))]
#[test]
#[ignore = "30-second idle check with a local plugin"]
fn idle_worker_exits_and_restarts() -> Result<()> {
    super::configure(&[
        "st".into(),
        "--dev-plugins".into(),
        std::env::var("ST_DEV_TEST_CONFIG").unwrap(),
    ])?;
    let manager = Manager::load()?;
    let mut values = manager.schema(WATERMARK)?.prepare(&Default::default())?;
    values.insert("hidden".into(), "true".into());
    let src = crate::output::from_image(image::DynamicImage::ImageRgba8(
        image::RgbaImage::from_pixel(640, 400, image::Rgba([255; 4])),
    ))?;
    let worker = || {
        manager
            .layers
            .session
            .0
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .child
            .clone()
    };
    let marked = manager.apply_watermark(WATERMARK, &src, &values)?;
    let first = worker();
    manager.extract_watermark(WATERMARK, &marked)?;
    assert!(Arc::ptr_eq(&first, &worker()));
    std::thread::sleep(IDLE + Duration::from_secs(1));
    assert!(first.lock().unwrap().try_wait()?.is_some());
    manager.extract_watermark(WATERMARK, &marked)?;
    assert!(!Arc::ptr_eq(&first, &worker()));
    Ok(())
}
