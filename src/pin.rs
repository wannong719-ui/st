use crate::popup::{
    Anchor,
    menu::{Item, Menu},
};
use crate::{capture::Frame, clipboard, output, report_error, settings::Settings};
use serde::{Deserialize, Serialize};
use std::{
    borrow::Cow,
    cell::{Cell, RefCell},
    fs,
    path::PathBuf,
    rc::Rc,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};
use windows::{
    Win32::{
        Foundation::{
            COLORREF, E_FAIL, GetLastError, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE,
            SetLastError, WIN32_ERROR, WPARAM,
        },
        Graphics::{
            Direct2D::{Common::*, *},
            Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
            Gdi::*,
        },
        UI::{HiDpi::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
    core::{BOOL, Error, PCWSTR, Result, w},
};

mod hint;
use hint::ThroughHint;

const THROUGH_TIMER: usize = 1;
const CLASS: PCWSTR = w!("StPinnedImage");
const COPY: usize = 1;
const SAVE: usize = 2;
const ORIGINAL: usize = 3;
const DUPLICATE: usize = 4;
const OPACITY_FIRST: usize = 5;
const THROUGH: usize = 9;
const CLOSE: usize = 10;
const TOPMOST: usize = 11;
const ROTATE: usize = 12;
const HIDE: usize = 13;
const OCR: usize = 14;
const BORDER: usize = 15;
const GROUP_FIRST: usize = 20;
const HIDE_GROUP: usize = 30;
pub const WM_PINS_CHANGED: u32 = WM_APP + 14;
pub const WM_PIN_OCR: u32 = WM_APP + 15;
const OPACITIES: [u8; 4] = [255, 191, 128, 64];
const WM_REFRESH_BORDER: u32 = WM_APP + 1;
const LIGHT_BORDER: D2D1_COLOR_F = D2D1_COLOR_F {
    r: 0.88,
    g: 0.90,
    b: 0.93,
    a: 0.92,
};
const DARK_BORDER: D2D1_COLOR_F = D2D1_COLOR_F {
    r: 0.08,
    g: 0.09,
    b: 0.11,
    a: 0.80,
};

struct PinImage {
    clipboard_sequence: Cell<u32>,
    frame: RefCell<Arc<Frame>>,
    owner: HWND,
    group: Cell<u8>,
    id: RefCell<String>,
    options: Rc<RefCell<Settings>>,
    renderer: RefCell<Renderer>,
    opacity: Cell<u8>,
    border: Cell<i32>,
    wheel: Cell<i32>,
    drag: Cell<Option<(POINT, POINT)>>,
}

pub fn with_frame<T>(hwnd: HWND, action: impl FnOnce(&Arc<Frame>) -> T) -> Option<T> {
    let image = pin_image(hwnd)?;
    Some(action(&image.frame.borrow()))
}

fn pin_image(hwnd: HWND) -> Option<Rc<PinImage>> {
    let pointer = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const PinImage;
    if pointer.is_null() {
        return None;
    }
    unsafe {
        Rc::increment_strong_count(pointer);
        Some(Rc::from_raw(pointer))
    }
}

pub fn register(instance: HINSTANCE) -> Result<()> {
    unsafe {
        let class = WNDCLASSW {
            style: CS_DBLCLKS,
            lpfnWndProc: Some(proc),
            hInstance: instance,
            hIcon: crate::icon::application(instance)?,
            hCursor: LoadCursorW(None, IDC_SIZEALL)?,
            lpszClassName: CLASS,
            ..Default::default()
        };
        if RegisterClassW(&class) == 0 {
            return Err(Error::from_thread());
        }
    }
    Ok(())
}

// Only a paste originating from this clipboard revision participates in
// reuse. Manual duplicates, history items and captures remain independent.
fn reveal_paste(owner: HWND, sequence: u32) -> Result<bool> {
    if sequence != 0 {
        for hwnd in windows_owned(owner) {
            if pin_image(hwnd).is_some_and(|pin| pin.clipboard_sequence.get() == sequence) {
                unsafe {
                    SetWindowPos(
                        hwnd,
                        Some(HWND_TOPMOST),
                        0,
                        0,
                        0,
                        0,
                        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
                    )?;
                }
                notify_changed(owner);
                return Ok(true);
            }
        }
    }
    Ok(false)
}

pub fn paste(instance: HINSTANCE, owner: HWND, options: Rc<RefCell<Settings>>) -> Result<bool> {
    use windows::Win32::System::DataExchange::GetClipboardSequenceNumber;
    let sequence = unsafe { GetClipboardSequenceNumber() };
    if reveal_paste(owner, sequence)? {
        return Ok(true);
    }
    let Some(frame) = clipboard::read_image(owner)? else {
        return Ok(false);
    };
    let hwnd = show(instance, owner, frame, true, options)?;
    if sequence == unsafe { GetClipboardSequenceNumber() }
        && let Some(image) = pin_image(hwnd)
    {
        image.clipboard_sequence.set(sequence);
    }
    Ok(true)
}

pub fn show(
    instance: HINSTANCE,
    owner: HWND,
    frame: impl Into<Arc<Frame>>,
    near_cursor: bool,
    options: Rc<RefCell<Settings>>,
) -> Result<HWND> {
    let hwnd = create(instance, owner, frame, near_cursor, options)?;
    reveal(hwnd, owner)
}

fn reveal(hwnd: HWND, owner: HWND) -> Result<HWND> {
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    }
    notify_changed(owner);
    Ok(hwnd)
}

fn create(
    instance: HINSTANCE,
    owner: HWND,
    frame: impl Into<Arc<Frame>>,
    near_cursor: bool,
    options: Rc<RefCell<Settings>>,
) -> Result<HWND> {
    let frame = frame.into();
    let renderer = Renderer::new(&frame)?;
    create_at(
        instance,
        owner,
        frame.bounds,
        frame,
        renderer,
        near_cursor,
        options,
    )
}

fn create_at(
    instance: HINSTANCE,
    owner: HWND,
    bounds: RECT,
    frame: Arc<Frame>,
    renderer: Renderer,
    near_cursor: bool,
    options: Rc<RefCell<Settings>>,
) -> Result<HWND> {
    let monitor = target_monitor(bounds, near_cursor);
    let border = monitor_border(monitor);
    let inset = border * 2;
    let area = inset_rect(work_area(monitor), inset);
    let size = fitted_size(&frame, area);
    let mut cursor = POINT::default();
    let (left, top) = if near_cursor && unsafe { GetCursorPos(&mut cursor) }.is_ok() {
        (cursor.x - size.cx / 2, cursor.y - size.cy / 2)
    } else {
        (bounds.left, bounds.top)
    };
    let content = positioned_rect(area, POINT { x: left, y: top }, size);
    unsafe {
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED,
            CLASS,
            w!("ST 贴图"),
            WS_POPUP,
            content.left - inset,
            content.top - inset,
            size.cx + 2 * inset,
            size.cy + 2 * inset,
            Some(owner),
            None,
            Some(instance),
            None,
        )?;
        let image = Rc::new(PinImage {
            clipboard_sequence: Cell::new(0),
            frame: RefCell::new(frame),
            owner,
            group: Cell::new(0),
            id: RefCell::new(new_id()),
            options,
            renderer: RefCell::new(renderer),
            opacity: Cell::new(255),
            border: Cell::new(border),
            wheel: Cell::new(0),
            drag: Cell::new(None),
        });
        if let Err(error) = image.renderer.borrow().present(hwnd, content, border, 255) {
            let _ = DestroyWindow(hwnd);
            return Err(error);
        }
        let image = Rc::into_raw(image);
        SetLastError(WIN32_ERROR(0));
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, image as isize);
        if GetLastError() != WIN32_ERROR(0) {
            let error = Error::from_thread();
            drop(Rc::from_raw(image));
            let _ = DestroyWindow(hwnd);
            return Err(error);
        }
        Ok(hwnd)
    }
}

pub fn restore_interaction(owner: HWND) -> Result<()> {
    // A failed repaint must not leave the remaining pins click-through.
    let mut result = Ok(());
    for window in windows_owned(owner) {
        result = result.and(set_click_through(window, false));
    }
    notify_changed(owner);
    result
}

pub fn has_open_pins(owner: HWND) -> bool {
    !windows_owned(owner).is_empty()
}

fn windows_owned(owner: HWND) -> Vec<HWND> {
    let mut remaining = Vec::<HWND>::new();
    unsafe {
        let thread_id = GetWindowThreadProcessId(owner, None);
        let _ = EnumThreadWindows(
            thread_id,
            Some(collect),
            LPARAM(&mut remaining as *mut _ as isize),
        );
    }
    remaining.retain(|&window| unsafe { GetWindow(window, GW_OWNER) }.ok() == Some(owner));
    remaining
}

pub fn reveal_all(owner: HWND) {
    for window in windows_owned(owner) {
        unsafe {
            let _ = ShowWindow(window, SW_SHOWNOACTIVATE);
        }
    }
    notify_changed(owner);
}

fn hide_group(owner: HWND, group: u8) {
    for window in windows_owned(owner) {
        let pointer = unsafe { GetWindowLongPtrW(window, GWLP_USERDATA) } as *const PinImage;
        if unsafe { pointer.as_ref() }.is_some_and(|image| image.group.get() == group) {
            unsafe {
                let _ = ShowWindow(window, SW_HIDE);
            }
        }
    }
    notify_changed(owner);
}

fn notify_changed(owner: HWND) {
    unsafe {
        let _ = PostMessageW(Some(owner), WM_PINS_CHANGED, WPARAM(0), LPARAM(0));
    }
}
fn new_id() -> String {
    format!(
        "{}-{}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos(),
        std::process::id()
    )
}

unsafe extern "system" fn collect(hwnd: HWND, argument: LPARAM) -> BOOL {
    let mut name = [0u16; 24];
    let length = unsafe { GetClassNameW(hwnd, &mut name) }.max(0) as usize;
    if name[..length] == *unsafe { CLASS.as_wide() } {
        unsafe { (&mut *(argument.0 as *mut Vec<HWND>)).push(hwnd) };
    }
    BOOL(1)
}

fn set_click_through(hwnd: HWND, enabled: bool) -> Result<()> {
    unsafe {
        let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let flag = WS_EX_TRANSPARENT.0 as isize;
        let new_style = if enabled { style | flag } else { style & !flag };
        if style == new_style {
            return Ok(());
        }
        SetLastError(WIN32_ERROR(0));
        if SetWindowLongPtrW(hwnd, GWL_EXSTYLE, new_style) == 0 && GetLastError() != WIN32_ERROR(0)
        {
            return Err(Error::from_thread());
        }
        let changed = SetWindowPos(
            hwnd,
            None,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
        let Some(image) = pin_image(hwnd) else {
            return changed;
        };
        if !enabled {
            let _ = KillTimer(Some(hwnd), THROUGH_TIMER);
            image.set_hint(hwnd, ThroughHint::Off)?;
            return changed;
        }
        let result = changed.and_then(|_| {
            image.set_hint(hwnd, ThroughHint::Expanded)?;
            if SetTimer(Some(hwnd), THROUGH_TIMER, 4000, None) == 0 {
                image.set_hint(hwnd, ThroughHint::Compact)?;
            }
            Ok(())
        });
        if result.is_err() {
            // Keep the pin interactive if we couldn't show how to recover it.
            let _ = set_click_through(hwnd, false);
        }
        result
    }
}

fn window_bounds(hwnd: HWND) -> Result<RECT> {
    let mut rect = RECT::default();
    unsafe {
        GetWindowRect(hwnd, &mut rect)?;
    }
    Ok(rect)
}

fn target_monitor(bounds: RECT, near_cursor: bool) -> HMONITOR {
    let mut cursor = POINT::default();
    unsafe {
        if near_cursor && GetCursorPos(&mut cursor).is_ok() {
            MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST)
        } else {
            MonitorFromRect(&bounds, MONITOR_DEFAULTTONEAREST)
        }
    }
}

fn monitor_border(monitor: HMONITOR) -> i32 {
    let (mut horizontal, mut vertical) = (96, 96);
    unsafe {
        let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut horizontal, &mut vertical);
    }
    border_width(horizontal)
}

fn border_width(dpi: u32) -> i32 {
    ((dpi.max(96) + 48) / 96) as i32
}

fn work_area(monitor: HMONITOR) -> RECT {
    unsafe {
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(monitor, &mut info).as_bool() {
            info.rcWork
        } else {
            let x = GetSystemMetrics(SM_XVIRTUALSCREEN);
            let y = GetSystemMetrics(SM_YVIRTUALSCREEN);
            RECT {
                left: x,
                top: y,
                right: x + GetSystemMetrics(SM_CXVIRTUALSCREEN),
                bottom: y + GetSystemMetrics(SM_CYVIRTUALSCREEN),
            }
        }
    }
}

fn inset_rect(rect: RECT, inset: i32) -> RECT {
    RECT {
        left: rect.left + inset,
        top: rect.top + inset,
        right: rect.right - inset,
        bottom: rect.bottom - inset,
    }
}

fn rect_at(point: POINT, size: SIZE) -> RECT {
    RECT {
        left: point.x,
        top: point.y,
        right: point.x.saturating_add(size.cx),
        bottom: point.y.saturating_add(size.cy),
    }
}

fn positioned_rect(area: RECT, point: POINT, size: SIZE) -> RECT {
    rect_at(
        POINT {
            x: point
                .x
                .clamp(area.left, area.right.saturating_sub(size.cx).max(area.left)),
            y: point
                .y
                .clamp(area.top, area.bottom.saturating_sub(size.cy).max(area.top)),
        },
        size,
    )
}

fn fitted_size(frame: &Frame, area: RECT) -> SIZE {
    let scale = (f64::from(area.right - area.left) / f64::from(frame.width))
        .min(f64::from(area.bottom - area.top) / f64::from(frame.height))
        .min(1.0);
    scaled_size(frame.width, frame.height, scale)
}

fn scaled_size(width: u32, height: u32, scale: f64) -> SIZE {
    SIZE {
        cx: (f64::from(width) * scale).round().max(1.0) as i32,
        cy: (f64::from(height) * scale).round().max(1.0) as i32,
    }
}

fn anchor_resize(rect: RECT, anchor: POINT, size: SIZE) -> POINT {
    let x = f64::from(anchor.x - rect.left) / f64::from((rect.right - rect.left).max(1));
    let y = f64::from(anchor.y - rect.top) / f64::from((rect.bottom - rect.top).max(1));
    POINT {
        x: anchor.x - (x * f64::from(size.cx)).round() as i32,
        y: anchor.y - (y * f64::from(size.cy)).round() as i32,
    }
}

impl PinImage {
    // Backup positions, zoom and dragging all refer to the image inside the rings.
    fn content_bounds(&self, hwnd: HWND) -> Result<RECT> {
        Ok(inset_rect(window_bounds(hwnd)?, self.border.get() * 2))
    }

    fn set_hint(&self, hwnd: HWND, hint: ThroughHint) -> Result<()> {
        let renderer = self.renderer.borrow();
        renderer.hint.set(hint);
        renderer.present(
            hwnd,
            self.content_bounds(hwnd)?,
            self.border.get(),
            self.opacity.get(),
        )
    }

    fn update_border(&self, hwnd: HWND, width: i32) -> Result<()> {
        if self.border.get() != width || self.renderer.borrow().hint.get() != ThroughHint::Off {
            let rect = self.content_bounds(hwnd)?;
            self.renderer
                .borrow()
                .present(hwnd, rect, width, self.opacity.get())?;
            self.border.set(width);
        }
        Ok(())
    }

    fn zoom(&self, hwnd: HWND, wparam: WPARAM, anchor: POINT) -> Result<()> {
        let delta = (wparam.0 >> 16) as i16 as i32 + self.wheel.get();
        self.wheel.set(delta % WHEEL_DELTA as i32);
        let steps = delta / WHEEL_DELTA as i32;
        if steps == 0 {
            return Ok(());
        }
        let rect = self.content_bounds(hwnd)?;
        let frame = self.frame.borrow();
        let current = f64::from(rect.right - rect.left) / f64::from(frame.width);
        let longer = f64::from(frame.width.max(frame.height));
        let desired = current * 1.2_f64.powi(steps);
        let minimum = (24.0 / longer).min(1.0);
        let maximum = (8192.0 / longer)
            .min((32_000_000.0 / (f64::from(frame.width) * f64::from(frame.height))).sqrt());
        // For a very large image, its original size is still reachable from the menu.
        let scale = if steps > 0 {
            desired.max(minimum).min(maximum).max(current)
        } else {
            desired.max(minimum).min(current)
        };
        let size = scaled_size(frame.width, frame.height, scale);
        self.renderer.borrow().present(
            hwnd,
            rect_at(anchor_resize(rect, anchor, size), size),
            self.border.get(),
            self.opacity.get(),
        )
    }

    fn rotate(&self, hwnd: HWND) -> Result<()> {
        let rotated = rotate(&self.frame.borrow());
        let rect = self.content_bounds(hwnd)?;
        let renderer = Renderer::new(&rotated)?;
        let size = SIZE {
            cx: rect.bottom - rect.top,
            cy: rect.right - rect.left,
        };
        renderer.present(
            hwnd,
            rect_at(
                POINT {
                    x: rect.left,
                    y: rect.top,
                },
                size,
            ),
            self.border.get(),
            self.opacity.get(),
        )?;
        self.frame.replace(Arc::new(rotated));
        self.renderer.replace(renderer);
        self.id.replace(new_id());
        Ok(())
    }

    fn duplicate(&self, hwnd: HWND) -> Result<HWND> {
        let instance = HINSTANCE(unsafe { GetWindowLongPtrW(hwnd, GWLP_HINSTANCE) } as _);
        let frame = self.frame.borrow().clone();
        let bounds = self.content_bounds(hwnd)?;
        let monitor = target_monitor(bounds, false);
        let area = work_area(monitor);
        let offset = 24 * monitor_border(monitor);
        let dx = if bounds.right + offset <= area.right {
            offset
        } else {
            -offset
        };
        let dy = if bounds.bottom + offset <= area.bottom {
            offset
        } else {
            -offset
        };
        let placement = rect_at(
            POINT {
                x: bounds.left + dx,
                y: bounds.top + dy,
            },
            scaled_size(frame.width, frame.height, 1.0),
        );
        let renderer = self.renderer.borrow().clone();
        renderer.hint.set(ThroughHint::Off);
        let duplicate = create_at(
            instance,
            self.owner,
            placement,
            frame,
            renderer,
            false,
            self.options.clone(),
        )?;
        reveal(duplicate, self.owner)
    }

    fn menu(&self, hwnd: HWND, mut point: POINT) -> Result<()> {
        unsafe {
            if point.x == -1 && point.y == -1 {
                GetCursorPos(&mut point)?;
            }
            let alpha = ["100%", "75%", "50%", "25%"]
                .into_iter()
                .enumerate()
                .map(|(i, label)| {
                    Item::new(OPACITY_FIRST + i, "", label)
                        .checked(self.opacity.get() == OPACITIES[i])
                })
                .collect();
            let groups = ["未分组", "分组 1", "分组 2", "分组 3"]
                .into_iter()
                .enumerate()
                .map(|(i, label)| {
                    Item::new(GROUP_FIRST + i, "", label).checked(self.group.get() == i as u8)
                })
                .collect();
            let mut items = vec![
                Item::new(COPY, "\u{e8c8}", "复制图片"),
                Item::new(DUPLICATE, "\u{e8a7}", "复制为新贴图"),
                Item::new(SAVE, "\u{e74e}", "保存图片…"),
                Item::new(ORIGINAL, "\u{e799}", "恢复原始大小"),
                Item::group("\u{e790}", "透明度", alpha),
                Item::new(ROTATE, "\u{e7ad}", "顺时针旋转 90°"),
            ];
            if self.options.borrow().extensions.ocr.enabled {
                items.push(Item::new(OCR, "\u{e8d2}", "识别文字"));
            }
            items.extend([
                Item::separator(),
                Item::new(BORDER, "\u{e739}", "显示双色边框").checked(self.border.get() > 0),
                Item::group("\u{e8b9}", "分组", groups),
                Item::new(HIDE, "\u{ed1a}", "隐藏此贴图"),
            ]);
            if self.group.get() != 0 {
                items.push(Item::new(HIDE_GROUP, "\u{ed1a}", "隐藏同组贴图"));
            }
            let topmost = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0 != 0;
            items.extend([
                Item::new(THROUGH, "\u{e962}", "鼠标穿透（从托盘恢复）"),
                Item::new(TOPMOST, "\u{e718}", "保持置顶").checked(topmost),
                Item::separator(),
                Item::new(CLOSE, "\u{e711}", "关闭贴图").danger(),
            ]);
            let menu = Menu::new(
                items,
                Anchor::at(point)?.scale,
                self.options.borrow().appearance.light(),
            )?;
            let _ = SetForegroundWindow(hwnd);
            match menu.track(hwnd, point) {
                COPY => clipboard::copy_image(hwnd, &self.frame.borrow()),
                DUPLICATE => self.duplicate(hwnd).map(|_| ()),
                SAVE => {
                    crate::image_jobs::request(hwnd, self.frame.borrow().clone());
                    Ok(())
                }
                ORIGINAL => {
                    let rect = self.content_bounds(hwnd)?;
                    let frame = self.frame.borrow();
                    let size = scaled_size(frame.width, frame.height, 1.0);
                    self.renderer.borrow().present(
                        hwnd,
                        rect_at(
                            POINT {
                                x: rect.left,
                                y: rect.top,
                            },
                            size,
                        ),
                        self.border.get(),
                        self.opacity.get(),
                    )
                }
                id if (OPACITY_FIRST..OPACITY_FIRST + OPACITIES.len()).contains(&id) => {
                    let alpha = OPACITIES[id - OPACITY_FIRST];
                    self.renderer.borrow().present(
                        hwnd,
                        self.content_bounds(hwnd)?,
                        self.border.get(),
                        alpha,
                    )?;
                    self.opacity.set(alpha);
                    Ok(())
                }
                BORDER => self.update_border(
                    hwnd,
                    if self.border.get() == 0 {
                        border_width(GetDpiForWindow(hwnd))
                    } else {
                        0
                    },
                ),
                THROUGH => set_click_through(hwnd, true),
                ROTATE => self.rotate(hwnd),
                OCR => PostMessageW(
                    Some(self.owner),
                    WM_PIN_OCR,
                    WPARAM(0),
                    LPARAM(hwnd.0 as isize),
                ),
                HIDE => {
                    let _ = ShowWindow(hwnd, SW_HIDE);
                    Ok(())
                }
                HIDE_GROUP => {
                    hide_group(self.owner, self.group.get());
                    Ok(())
                }
                id if (GROUP_FIRST..GROUP_FIRST + 4).contains(&id) => {
                    self.group.set((id - GROUP_FIRST) as u8);
                    Ok(())
                }
                TOPMOST => {
                    let on_top = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0 != 0;
                    let z_order = if on_top { HWND_NOTOPMOST } else { HWND_TOPMOST };
                    SetWindowPos(
                        hwnd,
                        Some(z_order),
                        0,
                        0,
                        0,
                        0,
                        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                    )
                }
                CLOSE => PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)),
                _ => Ok(()),
            }
        }
    }
}

fn rotate(frame: &Frame) -> Frame {
    let (width, height) = (frame.height, frame.width);
    let mut pixels = vec![0; frame.pixels.len()];
    for y in 0..frame.height as usize {
        for x in 0..frame.width as usize {
            let src = (y * frame.width as usize + x) * 4;
            let dst = (x * width as usize + width as usize - 1 - y) * 4;
            pixels[dst..dst + 4].copy_from_slice(&frame.pixels[src..src + 4]);
        }
    }
    let bounds = RECT {
        left: frame.bounds.left,
        top: frame.bounds.top,
        right: frame.bounds.left + width as i32,
        bottom: frame.bounds.top + height as i32,
    };
    Frame {
        bounds,
        width,
        height,
        pixels,
    }
}

unsafe extern "system" fn proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        if crate::popup::menu::handle_message(message, wparam, lparam) {
            return LRESULT(1);
        }
        let pointer = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const PinImage;
        if message == WM_NCDESTROY && !pointer.is_null() {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            let image = Rc::from_raw(pointer);
            notify_changed(image.owner);
            drop(image);
            return DefWindowProcW(hwnd, message, wparam, lparam);
        }
        if pointer.is_null() {
            return DefWindowProcW(hwnd, message, wparam, lparam);
        }
        Rc::increment_strong_count(pointer);
        let image = Rc::from_raw(pointer);
        let coordinates = POINT {
            x: lparam.0 as i16 as i32,
            y: (lparam.0 >> 16) as i16 as i32,
        };
        let result = match message {
            WM_LBUTTONDOWN => {
                let mut cursor = POINT::default();
                image.content_bounds(hwnd).and_then(|rect| {
                    GetCursorPos(&mut cursor).map(|_| {
                        image.drag.set(Some((
                            cursor,
                            POINT {
                                x: rect.left,
                                y: rect.top,
                            },
                        )));
                        let _ = SetCapture(hwnd);
                    })
                })
            }
            WM_MOUSEMOVE if let Some((start, origin)) = image.drag.get() => {
                let mut cursor = POINT::default();
                let inset = image.border.get() * 2;
                GetCursorPos(&mut cursor).and_then(|_| {
                    SetWindowPos(
                        hwnd,
                        None,
                        origin.x + cursor.x - start.x - inset,
                        origin.y + cursor.y - start.y - inset,
                        0,
                        0,
                        SWP_NOACTIVATE | SWP_NOSIZE | SWP_NOZORDER,
                    )
                })
            }
            WM_LBUTTONUP => {
                if image.drag.take().is_some() {
                    let _ = ReleaseCapture();
                }
                Ok(())
            }
            WM_CAPTURECHANGED => {
                image.drag.set(None);
                Ok(())
            }
            WM_MOUSEWHEEL => image.zoom(hwnd, wparam, coordinates),
            WM_CONTEXTMENU => image.menu(hwnd, coordinates),
            // Moving or resizing a layered window can send this synchronously during rendering.
            WM_DPICHANGED => PostMessageW(Some(hwnd), WM_REFRESH_BORDER, WPARAM(0), LPARAM(0)),
            WM_REFRESH_BORDER => {
                let width = if image.border.get() > 0 {
                    border_width(GetDpiForWindow(hwnd))
                } else {
                    0
                };
                image.update_border(hwnd, width)
            }
            WM_TIMER if wparam.0 == THROUGH_TIMER => {
                let _ = KillTimer(Some(hwnd), THROUGH_TIMER);
                if image.renderer.borrow().hint.get() == ThroughHint::Expanded {
                    image.set_hint(hwnd, ThroughHint::Compact)
                } else {
                    Ok(())
                }
            }
            WM_LBUTTONDBLCLK => PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)),
            WM_KEYDOWN if wparam.0 == VK_ESCAPE.0 as usize => {
                PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0))
            }
            _ => return DefWindowProcW(hwnd, message, wparam, lparam),
        };
        if result.is_ok() && matches!(message, WM_LBUTTONUP | WM_MOUSEWHEEL | WM_CONTEXTMENU) {
            notify_changed(image.owner);
        }
        if let Err(error) = result {
            report_error(Some(hwnd), "贴图操作失败", &error);
        }
        LRESULT(0)
    }
}

#[derive(Serialize, Deserialize)]
struct SavedPin {
    id: String,
    // Existing backups already use image bounds because older pins had no border.
    rect: [i32; 4],
    opacity: u8,
    group: u8,
    visible: bool,
    topmost: bool,
    transparent: bool,
    #[serde(default)]
    border_hidden: bool,
}

#[derive(Default, Serialize, Deserialize)]
struct Backup {
    pins: Vec<SavedPin>,
}

pub(crate) fn backup_dir() -> Result<PathBuf> {
    Ok(crate::data::local()?.join("pins"))
}

fn valid_backup_id(id: &str) -> bool {
    !id.is_empty() && id.len() < 64 && id.bytes().all(|byte| byte == b'-' || byte.is_ascii_digit())
}
fn data_error(error: impl std::fmt::Display) -> Error {
    Error::new(E_FAIL, error.to_string())
}

fn read_backup(path: &std::path::Path) -> Result<Backup> {
    match fs::read_to_string(path.join("index.toml")) {
        Ok(text) => toml::from_str(&text).map_err(data_error),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Backup::default()),
        Err(error) => Err(data_error(error)),
    }
}

// Only snapshot window state on the UI thread. The worker owns no HWND
// or borrowed PinImage and a later rotation replaces, never mutates, the frame.
pub struct Snapshot(Vec<(SavedPin, Arc<Frame>)>);

pub fn snapshot(owner: HWND) -> Result<Snapshot> {
    let mut pins = Vec::new();
    for hwnd in windows_owned(owner) {
        let Some(image) = pin_image(hwnd) else {
            continue;
        };
        let id = image.id.borrow().clone();
        let bounds = image.content_bounds(hwnd)?;
        let style = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) } as u32;
        let pin = SavedPin {
            id,
            rect: [bounds.left, bounds.top, bounds.right, bounds.bottom],
            opacity: image.opacity.get(),
            group: image.group.get(),
            visible: unsafe { IsWindowVisible(hwnd) }.as_bool(),
            topmost: style & WS_EX_TOPMOST.0 != 0,
            transparent: style & WS_EX_TRANSPARENT.0 != 0,
            border_hidden: image.border.get() == 0,
        };
        pins.push((pin, image.frame.borrow().clone()));
    }
    Ok(Snapshot(pins))
}

impl Snapshot {
    pub fn save(self) -> Result<()> {
        self.write(&backup_dir()?)
    }

    fn write(self, directory: &std::path::Path) -> Result<()> {
        self.write_with(directory, output::png_bytes)
    }

    fn write_with(
        self,
        directory: &std::path::Path,
        mut encode: impl FnMut(&Frame) -> Result<Vec<u8>>,
    ) -> Result<()> {
        let old = read_backup(directory)?;
        let mut pins = Vec::new();
        let mut created = Vec::new();
        let result = (|| {
            // Keep independent files and IDs, but encode a shared frame only
            // once per snapshot. Process one group at a time to bound PNG memory.
            let mut groups = std::collections::HashMap::new();
            for (pin, frame) in self.0 {
                let path = directory.join(format!("{}.png", pin.id));
                if !path.try_exists().map_err(data_error)? {
                    let group = groups
                        .entry(Arc::as_ptr(&frame))
                        .or_insert_with(|| (frame, Vec::new()));
                    group.1.push(path);
                }
                pins.push(pin);
            }
            if !groups.is_empty() {
                fs::create_dir_all(directory).map_err(data_error)?;
            }
            for (frame, paths) in groups.into_values() {
                let bytes = encode(&frame)?;
                for path in paths {
                    output::write_image(&path, &bytes).map_err(data_error)?;
                    created.push(path);
                }
            }
            if pins.is_empty() && old.pins.is_empty() {
                return Ok(());
            }
            fs::create_dir_all(directory).map_err(data_error)?;
            let backup = Backup { pins };
            let text = toml::to_string(&backup).map_err(data_error)?;
            output::write_image(&directory.join("index.toml"), text.as_bytes())
                .map_err(data_error)?;
            for previous in old.pins {
                if valid_backup_id(&previous.id)
                    && !backup.pins.iter().any(|pin| pin.id == previous.id)
                {
                    let _ = fs::remove_file(directory.join(format!("{}.png", previous.id)));
                }
            }
            Ok(())
        })();
        if result.is_err() {
            for path in created {
                let _ = fs::remove_file(path);
            }
        }
        result
    }
}

pub fn restore_all(instance: HINSTANCE, owner: HWND, options: Rc<RefCell<Settings>>) -> Result<()> {
    let directory = backup_dir()?;
    restore_from(instance, owner, options, &directory)
}

fn restore_from(
    instance: HINSTANCE,
    owner: HWND,
    options: Rc<RefCell<Settings>>,
    directory: &std::path::Path,
) -> Result<()> {
    if !options.borrow().restore_pins {
        return Ok(());
    }
    let backup = read_backup(directory)?;
    let mut errors = Vec::new();
    for pin in backup.pins {
        let restored = (|| {
            if !valid_backup_id(&pin.id) {
                return Err(Error::new(E_FAIL, "无效贴图备份 ID"));
            }
            let mut frame = output::decode_image(
                &fs::read(directory.join(format!("{}.png", pin.id))).map_err(data_error)?,
                image::ImageFormat::Png,
            )?;
            let [left, top, right, bottom] = pin.rect;
            frame.bounds = RECT {
                left,
                top,
                right: left.saturating_add(frame.width as i32),
                bottom: top.saturating_add(frame.height as i32),
            };
            let hwnd = create(instance, owner, frame, false, options.clone())?;
            let result = (|| {
                let image =
                    unsafe { &*(GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const PinImage) };
                let rect = RECT {
                    left,
                    top,
                    right,
                    bottom,
                };
                let monitor = target_monitor(rect, false);
                let border = if pin.border_hidden {
                    0
                } else {
                    monitor_border(monitor)
                };
                let area = inset_rect(work_area(monitor), border * 2);
                let size = SIZE {
                    cx: right.saturating_sub(left),
                    cy: bottom.saturating_sub(top),
                };
                if size.cx <= 0 || size.cy <= 0 {
                    return Err(Error::new(E_FAIL, "贴图尺寸无效"));
                }
                let content = positioned_rect(area, POINT { x: left, y: top }, size);
                image
                    .renderer
                    .borrow()
                    .present(hwnd, content, border, pin.opacity)?;
                image.id.replace(pin.id);
                image.opacity.set(pin.opacity);
                image.border.set(border);
                image.group.set(pin.group.min(3));
                set_click_through(hwnd, pin.transparent)?;
                unsafe {
                    if !pin.topmost {
                        SetWindowPos(
                            hwnd,
                            Some(HWND_NOTOPMOST),
                            0,
                            0,
                            0,
                            0,
                            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                        )?;
                    }
                    if pin.visible {
                        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                    }
                }
                Ok(())
            })();
            if result.is_err() {
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
            }
            result
        })();
        if let Err(error) = restored {
            crate::log_error("恢复贴图", &error);
            errors.push(crate::user_message(&error));
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(Error::new(E_FAIL, errors.join("\n")))
    }
}

#[derive(Clone, PartialEq)]
struct SurfaceStyle {
    border: i32,
    hint: ThroughHint,
    dpi: u32,
    opacity: u8,
}

// Copies share the source bitmap and its compatible DC target on the UI
// thread. Each redraw binds a fresh surface and completes before presenting
// the window. A clone can keep displaying the previous surface unchanged.
#[derive(Clone)]
struct Renderer {
    target: ID2D1DCRenderTarget,
    bitmap: ID2D1Bitmap,
    light_border: ID2D1SolidColorBrush,
    dark_border: ID2D1SolidColorBrush,
    hint: Cell<ThroughHint>,
    surface: RefCell<Option<(Rc<Surface>, SurfaceStyle)>>,
}

fn premultiply(pixels: &[u8]) -> Cow<'_, [u8]> {
    let Some(first) = pixels.as_chunks::<4>().0.iter().position(|p| p[3] != 255) else {
        return Cow::Borrowed(pixels);
    };
    let mut result = pixels.to_vec();
    for pixel in &mut result.as_chunks_mut::<4>().0[first..] {
        let alpha = u16::from(pixel[3]);
        for channel in &mut pixel[..3] {
            *channel = ((u16::from(*channel) * alpha + 127) / 255) as u8;
        }
    }
    Cow::Owned(result)
}

impl Renderer {
    fn new(frame: &Frame) -> Result<Self> {
        let format = D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        };
        let premultiplied = premultiply(&frame.pixels);
        unsafe {
            let factory = crate::output::drawing_factory()?;
            let target = factory.CreateDCRenderTarget(&D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                pixelFormat: format,
                dpiX: 96.0,
                dpiY: 96.0,
                ..Default::default()
            })?;
            let bitmap = target.CreateBitmap(
                D2D_SIZE_U {
                    width: frame.width,
                    height: frame.height,
                },
                Some(premultiplied.as_ptr().cast()),
                frame.width * 4,
                &D2D1_BITMAP_PROPERTIES {
                    pixelFormat: format,
                    dpiX: 96.0,
                    dpiY: 96.0,
                },
            )?;
            let light_border = target.CreateSolidColorBrush(&LIGHT_BORDER, None)?;
            let dark_border = target.CreateSolidColorBrush(&DARK_BORDER, None)?;
            Ok(Self {
                target,
                bitmap,
                light_border,
                dark_border,
                hint: Cell::new(ThroughHint::Off),
                surface: RefCell::new(None),
            })
        }
    }

    fn present(&self, hwnd: HWND, content: RECT, border: i32, opacity: u8) -> Result<()> {
        let content_size = SIZE {
            cx: content.right.saturating_sub(content.left),
            cy: content.bottom.saturating_sub(content.top),
        };
        let size = SIZE {
            cx: content_size.cx.saturating_add(4 * border),
            cy: content_size.cy.saturating_add(4 * border),
        };
        // Apply transparency to the image alone while a readable hint is overlaid.
        let hint = self.hint.get();
        let (dpi, image_alpha, window_alpha) = match hint {
            ThroughHint::Off => (0, 255, opacity),
            _ => (unsafe { GetDpiForWindow(hwnd) }, opacity, 255),
        };
        let style = SurfaceStyle {
            border,
            hint,
            dpi,
            opacity: image_alpha,
        };
        let mut current = self.surface.borrow_mut();
        unsafe {
            if current
                .as_ref()
                .is_none_or(|(surface, cached)| surface.size != size || *cached != style)
            {
                let alpha = f32::from(style.opacity) / 255.0;
                current.take();
                let surface = Surface::padded(content_size, 2 * border)?;
                let bounds = rect_at(POINT::default(), size);
                self.target.BindDC(surface.dc, &bounds)?;
                self.target.BeginDraw();
                self.target.Clear(Some(&D2D1_COLOR_F::default()));
                if border > 0 {
                    let thickness = border as f32;
                    for (offset, brush) in [(0.5, &self.dark_border), (1.5, &self.light_border)] {
                        brush.SetOpacity(alpha);
                        let edge = thickness * offset;
                        self.target.DrawRectangle(
                            &D2D_RECT_F {
                                left: edge,
                                top: edge,
                                right: size.cx as f32 - edge,
                                bottom: size.cy as f32 - edge,
                            },
                            brush,
                            thickness,
                            None,
                        );
                    }
                }
                self.target.DrawBitmap(
                    &self.bitmap,
                    Some(&crate::toolbar::rect_f(inset_rect(bounds, 2 * border))),
                    alpha,
                    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                    None,
                );
                let result = hint.draw(&self.target, inset_rect(bounds, 2 * border), style.dpi);
                self.target.EndDraw(None, None)?;
                result?;
                *current = Some((Rc::new(surface), style));
            }
            let (surface, _) = current.as_ref().unwrap();
            surface.present(
                hwnd,
                POINT {
                    x: content.left - 2 * border,
                    y: content.top - 2 * border,
                },
                window_alpha,
            )
        }
    }
}

pub(crate) struct Surface {
    size: SIZE,
    pub(crate) dc: HDC,
    pixels: HBITMAP,
    previous: HGDIOBJ,
}

impl Surface {
    pub(crate) fn new(size: SIZE) -> Result<Self> {
        Self::padded(size, 0)
    }

    fn padded(size: SIZE, inset: i32) -> Result<Self> {
        if size.cx <= 0 || size.cy <= 0 || i64::from(size.cx) * i64::from(size.cy) > 67_108_864 {
            return Err(Error::new(E_FAIL, "贴图尺寸过大或无效"));
        }
        let size = SIZE {
            cx: size.cx + 2 * inset,
            cy: size.cy + 2 * inset,
        };
        let bitmap = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: size.cx,
                biHeight: -size.cy,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        unsafe {
            let dc = CreateCompatibleDC(None);
            if dc.is_invalid() {
                return Err(Error::from_thread());
            }
            let mut bits = std::ptr::null_mut();
            let pixels =
                match CreateDIBSection(Some(dc), &bitmap, DIB_RGB_COLORS, &mut bits, None, 0) {
                    Ok(pixels) => pixels,
                    Err(error) => {
                        let _ = DeleteDC(dc);
                        return Err(error);
                    }
                };
            let previous = SelectObject(dc, HGDIOBJ(pixels.0));
            if previous.is_invalid() {
                let error = Error::from_thread();
                let _ = DeleteObject(HGDIOBJ(pixels.0));
                let _ = DeleteDC(dc);
                return Err(error);
            }
            Ok(Self {
                size,
                dc,
                pixels,
                previous,
            })
        }
    }

    pub(crate) fn present(&self, hwnd: HWND, point: POINT, opacity: u8) -> Result<()> {
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: opacity,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        unsafe {
            UpdateLayeredWindow(
                hwnd,
                None,
                Some(&point),
                Some(&self.size),
                Some(self.dc),
                Some(&POINT::default()),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            )
        }
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.previous);
            let _ = DeleteObject(HGDIOBJ(self.pixels.0));
            let _ = DeleteDC(self.dc);
        }
    }
}

#[cfg(test)]
pub(crate) fn surface_pixels(surface: &Surface) -> Vec<u8> {
    unsafe {
        let mut bitmap = DIBSECTION::default();
        let size = GetObjectW(
            GetCurrentObject(surface.dc, OBJ_BITMAP),
            size_of::<DIBSECTION>() as i32,
            Some((&raw mut bitmap).cast()),
        );
        assert_eq!(size, size_of::<DIBSECTION>() as i32);
        let bm = bitmap.dsBm;
        assert_eq!(bm.bmWidthBytes, bm.bmWidth * 4);
        assert!(!bm.bmBits.is_null());
        let _ = GdiFlush();
        std::slice::from_raw_parts(
            bm.bmBits.cast::<u8>(),
            bm.bmWidthBytes as usize * bm.bmHeight.unsigned_abs() as usize,
        )
        .to_vec()
    }
}

#[cfg(test)]
pub(crate) fn export_preview(surface: &Surface, path: std::ffi::OsString) {
    let mut bytes = surface_pixels(surface);
    for pixel in bytes.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
        pixel[3] = 255;
    }
    image::save_buffer(
        path,
        &bytes,
        surface.size.cx as u32,
        surface.size.cy as u32,
        image::ColorType::Rgba8,
    )
    .unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;

    #[test]
    fn shared_backup_encodes_once_and_removes_files_independently() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let frame = Arc::new(Frame {
            width: 1,
            height: 1,
            bounds: RECT {
                right: 1,
                bottom: 1,
                ..Default::default()
            },
            pixels: vec![1, 2, 3, 255],
        });
        let pin = |id: &str| {
            (
                SavedPin {
                    id: id.into(),
                    rect: [0, 0, 1, 1],
                    opacity: 255,
                    group: 0,
                    visible: true,
                    topmost: true,
                    transparent: false,
                    border_hidden: false,
                },
                frame.clone(),
            )
        };
        let mut calls = 0;
        Snapshot(vec![pin("1"), pin("2")]).write_with(dir.path(), |frame| {
            calls += 1;
            output::png_bytes(frame)
        })?;
        assert_eq!(calls, 1);
        let first = dir.path().join("1.png");
        let second = dir.path().join("2.png");
        assert_eq!(fs::read(&first)?, fs::read(&second)?);
        Snapshot(vec![pin("2")])
            .write_with(dir.path(), |_| panic!("must reuse existing backup"))?;
        assert!(!first.exists());
        assert!(second.exists());
        assert_eq!(read_backup(dir.path())?.pins.len(), 1);
        Ok(())
    }

    #[test]
    fn opaque_pins_borrow_pixels_and_alpha_pins_keep_source_intact() {
        let pixels = [4, 5, 6, 255, 255, 100, 1, 128, 10, 20, 30, 0];
        assert!(matches!(premultiply(&pixels[..4]), Cow::Borrowed(_)));
        assert_eq!(
            &*premultiply(&pixels),
            &[4, 5, 6, 255, 128, 50, 1, 128, 0, 0, 0, 0]
        );
        assert_eq!(pixels[4], 255);
    }

    #[test]
    fn scales_about_the_cursor_and_preserves_image_proportions() {
        let rect = RECT {
            left: -400,
            top: 90,
            right: 0,
            bottom: 290,
        };
        let cursor = POINT { x: -300, y: 140 };
        let new_size = scaled_size(400, 200, 1.2);
        assert_eq!((new_size.cx, new_size.cy), (480, 240));
        assert_eq!(
            anchor_resize(rect, cursor, new_size),
            POINT { x: -420, y: 80 }
        );
        assert_eq!(
            (border_width(96), border_width(144), border_width(192)),
            (1, 2, 2)
        );
    }

    fn pin_instance() -> Result<HINSTANCE> {
        let instance = unsafe { HINSTANCE(GetModuleHandleW(None)?.0) };
        static REGISTER: std::sync::OnceLock<Result<()>> = std::sync::OnceLock::new();
        REGISTER.get_or_init(|| register(instance)).clone()?;
        Ok(instance)
    }

    #[test]
    #[ignore = "opens a pinned image menu and captures the Windows desktop"]
    fn capture_hotkey_freezes_pin_menu() -> Result<()> {
        use crate::tray_tests::{capture_menu, menu_host};
        unsafe {
            let host = menu_host()?;
            let frame = Frame {
                bounds: RECT {
                    left: 120,
                    top: 130,
                    right: 152,
                    bottom: 146,
                },
                width: 32,
                height: 16,
                pixels: [32, 64, 192, 255].repeat(32 * 16),
            };
            let pin = show(
                pin_instance()?,
                host,
                frame,
                false,
                Rc::new(RefCell::new(Settings::default())),
            )?;
            let scene = capture_menu(host, || {
                for key in [VK_DOWN, VK_DOWN, VK_DOWN, VK_DOWN, VK_RIGHT] {
                    PostMessageW(Some(pin), WM_KEYDOWN, WPARAM(key.0 as usize), LPARAM(1)).unwrap();
                }
                SendMessageW(
                    pin,
                    WM_CONTEXTMENU,
                    Some(WPARAM(pin.0 as usize)),
                    Some(LPARAM((140 << 16) | 130)),
                );
            })?;
            let point = POINT {
                x: 150 - scene.frame.bounds.left,
                y: 160 - scene.frame.bounds.top,
            };
            assert!(
                scene
                    .regions
                    .layers_at(point)
                    .iter()
                    .any(|r| r.kind == crate::regions::RegionKind::Window
                        && (r.bounds.left - point.x).abs() < 30
                        && (r.bounds.top - point.y).abs() < 30)
            );
            assert_eq!(
                (*(GetWindowLongPtrW(pin, GWLP_USERDATA) as *const PinImage))
                    .opacity
                    .get(),
                255
            );
            DestroyWindow(pin)?;
            DestroyWindow(host)?;
        }
        Ok(())
    }

    #[test]
    fn click_through_hint_only_changes_the_displayed_pin() -> Result<()> {
        let instance = pin_instance()?;
        let frame = Frame {
            bounds: RECT {
                left: 0,
                top: 0,
                right: 640,
                bottom: 240,
            },
            width: 640,
            height: 240,
            pixels: (0..240)
                .flat_map(|y| {
                    (0..640).flat_map(move |x| [240, (222 - y / 6) as u8, (170 + x / 9) as u8, 255])
                })
                .collect(),
        };
        let original = frame.pixels.clone();
        let hwnd = create(
            instance,
            HWND::default(),
            frame,
            false,
            Rc::new(RefCell::new(Settings::default())),
        )?;
        let image = pin_image(hwnd).unwrap();
        let snapshot = |name: &str| {
            let renderer = image.renderer.borrow();
            let cached = renderer.surface.borrow();
            let (surface, _) = cached.as_ref().unwrap();
            if let Some(dir) = std::env::var_os("ST_PIN_PREVIEW") {
                export_preview(surface, PathBuf::from(dir).join(name).into_os_string());
            }
            surface_pixels(surface)
        };
        let timeout = || unsafe {
            SendMessageW(hwnd, WM_TIMER, Some(WPARAM(THROUGH_TIMER)), None);
        };
        let clean = snapshot("original.png");
        set_click_through(hwnd, true)?;
        let full = snapshot("through.png");
        assert!(full != clean);
        timeout();
        let compact = snapshot("compact.png");
        assert!(compact != full && compact != clean);
        assert_eq!(with_frame(hwnd, |f| f.pixels == original), Some(true));
        set_click_through(hwnd, false)?;
        timeout(); // A queued timer must not bring the badge back.
        assert!(snapshot("restored.png") == clean);
        image.update_border(hwnd, 0)?;
        image.opacity.set(64);
        set_click_through(hwnd, true)?;
        let faded = snapshot("faded.png");
        assert_eq!(faded.last(), Some(&64));
        assert!(faded.as_chunks::<4>().0.iter().any(|px| px[3] > 225));
        set_click_through(hwnd, false)?;
        unsafe {
            DestroyWindow(hwnd)?;
        }
        Ok(())
    }

    #[test]
    fn native_pins_have_independent_surfaces_and_restore_interaction() -> Result<()> {
        let instance = pin_instance()?;
        struct Window(HWND);
        impl Drop for Window {
            fn drop(&mut self) {
                unsafe {
                    let _ = DestroyWindow(self.0);
                }
            }
        }
        let owner = Window(unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("Static"),
                w!(""),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(instance),
                None,
            )?
        });
        let frame = || Frame {
            bounds: RECT {
                left: 120,
                top: 130,
                right: 152,
                bottom: 146,
            },
            width: 32,
            height: 16,
            pixels: [32, 64, 192, 128].repeat(32 * 16),
        };
        let options = Rc::new(RefCell::new(Settings::default()));
        let first = Window(create(instance, owner.0, frame(), false, options.clone())?);
        let second = Window(create(instance, owner.0, frame(), false, options)?);
        let first_image =
            unsafe { &*(GetWindowLongPtrW(first.0, GWLP_USERDATA) as *const PinImage) };
        let second_image =
            unsafe { &*(GetWindowLongPtrW(second.0, GWLP_USERDATA) as *const PinImage) };
        assert!(!reveal_paste(owner.0, 0)?);
        first_image.clipboard_sequence.set(123);
        assert!(!reveal_paste(owner.0, 124)?);
        assert!(reveal_paste(owner.0, 123)?);
        assert!(unsafe { IsWindowVisible(first.0) }.as_bool());
        assert_eq!(windows_owned(owner.0).len(), 2);
        let duplicate = Window(first_image.duplicate(first.0)?);
        let shared = with_frame(duplicate.0, Arc::clone).unwrap();
        assert!(Arc::ptr_eq(&shared, &first_image.frame.borrow()));
        let copy = pin_image(duplicate.0).unwrap();
        assert_eq!(copy.clipboard_sequence.get(), 0);
        assert_eq!(windows_owned(owner.0).len(), 3);
        let cached = |image: &PinImage| {
            let renderer = image.renderer.borrow();
            let surface = renderer.surface.borrow();
            (
                renderer.bitmap.clone(),
                Rc::clone(&surface.as_ref().unwrap().0),
            )
        };
        {
            let (bitmap, surface) = cached(first_image);
            let original = surface_pixels(&surface);
            assert_eq!(cached(&copy).0, bitmap);
            assert!(Rc::ptr_eq(&cached(&copy).1, &surface));
            copy.update_border(duplicate.0, 0)?;
            assert!(!Rc::ptr_eq(&cached(&copy).1, &surface));
            copy.rotate(duplicate.0)?;
            assert_ne!(cached(&copy).0, bitmap);
            assert_eq!(cached(first_image).0, bitmap);
            assert_eq!(surface_pixels(&cached(first_image).1), original);
            assert_eq!(first_image.frame.borrow().width, 32);
        }
        drop(copy);
        drop(duplicate);
        unsafe {
            let _ = ShowWindow(first.0, SW_HIDE);
        }
        let initial = first_image.content_bounds(first.0)?;
        let other_initial = window_bounds(second.0)?;
        let cursor = POINT {
            x: initial.left + 10,
            y: initial.top + 5,
        };
        let packed_point = (cursor.x as u16 as usize) | ((cursor.y as u16 as usize) << 16);
        unsafe {
            SendMessageW(
                first.0,
                WM_MOUSEWHEEL,
                Some(WPARAM((WHEEL_DELTA as usize) << 16)),
                Some(LPARAM(packed_point as isize)),
            );
        }
        let resized = first_image.content_bounds(first.0)?;
        assert_eq!(
            (resized.right - resized.left, resized.bottom - resized.top),
            (38, 19)
        );
        assert_eq!(
            resized,
            rect_at(
                anchor_resize(initial, cursor, SIZE { cx: 38, cy: 19 }),
                SIZE { cx: 38, cy: 19 }
            )
        );
        assert_eq!(window_bounds(second.0)?, other_initial);
        let has_transparent = |hwnd| unsafe {
            GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TRANSPARENT.0 != 0
        };
        set_click_through(first.0, true)?;
        assert!(has_transparent(first.0));
        assert!(!has_transparent(second.0));
        restore_interaction(owner.0)?;
        assert!(!has_transparent(first.0));
        let renderer = first_image.renderer.borrow();
        let sample = renderer.surface.borrow();
        let (surface, SurfaceStyle { border, .. }) = sample.as_ref().unwrap();
        let inset = (2 * border) as usize;
        let bytes = surface_pixels(surface);
        let pixel = |x, y| bytes.as_chunks::<4>().0[y * surface.size.cx as usize + x];
        assert_eq!(pixel(inset, inset + 4), [16, 32, 96, 128]);
        let light = pixel(*border as usize, inset + 4);
        let dark = pixel(0, inset + 4);
        // Premultiplied channels are the result on black. Add the uncovered white for white.
        assert!(light[2] > 180);
        assert!(u16::from(dark[2]) + 255 - u16::from(dark[3]) < 90);
        drop(sample);
        drop(renderer);
        first_image.rotate(first.0)?;
        assert_eq!(
            (
                first_image.frame.borrow().width,
                first_image.frame.borrow().height
            ),
            (16, 32)
        );
        first_image.renderer.borrow().present(
            first.0,
            first_image.content_bounds(first.0)?,
            first_image.border.get(),
            128,
        )?;
        first_image.opacity.set(128);
        first_image.group.set(2);
        let second_content = second_image.content_bounds(second.0)?;
        second_image.update_border(second.0, 0)?;
        assert_eq!(window_bounds(second.0)?, second_content);
        assert_eq!(
            with_frame(second.0, |frame| frame.pixels.clone()).unwrap(),
            frame().pixels
        );
        set_click_through(second.0, true)?;
        let directory = std::env::temp_dir().join(format!("st-pins-test-{}", new_id()));
        snapshot(owner.0)?.write(&directory)?;
        assert_eq!(read_backup(&directory)?.pins.len(), 2);
        drop(first);
        drop(second);
        restore_from(
            instance,
            owner.0,
            Rc::new(RefCell::new(Settings::default())),
            &directory,
        )?;
        let restored = windows_owned(owner.0);
        assert_eq!(restored.len(), 2);
        assert!(restored.iter().any(|&hwnd| {
            let image = unsafe { &*(GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const PinImage) };
            image.group.get() == 2
                && image.opacity.get() == 128
                && image.frame.borrow().width == 16
                && image.border.get() > 0
        }));
        assert!(restored.iter().any(|&hwnd| {
            let image = unsafe { &*(GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const PinImage) };
            image.border.get() == 0
                && window_bounds(hwnd).ok() == Some(second_content)
                && has_transparent(hwnd)
                && image.renderer.borrow().hint.get() == ThroughHint::Expanded
                && image.frame.borrow().pixels == frame().pixels
        }));
        for hwnd in restored {
            unsafe {
                DestroyWindow(hwnd)?;
            }
        }
        snapshot(owner.0)?.write(&directory)?;
        fs::remove_file(directory.join("index.toml")).map_err(data_error)?;
        fs::remove_dir(directory).map_err(data_error)?;
        Ok(())
    }
}
