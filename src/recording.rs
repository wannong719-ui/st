use crate::{
    capture::{Frame, OutputCapture},
    output,
};
use image::{
    Delay, RgbaImage,
    codecs::gif::{GifEncoder, Repeat},
    imageops::FilterType,
};
use std::{
    io::{self, Write},
    sync::{
        Arc,
        atomic::{AtomicU8, AtomicU32, Ordering::Relaxed},
    },
    thread,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::{E_FAIL, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::{Dxgi::DXGI_ERROR_WAIT_TIMEOUT, Gdi::*},
        UI::{Input::KeyboardAndMouse::EnableWindow, WindowsAndMessaging::*},
    },
    core::{Error, PCWSTR, Result, w},
};

const CLASS: PCWSTR = w!("StRecording");
pub const WM_RECORD_COMMAND: u32 = WM_APP + 20;
pub const STOP: usize = 1;
pub const CANCEL: usize = 2;
pub const SAVE: usize = 3;
pub const PAUSE: usize = 4;
pub const TICK: usize = 5;
const STATUS: usize = 6;
const ACTIVE: u8 = 0;
const PAUSED: u8 = 1;
const STOPPED: u8 = 2;
const CANCELLED: u8 = 3;
const TICK_TIME: Duration = Duration::from_millis(200);
const MAX_FRAMES: u32 = 300;
const MAX_GIF: usize = 96 * 1024 * 1024;

#[derive(Default)]
pub struct Control {
    command: AtomicU8,
    frames: AtomicU32,
    countdown: AtomicU32,
}

pub struct Session {
    hwnd: HWND,
    pub control: Arc<Control>,
    pub bytes: Option<Vec<u8>>,
}

impl Session {
    pub fn register(instance: HINSTANCE) -> Result<()> {
        unsafe {
            let class = WNDCLASSW {
                hInstance: instance,
                hIcon: crate::icon::application(instance)?,
                lpfnWndProc: Some(procedure),
                lpszClassName: CLASS,
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                ..Default::default()
            };
            if RegisterClassW(&class) == 0 {
                return Err(Error::from_thread());
            }
            Ok(())
        }
    }

    pub fn new(instance: HINSTANCE, owner: HWND, region: RECT) -> Result<Self> {
        let monitor = unsafe {
            MonitorFromPoint(
                POINT {
                    x: region.left,
                    y: region.top,
                },
                MONITOR_DEFAULTTONEAREST,
            )
        };
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
            return Err(Error::from_thread());
        }
        let bounds = info.rcMonitor;
        if region.left < bounds.left
            || region.top < bounds.top
            || region.right > bounds.right
            || region.bottom > bounds.bottom
        {
            return Err(Error::new(E_FAIL, "请在同一个显示器内选择录制区域"));
        }
        let work = info.rcWork;
        let (width, height) = (375, 115);
        let x2 = (work.right - width - 4).max(work.left);
        let y2 = (work.bottom - height - 4).max(work.top);
        let outside = [
            (x2, y2),
            (x2, work.top),
            (work.left, y2),
            (work.left, work.top),
        ]
        .into_iter()
        .find(|&(x, y)| {
            x >= region.right
                || y >= region.bottom
                || x + width <= region.left
                || y + height <= region.top
        });
        let (x, y) = outside.unwrap_or((x2, y2));
        unsafe {
            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_CONTROLPARENT,
                CLASS,
                w!("GIF 录屏"),
                WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU,
                x,
                y,
                width,
                height,
                Some(owner),
                None,
                Some(instance),
                None,
            )?;
            let session = Self {
                hwnd,
                control: Arc::new(Control::default()),
                bytes: None,
            };
            if let Err(error) = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE)
                && outside.is_none()
            {
                return Err(error);
            }
            let font = crate::popup::legacy::attach(hwnd, SAVE)?;
            for (class, title, id, x, y, width) in [
                (
                    w!("STATIC"),
                    w!("即将录制 · 最多 60 秒"),
                    STATUS,
                    10,
                    8,
                    350,
                ),
                (w!("BUTTON"), w!("暂停"), PAUSE, 10, 34, 80),
                (w!("BUTTON"), w!("停止"), STOP, 99, 34, 80),
                (w!("BUTTON"), w!("保存…"), SAVE, 188, 34, 80),
                (w!("BUTTON"), w!("取消"), CANCEL, 277, 34, 80),
            ] {
                let button = id != STATUS;
                let child = CreateWindowExW(
                    WINDOW_EX_STYLE::default(),
                    class,
                    title,
                    WS_CHILD
                        | WS_VISIBLE
                        | if button {
                            WS_TABSTOP | WINDOW_STYLE(BS_OWNERDRAW as u32)
                        } else {
                            WINDOW_STYLE(0)
                        },
                    x,
                    y,
                    width,
                    26,
                    Some(hwnd),
                    Some(HMENU(id as *mut _)),
                    Some(instance),
                    None,
                )?;
                crate::popup::legacy::control(child, font, button);
            }
            session.enable(SAVE, false);
            session.enable(PAUSE, false);
            session.control.countdown.store(3, Relaxed);
            SetTimer(Some(hwnd), 1, 200, None);
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            Ok(session)
        }
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    pub fn show(&self) {
        unsafe {
            let _ = SetForegroundWindow(self.hwnd);
        }
    }

    pub fn pause(&self) {
        let paused = self
            .control
            .command
            .compare_exchange(ACTIVE, PAUSED, Relaxed, Relaxed)
            .is_ok();
        if !paused
            && self
                .control
                .command
                .compare_exchange(PAUSED, ACTIVE, Relaxed, Relaxed)
                .is_err()
        {
            return;
        }
        self.text(PAUSE, if paused { "继续" } else { "暂停" });
        self.update();
    }

    pub fn stop(&self) {
        self.control.command.store(STOPPED, Relaxed);
        self.enable(STOP, false);
        self.enable(PAUSE, false);
        self.text(STATUS, "正在结束录制…");
    }

    pub fn cancel(&self) {
        self.control.command.store(CANCELLED, Relaxed);
    }

    pub fn complete(&mut self, bytes: Vec<u8>) {
        unsafe {
            let _ = KillTimer(Some(self.hwnd), 1);
        }
        self.text(STATUS, "录制完成，可保存为 GIF。");
        self.bytes = Some(bytes);
        self.enable(STOP, false);
        self.enable(PAUSE, false);
        self.enable(SAVE, true);
    }

    pub fn update(&self) {
        let command = self.control.command.load(Relaxed);
        if command >= STOPPED || self.bytes.is_some() {
            return;
        }
        let countdown = self.control.countdown.load(Relaxed);
        if countdown > 0 {
            self.text(STATUS, &format!("{countdown} 秒后开始录制"));
        } else {
            self.enable(PAUSE, true);
            let seconds = self.control.frames.load(Relaxed) / 5;
            let prefix = if command == PAUSED {
                "已暂停"
            } else {
                "正在录制"
            };
            self.text(STATUS, &format!("{prefix} · {seconds:02} / 60 秒"));
        }
    }

    fn text(&self, id: usize, value: &str) {
        let value: Vec<_> = value.encode_utf16().chain(Some(0)).collect();
        unsafe {
            if let Ok(control) = GetDlgItem(Some(self.hwnd), id as i32) {
                let _ = SetWindowTextW(control, PCWSTR(value.as_ptr()));
            }
        }
    }

    fn enable(&self, id: usize, enabled: bool) {
        unsafe {
            if let Ok(control) = GetDlgItem(Some(self.hwnd), id as i32) {
                let _ = EnableWindow(control, enabled);
            }
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.cancel();
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

unsafe extern "system" fn procedure(hwnd: HWND, message: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        let command = match message {
            WM_CLOSE => CANCEL,
            WM_TIMER if wp.0 == 1 => TICK,
            WM_COMMAND if matches!(wp.0 & 0xffff, STOP | CANCEL | SAVE | PAUSE) => wp.0 & 0xffff,
            _ => return DefWindowProcW(hwnd, message, wp, lp),
        };
        if let Ok(owner) = GetWindow(hwnd, GW_OWNER) {
            let _ = PostMessageW(
                Some(owner),
                WM_RECORD_COMMAND,
                WPARAM(command),
                LPARAM(hwnd.0 as isize),
            );
        }
        LRESULT(0)
    }
}

pub fn record(region: RECT, control: &Control) -> Result<Option<Vec<u8>>> {
    let started = Instant::now();
    let mut previous = None;
    let mut bytes = Capped(Vec::new());
    while started.elapsed() < Duration::from_secs(3) {
        if control.command.load(Relaxed) >= STOPPED {
            return Ok(None);
        }
        control
            .countdown
            .store(3 - started.elapsed().as_secs().min(2) as u32, Relaxed);
        thread::sleep(Duration::from_millis(50));
    }
    control.countdown.store(0, Relaxed);
    let capture = OutputCapture::at(POINT {
        x: region.left,
        y: region.top,
    })?;
    let local = RECT {
        left: region.left - capture.bounds.left,
        top: region.top - capture.bounds.top,
        right: region.right - capture.bounds.left,
        bottom: region.bottom - capture.bounds.top,
    };
    let mut count = 0;
    let mut encoder = gif(&mut bytes)?;
    let mut last_frame = Instant::now();
    while count < MAX_FRAMES {
        match control.command.load(Relaxed) {
            CANCELLED => return Ok(None),
            STOPPED => break,
            PAUSED => {
                thread::sleep(Duration::from_millis(50));
                last_frame = Instant::now();
                continue;
            }
            _ => {}
        }
        let deadline = last_frame + TICK_TIME;
        match capture.next(deadline) {
            Ok(frame) => previous = Some(recording_pixels(output::compose(&frame, local, &[])?)?),
            Err(error) if error.code() == DXGI_ERROR_WAIT_TIMEOUT => {
                if previous.is_none() && started.elapsed() > Duration::from_secs(7) {
                    return Err(error);
                }
            }
            Err(error) => return Err(error),
        }
        thread::sleep(deadline.saturating_duration_since(Instant::now()));
        // The frame acquired before a pause or stop is discarded if its interval has not elapsed.
        if control.command.load(Relaxed) != ACTIVE {
            continue;
        }
        if let Some(frame) = &previous {
            encode(&mut encoder, frame.clone())?;
            count += 1;
            control.frames.store(count, Relaxed);
        }
        last_frame = Instant::now();
    }
    drop(encoder);
    if count == 0 {
        Ok(None)
    } else {
        Ok(Some(bytes.0))
    }
}

fn recording_pixels(mut frame: Frame) -> Result<RgbaImage> {
    for pixels in frame.pixels.as_chunks_mut::<4>().0 {
        pixels.swap(0, 2);
        pixels[3] = 255;
    }
    let rgba = RgbaImage::from_raw(frame.width, frame.height, frame.pixels)
        .ok_or_else(|| Error::new(E_FAIL, "无法读取录屏像素"))?;
    let scale = 1.0_f64
        .min(960.0 / f64::from(frame.width))
        .min(540.0 / f64::from(frame.height));
    if scale == 1.0 {
        return Ok(rgba);
    }
    let width = (f64::from(frame.width) * scale).round().max(1.0) as u32;
    let height = (f64::from(frame.height) * scale).round().max(1.0) as u32;
    Ok(image::imageops::resize(
        &rgba,
        width,
        height,
        FilterType::Triangle,
    ))
}

fn gif(writer: impl Write) -> Result<GifEncoder<impl Write>> {
    let mut encoder = GifEncoder::new_with_speed(writer, 20);
    encoder.set_repeat(Repeat::Infinite).map_err(gif_error)?;
    Ok(encoder)
}

fn encode(encoder: &mut GifEncoder<impl Write>, frame: RgbaImage) -> Result<()> {
    encoder
        .encode_frame(image::Frame::from_parts(
            frame,
            0,
            0,
            Delay::from_numer_denom_ms(TICK_TIME.as_millis() as u32, 1),
        ))
        .map_err(gif_error)
}

fn gif_error(error: image::ImageError) -> Error {
    Error::new(E_FAIL, error.to_string())
}

struct Capped(Vec<u8>);

impl Write for Capped {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        if self.0.len() + buffer.len() > MAX_GIF {
            return Err(io::Error::other("GIF 达到 96 MB 上限"));
        }
        self.0.try_reserve(buffer.len()).map_err(io::Error::other)?;
        self.0.write(buffer)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{AnimationDecoder, Rgba, codecs::gif::GifDecoder};
    #[test]
    fn gif_keeps_pixel_order_and_frame_delays() -> Result<()> {
        let mut bytes = Vec::new();
        let mut encoder = gif(&mut bytes)?;
        for rgb in [[255, 20, 0, 255], [0, 20, 255, 255]] {
            encode(&mut encoder, RgbaImage::from_pixel(8, 10, Rgba(rgb)))?;
        }
        drop(encoder);
        let frames = GifDecoder::new(io::Cursor::new(bytes))
            .map_err(gif_error)?
            .into_frames()
            .collect_frames()
            .map_err(gif_error)?;
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].delay().numer_denom_ms(), (200, 1));
        assert_eq!(frames[1].buffer().get_pixel(0, 0).0, [0, 20, 255, 255]);
        Ok(())
    }
}
