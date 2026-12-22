//! A one-shot ST process started by the desktop owns all plugin execution.
//! Only a random pipe name crosses the command line. The worker accepts
//! signed packages, never an executable path or an arbitrary command.
use super::{Manifest, User, error, package, runtime, user};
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
const MAX_INPUT: usize = 256 * 1024 * 1024;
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

    fn accept(&mut self, token: HANDLE) -> Result<()> {
        let handle = HANDLE(self.file.as_raw_handle());
        loop {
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
        let size = u32::try_from(bytes.len()).map_err(|_| error("插件数据过大"))?;
        for mut buf in [&size.to_le_bytes()[..], bytes] {
            while !buf.is_empty() {
                match self.file.write(&buf[..buf.len().min(CHUNK)])? {
                    0 => self.wait()?,
                    n => buf = &buf[n..],
                }
            }
        }
        Ok(())
    }

    fn read(&mut self, mut buf: &mut [u8]) -> Result<()> {
        while !buf.is_empty() {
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
            if available == 0 {
                self.wait()?;
                continue;
            }
            let n = buf.len().min(available as usize);
            self.file.read_exact(&mut buf[..n])?;
            buf = &mut buf[n..];
        }
        Ok(())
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

pub(super) fn request(
    user: &User,
    token: HANDLE,
    expected: &Manifest,
    arg: Option<&str>,
    package: Vec<u8>,
    data: Vec<u8>,
) -> Result<Vec<u8>> {
    if data.len() > MAX_INPUT {
        return Err(error("图片过大，请缩小截图范围"));
    }
    let id = format!("{:032x}", unsafe { CoCreateGuid()? }.to_u128());
    let mut pipe = user.files(|| Pipe::listen(&id)).map_err(|err| {
        crate::log_error("创建插件通信管道失败", &err);
        error("无法创建插件通信管道，请以普通用户身份重启 ST")
    })?;
    launch(&id).map_err(|err| {
        crate::log_error("通过桌面启动插件进程失败", &err);
        error("无法启动普通权限插件进程，请以普通用户身份重启 ST")
    })?;
    pipe.accept(token).map_err(|err| {
        crate::log_error("连接或核对插件进程失败", &err);
        error("无法连接同一账户的普通权限插件进程，请以普通用户身份重启 ST")
    })?;
    let header = serde_json::to_vec(&(expected, arg)).map_err(error)?;
    pipe.send(&header)?;
    pipe.send(&package)?;
    drop(package);
    pipe.send(&data)?;
    drop(data);
    pipe.deadline = Instant::now() + runtime::TIMEOUT + TRANSFER;
    match pipe.receive(1)?.as_slice() {
        [0] => pipe.receive(runtime::output_limit(arg)),
        [1] => Err(error(String::from_utf8_lossy(&pipe.receive(MAX_ERROR)?))),
        _ => Err(error("插件进程返回了无效数据")),
    }
}

fn valid_arg(arg: &str) -> bool {
    matches!(
        arg,
        "--st-schema" | "--st-test" | "--st-layout" | "--st-run" | "--st-text" | "--st-input"
    ) || arg.strip_prefix("--st-options=").is_some_and(|key| {
        (1..=48).contains(&key.len()) && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    })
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
    let (expected, arg): (Manifest, Option<String>) =
        serde_json::from_slice(&pipe.receive(MAX_HEADER)?).map_err(error)?;
    if arg.as_deref().is_some_and(|s| !valid_arg(s)) {
        return Err(error("插件参数无效"));
    }
    let bytes = pipe.receive(package::MAX_PACKAGE)?;
    let data = pipe.receive(MAX_INPUT)?;
    let result = runtime::run_signed(bytes, &expected, arg.as_deref(), data);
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

    #[test]
    fn rejects_paths_and_unknown_actions() {
        assert!(pipe_name(r"..\unsafe").is_err());
        assert!(!valid_arg("--st-options="));
        assert!(!valid_arg("--st-run other.exe"));
        assert!(!valid_arg("--dev-plugins"));
        assert!(valid_arg("--st-schema"));
        assert!(valid_arg("--st-options=model"));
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
