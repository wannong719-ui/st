//! A one-shot ST process started by the desktop owns all plugin execution.
//! Only a random pipe name crosses the command line. The worker accepts
//! signed packages, never an executable path or an arbitrary command.
use super::{Manifest, User, error, interactive, package, runtime, user};
use std::{
    ffi::OsString,
    fs::{File, OpenOptions},
    io::{Read, Write},
    os::windows::{
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle},
    },
    thread,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::{ERROR_PIPE_CONNECTED, ERROR_PIPE_LISTENING, HANDLE},
        Storage::FileSystem::{
            FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX, SECURITY_IDENTIFICATION,
        },
        System::{
            Com::{COINIT_APARTMENTTHREADED, CoCreateGuid, CoInitializeEx},
            Pipes::*,
            Threading::{
                GetCurrentProcess, OpenProcess, PROCESS_NAME_WIN32,
                PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
            },
        },
    },
    core::{Error, Owned, PCWSTR, PWSTR, Result},
};

pub(crate) const FLAG: &str = "--st-plugin-worker";
const CONNECT: Duration = Duration::from_secs(8);
const TRANSFER: Duration = Duration::from_secs(10);
use super::protocol::{MAX_INPUT, max_output};
// Internal worker-to-host status. The plugin protocol remains unchanged.
// 0 and 1 are final success/error replies. This one has no trailing payload.
const CAPTURE_STOPPED: u8 = 2;
const MAX_HEADER: usize = 16384;
const MAX_ERROR: usize = 1024;
// A nonblocking write larger than the pipe quota can succeed with zero bytes.
const CHUNK: usize = 64 * 1024;

fn pipe_name(id: &str) -> Result<String> {
    if id.len() != 32 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(error("插件会话标识无效"));
    }
    Ok(format!(r"\\.\pipe\ST.Plugin.{id}"))
}

struct Pipe {
    file: File,
    deadline: Instant,
}

fn image_path(process: HANDLE) -> Result<Vec<u16>> {
    let mut path = vec![0u16; 32768];
    let mut size = path.len() as u32;
    unsafe {
        QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(path.as_mut_ptr()),
            &mut size,
        )?;
    }
    path.truncate(size as usize);
    Ok(path)
}

impl Pipe {
    fn listen(id: &str) -> Result<Self> {
        let name: Vec<_> = pipe_name(id)?.encode_utf16().chain(Some(0)).collect();
        let file = unsafe {
            let handle = CreateNamedPipeW(
                PCWSTR(name.as_ptr()),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
                PIPE_NOWAIT | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                1024 * 1024,
                CHUNK as u32,
                0,
                None,
            );
            if handle.is_invalid() {
                return Err(Error::from_thread());
            }
            File::from_raw_handle(handle.0)
        };
        Ok(Self {
            file,
            deadline: Instant::now() + CONNECT,
        })
    }

    fn open(id: &str) -> Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .security_qos_flags(SECURITY_IDENTIFICATION.0)
            .open(pipe_name(id)?)?;
        unsafe {
            SetNamedPipeHandleState(HANDLE(file.as_raw_handle()), Some(&PIPE_NOWAIT), None, None)?
        };
        Ok(Self {
            file,
            deadline: Instant::now() + CONNECT + TRANSFER,
        })
    }

    fn wait(&self) -> Result<()> {
        if Instant::now() >= self.deadline {
            return Err(error("等待普通权限插件进程超时，请以普通用户身份重启 ST"));
        }
        thread::sleep(Duration::from_millis(5));
        Ok(())
    }

    fn accept(&mut self, token: HANDLE, cancel: runtime::Check) -> Result<()> {
        let handle = HANDLE(self.file.as_raw_handle());
        loop {
            runtime::check(cancel)?;
            match unsafe { ConnectNamedPipe(handle, None) } {
                Ok(()) => break,
                Err(e) if e.code() == ERROR_PIPE_CONNECTED.to_hresult() => break,
                Err(e) if e.code() == ERROR_PIPE_LISTENING.to_hresult() => self.wait()?,
                Err(e) => return Err(e),
            }
        }
        // Authenticate the peer before sending screen contents or configuration.
        let mut pid = 0;
        unsafe {
            GetNamedPipeClientProcessId(handle, &mut pid)?;
            let process = Owned::new(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid)?);
            user::check_child(*process, token)?;
            if image_path(*process)? != image_path(GetCurrentProcess())? {
                return Err(error("无法核对插件进程路径"));
            }
        }
        self.deadline = Instant::now() + TRANSFER;
        Ok(())
    }

    fn send(&mut self, bytes: &[u8]) -> Result<()> {
        self.send_checked(bytes, None)
    }

    fn send_checked(&mut self, bytes: &[u8], cancel: runtime::Check) -> Result<()> {
        let size = u32::try_from(bytes.len()).map_err(|_| error("插件数据过大"))?;
        for mut buf in [&size.to_le_bytes()[..], bytes] {
            while !buf.is_empty() {
                runtime::check(cancel)?;
                match self.file.write(&buf[..buf.len().min(CHUNK)])? {
                    0 => self.wait()?,
                    n => buf = &buf[n..],
                }
            }
        }
        Ok(())
    }

    fn available(&self) -> Result<usize> {
        let mut available = 0;
        unsafe {
            PeekNamedPipe(
                HANDLE(self.file.as_raw_handle()),
                None,
                0,
                None,
                Some(&mut available),
                None,
            )?;
        }
        Ok(available as usize)
    }

    fn read(&mut self, mut buf: &mut [u8]) -> Result<()> {
        while !buf.is_empty() {
            let available = self.available()?;
            if available == 0 {
                self.wait()?;
                continue;
            }
            let n = buf.len().min(available);
            self.file.read_exact(&mut buf[..n])?;
            buf = &mut buf[n..];
        }
        Ok(())
    }

    fn wait_for_session(&mut self, control: &interactive::Control) -> Result<Vec<u8>> {
        let mut sent = 0;
        let mut cancel_deadline = None;
        loop {
            if self.available()? != 0 {
                self.deadline = Instant::now() + TRANSFER;
                let status = self.receive(1)?;
                if status != [CAPTURE_STOPPED] {
                    return Ok(status);
                }
                if control.stopped() {
                    return Err(error("重复的采集停止消息"));
                }
                control.mark_stopped();
            }
            let action = control.current();
            if action > sent && !(action == 1 && control.stopped()) {
                self.deadline = Instant::now() + TRANSFER;
                self.send(&[action])?;
                sent = action;
                if action == 2 {
                    cancel_deadline = Some(self.deadline);
                }
            }
            if cancel_deadline.is_some_and(|limit| Instant::now() >= limit) {
                return Err(error("交互插件取消超时"));
            }
            thread::sleep(Duration::from_millis(50));
        }
    }

    fn receive(&mut self, limit: usize) -> Result<Vec<u8>> {
        let mut size = [0; 4];
        self.read(&mut size)?;
        let size = u32::from_le_bytes(size) as usize;
        if size > limit {
            return Err(error("插件数据过大"));
        }
        let mut bytes = vec![0; size];
        self.read(&mut bytes)?;
        Ok(bytes)
    }
}

fn launch(id: &str) -> Result<()> {
    // Each plugin task already runs on a dedicated thread.
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()? };
    let _apartment = crate::ComApartment;
    #[cfg(not(test))]
    let args = format!("{FLAG} {id}");
    #[cfg(test)]
    let args = format!("--ignored --exact plugins::worker::tests::desktop_entry --skip {id}");
    crate::admin::launch_normal(&args, true)
}

// The only package references accepted by the desktop worker are the three
// built-in OCR IDs. Resolve against this executable's registered installation,
// never a path supplied by the pipe peer. No data migration runs in a worker.
pub(super) fn installed_ocr(id: &str) -> Result<Option<std::path::PathBuf>> {
    if !crate::channel::STABLE
        || !matches!(
            id,
            super::PADDLE | super::PADDLE_TINY | super::PADDLE_MEDIUM
        )
    {
        return Ok(None);
    }
    Ok(crate::updates::install_dir()?.map(|dir| {
        dir.join("Data")
            .join("plugins")
            .join(format!("{id}.stplugin"))
    }))
}

pub(super) fn request(
    user: &User,
    token: HANDLE,
    expected: &Manifest,
    package: Vec<u8>,
    data: Vec<u8>,
    control: Option<&interactive::Control>,
    cancel: runtime::Check,
) -> Result<Vec<u8>> {
    if (expected.mode == "interactive") != control.is_some() {
        return Err(error("插件模式不匹配"));
    }
    if data.len() > MAX_INPUT {
        return Err(error("图片过大，请缩小截图范围"));
    }
    let id = format!("{:032x}", unsafe { CoCreateGuid()? }.to_u128());
    let mut pipe = user.files(|| Pipe::listen(&id)).map_err(|err| {
        crate::log_error("创建插件通信管道失败", &err);
        error("无法创建插件通信管道，请以普通用户身份重启 ST")
    })?;
    runtime::check(cancel)?;
    launch(&id).map_err(|err| {
        crate::log_error("通过桌面启动插件进程失败", &err);
        error("无法启动普通权限插件进程，请以普通用户身份重启 ST")
    })?;
    if let Err(err) = pipe.accept(token, cancel) {
        runtime::check(cancel)?;
        crate::log_error("连接或核对插件进程失败", &err);
        return Err(error(
            "无法连接同一账户的普通权限插件进程，请以普通用户身份重启 ST",
        ));
    }
    let header = serde_json::to_vec(expected).map_err(error)?;
    runtime::check(cancel)?;
    pipe.send(&header)?;
    pipe.send_checked(&package, cancel)?;
    drop(package);
    pipe.send_checked(&data, cancel)?;
    drop(data);
    // The normal-user worker enforces handshake, heartbeat and exit deadlines.
    // Closing either end also aborts the session on the other side.
    let status = if let Some(control) = control {
        pipe.wait_for_session(control)?
    } else {
        pipe.deadline = Instant::now() + runtime::timeout(&expected.id) + TRANSFER;
        // Dropping the host endpoint signals the ordinary-user worker.
        while cancel.is_some() && pipe.available()? == 0 {
            runtime::check(cancel)?;
            pipe.wait()?;
        }
        pipe.receive(1)?
    };
    match status.as_slice() {
        [0] if control.is_some() => pipe.receive(0),
        [0] => pipe.receive(max_output(expected.output == "image")),
        [1] => Err(error(String::from_utf8_lossy(&pipe.receive(MAX_ERROR)?))),
        _ => Err(error("插件进程返回了无效数据")),
    }
}

pub(crate) fn serve(mut args: impl Iterator<Item = OsString>) -> Result<()> {
    let id = args
        .next()
        .and_then(|s| s.into_string().ok())
        .ok_or_else(|| error("缺少插件会话标识"))?;
    if args.next().is_some() || User::current()?.token().is_some() || crate::admin::elevated() {
        return Err(error("插件进程必须以普通用户身份启动"));
    }
    let mut pipe = Pipe::open(&id)?;
    let expected: Manifest = serde_json::from_slice(&pipe.receive(MAX_HEADER)?).map_err(error)?;
    let mut bytes = pipe.receive(package::limit(&expected.id))?;
    let result = if expected.mode == "interactive" {
        let data = pipe.receive(super::protocol::HEADER)?;
        let (command, _dir) = runtime::signed_command(bytes, &expected)?;
        let mut requested = 0;
        interactive::run(command, data, &mut |just_stopped| {
            if just_stopped {
                pipe.deadline = Instant::now() + TRANSFER;
                pipe.send(&[CAPTURE_STOPPED])?;
            }
            if pipe.available()? != 0 {
                pipe.deadline = Instant::now() + Duration::from_secs(1);
                match pipe.receive(1)?.as_slice() {
                    [action @ (1 | 2)] => requested = requested.max(*action),
                    _ => return Err(error("交互插件控制指令无效")),
                }
            }
            Ok(requested)
        })
        .map(|_| Vec::new())
    } else {
        let data = pipe.receive(MAX_INPUT)?;
        (|| {
            if bytes.is_empty() {
                let path = installed_ocr(&expected.id)?
                    .filter(|_| expected.capability == super::Capability::Ocr)
                    .ok_or_else(|| error("无效的识别引擎"))?;
                bytes = package::read(&path, package::limit(&expected.id))?;
            }
            // Both paths verify the complete signed package and expected manifest.
            runtime::run_signed(bytes, &expected, data, Some(&|| pipe.available().map(drop)))
        })()
    };
    pipe.deadline = Instant::now() + TRANSFER;
    match result {
        Ok(reply) => {
            pipe.send(&[0])?;
            pipe.send(&reply)
        }
        Err(e) => {
            let message = crate::user_message(&e);
            pipe.send(&[1])?;
            pipe.send(if message.len() <= MAX_ERROR {
                message.as_bytes()
            } else {
                "插件运行失败".as_bytes()
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "entry point for the one-shot desktop worker in test builds"]
    fn desktop_entry() -> Result<()> {
        let id = std::env::args_os().last().unwrap();
        serve(std::iter::once(id))
    }

    // Exercise the normal-user half of the elevated-host bridge without a UAC prompt.
    #[test]
    #[ignore = "run plugin-kit/Test-Plugins.ps1 with an isolated test key"]
    fn interactive_worker() -> Result<()> {
        let dir = std::path::PathBuf::from(std::env::var_os("ST_PLUGIN_TEST_DIR").unwrap());
        let package = dir.join("recording-0.1.0.stplugin");
        let package::Metadata::Current(manifest) = package::metadata(&package)? else {
            panic!("expected current package")
        };
        let header = serde_json::to_vec(&manifest).unwrap();
        let bytes = package::read(&package, package::MAX_PACKAGE)?;
        for action in [1, 2] {
            let id = format!("{:032x}", unsafe { CoCreateGuid()? }.to_u128());
            let mut pipe = Pipe::listen(&id)?;
            let worker = thread::spawn(move || serve(std::iter::once(id.into())));
            while pipe.available().is_err() {
                pipe.wait()?;
            }
            pipe.send(&header)?;
            pipe.send(&bytes)?;
            pipe.send(br#"{"type":"start","bytes":0,"settings":{},"region":{"x":-10,"y":0,"width":42,"height":30}}"#)?;
            thread::sleep(Duration::from_millis(500));
            pipe.send(&[action])?;
            let control = interactive::Control::default();
            assert_eq!(pipe.wait_for_session(&control)?, [0]);
            assert_eq!(control.stopped(), action == 1);
            assert!(pipe.receive(0)?.is_empty());
            worker.join().unwrap()?;
        }
        Ok(())
    }

    #[test]
    fn rejects_paths() {
        for id in [
            "../st.paddleocr",
            "st.paddleocr/../st.paddleocr",
            "st.translate",
            "",
        ] {
            assert!(installed_ocr(id).unwrap().is_none());
        }
        assert!(pipe_name(r"..\unsafe").is_err());
    }

    #[test]
    fn cancelled_transfer_sends_nothing_and_disconnect_reaches_worker() -> Result<()> {
        let id = format!("{:032x}", unsafe { CoCreateGuid()? }.to_u128());
        let mut server = Pipe::listen(&id)?;
        let worker = Pipe::open(&id)?;
        assert!(
            server
                .send_checked(b"image", Some(&|| Err(error("cancelled"))))
                .is_err()
        );
        assert_eq!(worker.available()?, 0);
        drop(server);
        assert!(worker.available().is_err());
        Ok(())
    }

    #[test]
    fn pipe_refuses_duplicate_endpoints_oversized_frames_and_timeouts() -> Result<()> {
        let id = format!("{:032x}", unsafe { CoCreateGuid()? }.to_u128());
        let mut server = Pipe::listen(&id)?;
        assert!(Pipe::listen(&id).is_err());
        let mut client = Pipe::open(&id)?;
        client.send(b"frame")?;
        assert!(server.receive(4).unwrap_err().message().contains("过大"));
        client.deadline = Instant::now();
        assert!(client.receive(1).unwrap_err().message().contains("超时"));
        drop(server);
        assert!(client.receive(1).is_err());
        Ok(())
    }
}
