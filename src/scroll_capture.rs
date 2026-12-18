use crate::{capture, capture::Frame, output};
use std::{
    cell::{Ref, RefCell},
    rc::Rc,
};
use windows::{
    Win32::{
        Foundation::{E_FAIL, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::Gdi::*,
        UI::WindowsAndMessaging::*,
    },
    core::{Error, PCWSTR, Result, w},
};

const CLASS: PCWSTR = w!("StScrollCapture");
pub const WM_SCROLL_COMMAND: u32 = WM_APP + 12;
pub const ADD: usize = 1;
pub const COPY: usize = 2;
pub const SAVE: usize = 3;
pub const PIN: usize = 4;
pub const CLOSE: usize = 5;
const STATUS: i32 = 6;
const MAX_BYTES: usize = 128 * 1024 * 1024;
const MAX_HEIGHT: u32 = 16384;
const PANEL_WIDTH: i32 = 460;
const PANEL_HEIGHT: i32 = 390;

pub struct Session {
    hwnd: HWND,
    stitch: Rc<RefCell<Stitch>>,
}

impl Session {
    pub fn register(instance: HINSTANCE) -> Result<()> {
        unsafe {
            let class = WNDCLASSW {
                lpfnWndProc: Some(window_proc),
                hInstance: instance,
                hIcon: crate::icon::application(instance)?,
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

    pub fn new(instance: HINSTANCE, owner: HWND, first: Frame) -> Result<Self> {
        let stitch = Stitch::new(first)?;
        let area = stitch.region;
        let position = POINT {
            x: area.left,
            y: area.top,
        };
        unsafe {
            let monitor = MonitorFromPoint(position, MONITOR_DEFAULTTONEAREST);
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if !GetMonitorInfoW(monitor, &mut info).as_bool() {
                return Err(Error::from_thread());
            }
            let work = info.rcWork;
            let gap = 10;
            let (x, y) = if area.right + gap + PANEL_WIDTH <= work.right {
                (area.right + gap, area.top)
            } else if area.left - gap - PANEL_WIDTH >= work.left {
                (area.left - gap - PANEL_WIDTH, area.top)
            } else if area.bottom + gap + PANEL_HEIGHT <= work.bottom {
                (area.left, area.bottom + gap)
            } else {
                (work.right - PANEL_WIDTH, work.bottom - PANEL_HEIGHT)
            };
            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                CLASS,
                w!("滚动长截图"),
                WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU,
                x.clamp(work.left, (work.right - PANEL_WIDTH).max(work.left)),
                y.clamp(work.top, (work.bottom - PANEL_HEIGHT).max(work.top)),
                PANEL_WIDTH,
                PANEL_HEIGHT,
                Some(owner),
                None,
                Some(instance),
                None,
            )?;
            let session = Self {
                hwnd,
                stitch: Rc::new(RefCell::new(stitch)),
            };
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, Rc::as_ptr(&session.stitch) as isize);
            let controls = [
                (
                    w!("STATIC"),
                    w!("向下滚动，保留至少三分之一重叠，再追加一屏。"),
                    STATUS as usize,
                    10,
                    9,
                    430,
                    24,
                ),
                (w!("BUTTON"), w!("追加一屏"), ADD, 10, 38, 100, 30),
                (w!("BUTTON"), w!("复制"), COPY, 120, 38, 72, 30),
                (w!("BUTTON"), w!("保存…"), SAVE, 202, 38, 72, 30),
                (w!("BUTTON"), w!("贴图"), PIN, 284, 38, 72, 30),
                (w!("BUTTON"), w!("取消"), CLOSE, 366, 38, 72, 30),
            ];
            let font = crate::popup::legacy::attach(hwnd, ADD)?;
            for (class, title, id, left, top, width, height) in controls {
                let button = id != STATUS as usize;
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
                    left,
                    top,
                    width,
                    height,
                    Some(hwnd),
                    Some(HMENU(id as *mut _)),
                    Some(instance),
                    None,
                )?;
                crate::popup::legacy::control(child, font, button);
            }
            Ok(session)
        }
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    pub fn region(&self) -> RECT {
        self.stitch.borrow().region
    }

    pub fn image(&self) -> Ref<'_, Frame> {
        Ref::map(self.stitch.borrow(), |stitch| &stitch.result)
    }

    pub fn show(&self) {
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            let _ = InvalidateRect(Some(self.hwnd), None, true);
        }
    }

    pub fn hide(&self) {
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
    }

    pub fn append(&mut self, frame: Frame) -> Result<()> {
        let progress = self.stitch.borrow_mut().append(frame)?;
        let message = match progress {
            Progress::Appended => format!(
                "已拼接为 {} × {} 像素，可继续滚动。",
                self.image().width,
                self.image().height
            ),
            Progress::Unchanged => "区域没有变化，请向下滚动后再追加。".to_owned(),
            Progress::NoMatch => "未找到足够重叠。请向上退回一些，再追加。".to_owned(),
        };
        let title: Vec<_> = message.encode_utf16().chain(Some(0)).collect();
        unsafe { SetWindowTextW(GetDlgItem(Some(self.hwnd), STATUS)?, PCWSTR(title.as_ptr())) }
    }

    fn paint(hwnd: HWND, frame: &Frame) {
        unsafe {
            let mut paint = PAINTSTRUCT::default();
            let dc = BeginPaint(hwnd, &mut paint);
            let mut client = RECT::default();
            if GetClientRect(hwnd, &mut client).is_ok() && client.bottom > 90 {
                let scale = 1.0_f64
                    .min(f64::from((client.right - 20).max(1)) / f64::from(frame.width))
                    .min(f64::from(client.bottom - 90) / f64::from(frame.height));
                let width = (f64::from(frame.width) * scale).round().max(1.0) as i32;
                let height = (f64::from(frame.height) * scale).round().max(1.0) as i32;
                let info = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: frame.width as i32,
                        biHeight: -(frame.height as i32),
                        biPlanes: 1,
                        biBitCount: 32,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                StretchDIBits(
                    dc,
                    (client.right - width) / 2,
                    80,
                    width,
                    height,
                    0,
                    0,
                    frame.width as i32,
                    frame.height as i32,
                    Some(frame.pixels.as_ptr().cast()),
                    &info,
                    DIB_RGB_COLORS,
                    SRCCOPY,
                );
            }
            let _ = EndPaint(hwnd, &paint);
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        let pointer = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<Stitch>;
        if let Some(stitch) = pointer.as_ref() {
            if msg == WM_PAINT {
                Session::paint(hwnd, &stitch.borrow().result);
                return LRESULT(0);
            }
            let id = match msg {
                WM_COMMAND => Some(wp.0 & 0xffff),
                WM_CLOSE => Some(CLOSE),
                _ => None,
            };
            if let Some(id) = id {
                if let Ok(owner) = GetWindow(hwnd, GW_OWNER) {
                    let _ = PostMessageW(
                        Some(owner),
                        WM_SCROLL_COMMAND,
                        WPARAM(id),
                        LPARAM(hwnd.0 as isize),
                    );
                }
                return LRESULT(0);
            }
        }
        DefWindowProcW(hwnd, msg, wp, lp)
    }
}

pub fn capture_region(region: RECT) -> Result<Frame> {
    std::thread::sleep(std::time::Duration::from_millis(180));
    let monitor = POINT {
        x: region.left,
        y: region.top,
    };
    let frame = capture::capture_desktop(Some(monitor))?.frame;
    if region.left < frame.bounds.left
        || region.top < frame.bounds.top
        || region.right > frame.bounds.right
        || region.bottom > frame.bounds.bottom
    {
        return Err(Error::new(E_FAIL, "显示器布局已变更，请重新框选"));
    }
    output::compose(
        &frame,
        RECT {
            left: region.left - frame.bounds.left,
            top: region.top - frame.bounds.top,
            right: region.right - frame.bounds.left,
            bottom: region.bottom - frame.bounds.top,
        },
        &[],
    )
}

struct Stitch {
    region: RECT,
    result: Frame,
    previous: Vec<[u8; SAMPLES]>,
}

const SAMPLES: usize = 32;

#[derive(Debug, PartialEq, Eq)]
enum Progress {
    Appended,
    Unchanged,
    NoMatch,
}

impl Stitch {
    fn new(first: Frame) -> Result<Self> {
        let p = POINT {
            x: first.bounds.left,
            y: first.bounds.top,
        };
        unsafe {
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if !GetMonitorInfoW(MonitorFromPoint(p, MONITOR_DEFAULTTONEAREST), &mut info).as_bool()
            {
                return Err(Error::from_thread());
            }
            let bounds = info.rcMonitor;
            if first.bounds.left < bounds.left
                || first.bounds.top < bounds.top
                || first.bounds.right > bounds.right
                || first.bounds.bottom > bounds.bottom
                || first.width < 24
                || first.height < 48
                || first.pixels.len() > MAX_BYTES
            {
                return Err(Error::new(
                    E_FAIL,
                    "请在一个显示器内框选至少 24 × 48 像素的滚动内容",
                ));
            }
        }
        let previous = samples(&first);
        Ok(Self {
            region: first.bounds,
            result: first,
            previous,
        })
    }

    fn append(&mut self, next: Frame) -> Result<Progress> {
        if next.bounds != self.region {
            return Err(Error::new(E_FAIL, "连续截图的选区已变更"));
        }
        let current = samples(&next);
        let score = |shift| score(&self.previous, &current, shift);
        if score(0) <= 0.5 {
            return Ok(Progress::Unchanged);
        }
        let max_shift = current.len() * 2 / 3;
        let best = (1..=max_shift)
            .map(|shift| (shift, score(shift)))
            .min_by(|a, b| a.1.total_cmp(&b.1));
        let Some((shift, error)) = best else {
            return Ok(Progress::NoMatch);
        };
        if error > 3.0
            || error * 1.7 + 0.65 >= score(0)
            || (1..=max_shift)
                .filter(|&other| other.abs_diff(shift) > 2)
                .any(|other| score(other) <= error + 0.30)
        {
            return Ok(Progress::NoMatch);
        }
        let row_bytes = self.result.width as usize * 4;
        let extra = row_bytes * shift;
        if self.result.height + shift as u32 > MAX_HEIGHT
            || self.result.pixels.len() + extra > MAX_BYTES
        {
            return Err(Error::new(E_FAIL, "已达到长截图尺寸上限，请保存当前结果"));
        }
        self.result
            .pixels
            .try_reserve_exact(extra)
            .map_err(|_| Error::new(E_FAIL, "无法为长截图分配内存"))?;
        self.result
            .pixels
            .extend_from_slice(&next.pixels[next.pixels.len() - extra..]);
        self.result.height += shift as u32;
        self.result.bounds.bottom += shift as i32;
        self.previous = current;
        Ok(Progress::Appended)
    }
}

fn samples(frame: &Frame) -> Vec<[u8; SAMPLES]> {
    frame
        .pixels
        .chunks_exact(frame.width as usize * 4)
        .map(|row| {
            std::array::from_fn(|index| {
                let x = 4 * ((index + 1) * frame.width as usize / (SAMPLES + 2));
                let luminance = u32::from(row[x]) * 29
                    + u32::from(row[x + 1]) * 150
                    + u32::from(row[x + 2]) * 77;
                (luminance >> 8) as u8
            })
        })
        .collect()
}

fn score(previous: &[[u8; SAMPLES]], current: &[[u8; SAMPLES]], shift: usize) -> f64 {
    let overlap = current.len() - shift;
    let step = (overlap / 72).max(1);
    let total: u64 = (0..overlap)
        .step_by(step)
        .map(|y| {
            previous[shift + y]
                .iter()
                .zip(&current[y])
                .map(|(&a, &b)| u64::from(a.abs_diff(b)))
                .sum::<u64>()
        })
        .sum();
    total as f64 / (overlap.div_ceil(step) * SAMPLES) as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(start: u32, band: u32) -> Frame {
        let (width, height) = (64, 120);
        let mut pixels = Vec::new();
        for y in start..start + height {
            for x in 0..width {
                let value = ((y * y + x * y * 7 + x * x + band) % 251) as u8;
                pixels.extend([value, value, value, 255]);
            }
        }
        Frame {
            bounds: RECT {
                left: 0,
                top: 0,
                right: width as i32,
                bottom: height as i32,
            },
            width,
            height,
            pixels,
        }
    }

    #[test]
    fn appends_only_new_rows_and_preserves_last_good_frame() -> Result<()> {
        let first = page(0, 0);
        let mut stitch = Stitch {
            region: first.bounds,
            previous: samples(&first),
            result: first,
        };
        assert_eq!(stitch.append(page(0, 0))?, Progress::Unchanged);
        assert_eq!(stitch.append(page(200, 15))?, Progress::NoMatch);
        assert_eq!(stitch.append(page(48, 0))?, Progress::Appended);
        assert_eq!(stitch.append(page(101, 0))?, Progress::Appended);
        assert_eq!(stitch.result.height, 221);
        assert_eq!(stitch.result.pixels[101 * 256..], page(101, 0).pixels);
        Ok(())
    }
}
