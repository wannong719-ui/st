use super::Frame;
use crate::{
    pin::Surface,
    popup::{self, Anchor, Font, Style},
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};
use windows::{
    Win32::{
        Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM},
        Graphics::{Dwm::*, Gdi::*},
        UI::{
            Controls::{
                DRAWITEMSTRUCT, EM_GETLINECOUNT, EM_GETRECT, EM_SETLIMITTEXT, EM_SETREADONLY,
                EM_SETSEL, ODS_DISABLED, ODS_FOCUS, ODS_NOFOCUSRECT, ODS_SELECTED, ShowScrollBar,
                WM_MOUSELEAVE,
            },
            Input::KeyboardAndMouse::*,
            Shell::{DefSubclassProc, SetWindowSubclass},
            WindowsAndMessaging::*,
        },
    },
    core::{Error, PCWSTR, Result, w},
};

mod image;
#[cfg(test)]
mod tests;
use image::Zoom;

const CLASS: PCWSTR = w!("StOcrResult");
const EDIT: usize = 10;
const COPY: usize = 11;
const SAVE: usize = 12;
const PIN: usize = 13;
const TRANSLATE: usize = 14;
pub const WM_TRANSLATE_OCR: u32 = WM_APP + 19;

const SMALLER: usize = 15;
const ACTUAL: usize = 16;
const LARGER: usize = 17;
const FIT: usize = 18;
const CLOSE: usize = 19;
const CLOSE_SPACE: i32 = 40;
const HEADER: i32 = 56;
const FOOTER: i32 = 72;
const FEEDBACK: usize = 1;

pub struct View {
    pub image: Option<Arc<Frame>>,
    pub translate: bool,
    pub label: &'static str,
    light: bool,
}

impl View {
    pub fn plain(light: bool) -> Self {
        Self {
            image: None,
            translate: false,
            label: "识别结果",
            light,
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Pending,
    Ready,
    Failed,
}

struct State {
    view: View,
    style: RefCell<Style>,
    phase: Cell<Phase>,
    pinned: Cell<bool>,
    copied: Cell<bool>,
    hover: Cell<usize>,
    count: Cell<usize>,
    zoom: Zoom,
    buffer: RefCell<Option<Surface>>,
}

#[derive(Clone, Copy)]
struct Layout {
    width: i32,
    height: i32,
    split: i32,
    viewport: RECT,
}

impl State {
    // Compact results use the same header for the title and window controls.
    // Image viewers keep the normal Windows caption and maximize controls.
    fn header_end(&self, width: i32) -> i32 {
        if self.view.image.is_none() {
            width - CLOSE_SPACE
        } else {
            width
        }
    }

    fn layout(&self, hwnd: HWND) -> Layout {
        let mut r = RECT::default();
        unsafe {
            let _ = GetClientRect(hwnd, &mut r);
        }
        let style = self.style.borrow();
        let dip = |v: i32| (v as f32 / style.scale).round() as i32;
        let width = dip(r.right);
        let height = dip(r.bottom);
        let split = if self.view.image.is_some() {
            (width * 55 / 100).min(width - 362).max(0)
        } else {
            0
        };
        Layout {
            width,
            height,
            split,
            viewport: RECT {
                left: 0,
                top: style.px(HEADER),
                right: style.px(split),
                bottom: r.bottom,
            },
        }
    }

    fn position(&self, hwnd: HWND) -> Result<()> {
        self.buffer.take();
        let Layout {
            width: w,
            height: h,
            split: x,
            viewport,
        } = self.layout(hwnd);
        let scale = self.style.borrow().scale;
        let px = |v: i32| (v as f32 * scale).round() as i32;
        if let Some(img) = &self.view.image {
            self.zoom.constrain(img, viewport, px(20));
        }
        let place = |id: usize, l: i32, t: i32, width: i32, height: i32| -> Result<()> {
            unsafe {
                if let Ok(child) = GetDlgItem(Some(hwnd), id as i32) {
                    MoveWindow(
                        child,
                        px(l),
                        px(t),
                        px(width.max(1)),
                        px(height.max(1)),
                        false,
                    )?;
                    let _ = InvalidateRect(Some(child), None, false);
                }
            }
            Ok(())
        };
        place(
            EDIT,
            x + 22,
            HEADER + 19,
            w - x - 39,
            h - HEADER - FOOTER - 38,
        )?;
        place(PIN, self.header_end(w) - 49, 11, 34, 34)?;
        place(CLOSE, w - 49, 11, 34, 34)?;
        place(COPY, w - 134, h - 55, 114, 38)?;
        place(SAVE, w - 247, h - 55, 103, 38)?;
        place(TRANSLATE, x + 15, h - 55, 88, 38)?;
        place(SMALLER, x - 220, 11, 34, 34)?;
        place(ACTUAL, x - 185, 11, 59, 34)?;
        place(LARGER, x - 125, 11, 34, 34)?;
        place(FIT, x - 80, 11, 64, 34)?;
        self.scrollbar(hwnd);
        refresh(hwnd);
        Ok(())
    }

    // A multiline EDIT reserves its native scrollbar even when the text fits.
    fn scrollbar(&self, hwnd: HWND) {
        unsafe {
            let Ok(edit) = GetDlgItem(Some(hwnd), EDIT as i32) else {
                return;
            };
            let mut rect = RECT::default();
            SendMessageW(
                edit,
                EM_GETRECT,
                None,
                Some(LPARAM((&raw mut rect) as isize)),
            );
            if rect.bottom <= rect.top {
                return;
            }
            let lines = SendMessageW(edit, EM_GETLINECOUNT, None, None).0;
            let dc = GetDC(Some(edit));
            if dc.is_invalid() {
                return;
            }
            let prev = SelectObject(dc, self.style.borrow().reading_font().into());
            let mut font = TEXTMETRICW::default();
            let measured = GetTextMetricsW(dc, &mut font).as_bool();
            SelectObject(dc, prev);
            ReleaseDC(Some(edit), dc);
            let show = lines * font.tmHeight as isize > (rect.bottom - rect.top) as isize;
            let visible = GetWindowLongW(edit, GWL_STYLE) as u32 & WS_VSCROLL.0 != 0;
            if measured && show != visible {
                let _ = ShowScrollBar(edit, SB_VERT, show);
            }
        }
    }

    fn sync_text(&self, hwnd: HWND) {
        self.scrollbar(hwnd);
        let ready = self.phase.get() == Phase::Ready;
        let count = if ready {
            result_text(hwnd)
                .unwrap_or_default()
                .chars()
                .filter(|c| !c.is_whitespace())
                .count()
        } else {
            0
        };
        self.count.set(count);
        self.copied.set(false);
        unsafe {
            for id in [COPY, SAVE, TRANSLATE] {
                if let Ok(btn) = GetDlgItem(Some(hwnd), id as i32) {
                    let _ = EnableWindow(btn, ready && count != 0);
                    let _ = InvalidateRect(Some(btn), None, false);
                }
            }
            let layout = self.layout(hwnd);
            let style = self.style.borrow();
            let r = RECT {
                left: layout.viewport.right,
                top: 0,
                right: style.px(layout.width),
                bottom: style.px(HEADER),
            };
            let _ = InvalidateRect(Some(hwnd), Some(&r), false);
        }
    }
}

fn refresh(hwnd: HWND) {
    unsafe {
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

pub fn register(instance: HINSTANCE) -> Result<()> {
    unsafe {
        let class = WNDCLASSW {
            style: CS_DBLCLKS,
            hInstance: instance,
            hIcon: crate::icon::application(instance)?,
            lpfnWndProc: Some(proc),
            lpszClassName: CLASS,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            ..Default::default()
        };
        if RegisterClassW(&class) == 0
            && windows::Win32::Foundation::GetLastError()
                != windows::Win32::Foundation::ERROR_CLASS_ALREADY_EXISTS
        {
            return Err(Error::from_thread());
        }
    }
    Ok(())
}

pub fn show_result(
    instance: HINSTANCE,
    owner: HWND,
    text: &str,
    light: bool,
    title: &str,
) -> Result<()> {
    create(
        instance,
        owner,
        title,
        text,
        View::plain(light),
        Phase::Ready,
        false,
    )
    .map(|_| ())
}

pub fn preview(
    instance: HINSTANCE,
    owner: HWND,
    text: &str,
    title: &str,
    light: bool,
) -> Result<()> {
    let mut view = View::plain(light);
    view.label = "划词翻译";
    create(instance, owner, title, text, view, Phase::Ready, true).map(|_| ())
}

// Dismissed pending windows stay hidden until their own worker completes.
// This keeps a stale result from being sent to a recycled handle.
pub struct PluginWindow(HWND);

impl PluginWindow {
    pub fn open(
        instance: HINSTANCE,
        owner: HWND,
        title: &str,
        text: &str,
        view: View,
    ) -> Result<Self> {
        create(instance, owner, title, text, view, Phase::Pending, false).map(Self)
    }

    pub fn focus(&self) {
        unsafe {
            let _ = ShowWindow(self.0, SW_RESTORE);
            let _ = SetForegroundWindow(self.0);
        }
    }

    pub fn complete(mut self, text: &str, ready: bool) -> Result<()> {
        unsafe {
            if !IsWindowVisible(self.0).as_bool() {
                return Ok(());
            }
            let state = state(self.0).ok_or_else(Error::from_thread)?;
            set_text(
                self.0,
                &state,
                text,
                if ready { Phase::Ready } else { Phase::Failed },
            )?;
            self.0 = HWND::default();
        }
        Ok(())
    }
}

impl Drop for PluginWindow {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = DestroyWindow(self.0);
            }
        }
    }
}

// A message can re-enter the window procedure via a control or a save dialog.
unsafe fn state(hwnd: HWND) -> Option<Rc<State>> {
    unsafe {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const State;
        if ptr.is_null() {
            return None;
        }
        Rc::increment_strong_count(ptr);
        Some(Rc::from_raw(ptr))
    }
}

fn set_text(hwnd: HWND, state: &State, value: &str, phase: Phase) -> Result<()> {
    let value: Vec<_> = value
        .replace("\r\n", "\n")
        .replace('\n', "\r\n")
        .encode_utf16()
        .chain(Some(0))
        .collect();
    unsafe {
        let edit = GetDlgItem(Some(hwnd), EDIT as i32)?;
        state.phase.set(phase);
        SendMessageW(
            edit,
            EM_SETREADONLY,
            Some(WPARAM(usize::from(phase != Phase::Ready))),
            None,
        );
        SetWindowTextW(edit, PCWSTR(value.as_ptr()))?;
        SendMessageW(edit, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(0)));
        state.sync_text(hwnd);
        refresh(hwnd);
    }
    Ok(())
}

fn create(
    instance: HINSTANCE,
    owner: HWND,
    title: &str,
    text: &str,
    view: View,
    phase: Phase,
    preview: bool,
) -> Result<HWND> {
    let anchor = Anchor::cursor()?;
    let work = anchor.work;
    let style = Style::new(anchor.scale, view.light)?;
    let (w, h) = if view.image.is_some() {
        (1090, 680)
    } else {
        (620, 430)
    };
    let (width, height) = (
        style.px(w).min(work.right - work.left),
        style.px(h).min(work.bottom - work.top),
    );
    let state = Rc::new(State {
        view,
        style: RefCell::new(style),
        phase: Cell::new(phase),
        pinned: Cell::new(true),
        copied: Cell::new(false),
        hover: Cell::new(0),
        count: Cell::new(0),
        zoom: Zoom::default(),
        buffer: RefCell::default(),
    });
    let title: Vec<_> = title.encode_utf16().chain(Some(0)).collect();
    unsafe {
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST
                | WS_EX_CONTROLPARENT
                | if state.view.image.is_some() {
                    WS_EX_APPWINDOW
                } else {
                    WS_EX_TOOLWINDOW
                },
            CLASS,
            PCWSTR(title.as_ptr()),
            WS_CLIPCHILDREN
                | if state.view.image.is_some() {
                    WS_OVERLAPPEDWINDOW
                } else {
                    WS_POPUP | WS_THICKFRAME | WS_SYSMENU
                },
            work.left + (work.right - work.left - width) / 2,
            work.top + (work.bottom - work.top - height) / 2,
            width,
            height,
            Some(owner),
            None,
            Some(instance),
            None,
        )?;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, Rc::into_raw(state.clone()) as isize);
        popup::round_window(hwnd);
        let dark = i32::from(!state.view.light);
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&raw const dark).cast(),
            4,
        );
        let setup = || -> Result<()> {
            for (id, label) in [
                (EDIT, ""),
                (TRANSLATE, "翻译"),
                (SAVE, "保存文本"),
                (COPY, "复制全文"),
                (SMALLER, "缩小"),
                (ACTUAL, "原始大小"),
                (LARGER, "放大"),
                (FIT, "适应窗口"),
                (PIN, "取消置顶"),
                (CLOSE, "关闭"),
            ] {
                if (id == TRANSLATE && !state.view.translate)
                    || ((SMALLER..=FIT).contains(&id) && state.view.image.is_none())
                    || (id == CLOSE && state.view.image.is_some())
                {
                    continue;
                }
                let label: Vec<_> = label.encode_utf16().chain(Some(0)).collect();
                let (class, flags) = if id == EDIT {
                    (
                        w!("EDIT"),
                        WS_VSCROLL.0
                            | (ES_MULTILINE | ES_AUTOVSCROLL | ES_WANTRETURN | ES_NOHIDESEL) as u32,
                    )
                } else {
                    (w!("BUTTON"), BS_OWNERDRAW as u32)
                };
                let child = CreateWindowExW(
                    WINDOW_EX_STYLE::default(),
                    class,
                    PCWSTR(label.as_ptr()),
                    WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(flags),
                    0,
                    0,
                    0,
                    0,
                    Some(hwnd),
                    Some(HMENU(id as _)),
                    Some(instance),
                    None,
                )?;
                SetWindowSubclass(child, Some(child_proc), id, 0).ok()?;
                if id == EDIT {
                    if !state.view.light {
                        let _ = windows::Win32::UI::Controls::SetWindowTheme(
                            child,
                            w!("DarkMode_Explorer"),
                            PCWSTR::null(),
                        );
                    }
                    SendMessageW(child, EM_SETLIMITTEXT, Some(WPARAM(4 * 1024 * 1024)), None);
                    SendMessageW(
                        child,
                        WM_SETFONT,
                        Some(WPARAM(state.style.borrow().reading_font().0 as usize)),
                        None,
                    );
                }
            }
            state.position(hwnd)?;
            set_text(hwnd, &state, text, phase)?;
            if preview || cfg!(test) {
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            } else {
                let _ = ShowWindow(hwnd, SW_SHOW);
                let _ = SetForegroundWindow(hwnd);
                let _ = SetFocus(Some(GetDlgItem(Some(hwnd), EDIT as i32)?));
            }
            Ok(())
        };
        if let Err(err) = setup() {
            let _ = DestroyWindow(hwnd);
            return Err(err);
        }
        Ok(hwnd)
    }
}

impl State {
    fn paint(&self, hwnd: HWND, dc: HDC, clip: RECT) -> Result<()> {
        let Layout {
            width: w,
            height: h,
            split: x,
            viewport,
        } = self.layout(hwnd);
        let style = self.style.borrow();
        let t = style.theme;
        let mut size = RECT::default();
        unsafe {
            GetClientRect(hwnd, &mut size)?;
        }
        if size.right == 0 || size.bottom == 0 {
            return Ok(());
        }
        // Reuse the backing bitmap while typing, zooming or dragging the original.
        let mut cache = self.buffer.borrow_mut();
        if cache.is_none() {
            *cache = Some(Surface::new(SIZE {
                cx: size.right,
                cy: size.bottom,
            })?);
        }
        let c = style.draw(cache.as_ref().unwrap().dc);
        unsafe {
            IntersectClipRect(c.dc, clip.left, clip.top, clip.right, clip.bottom);
        }
        c.fill([0, 0, w + 1, h + 1], 0, t.bg);
        if let Some(image) = self.view.image.as_ref() {
            c.text(
                "\u{eb9f}",
                Font::Icon,
                [15, 0, 28, HEADER],
                DT_CENTER,
                t.muted,
            );
            c.text("原图", Font::Title, [48, 0, 46, HEADER], DT_LEFT, t.text);
            if x > 420 {
                c.text(
                    &format!("{} × {}", image.width, image.height),
                    Font::Small,
                    [93, 1, x - 318, HEADER],
                    DT_LEFT,
                    t.muted,
                );
            }
            if clip.bottom > viewport.top && clip.left < viewport.right {
                self.zoom.draw(c.dc, image, viewport, style.px(20), t);
            }
            c.fill([x, 0, 1, h + 1], 0, t.line);
            c.fill([x - 86, 18, 1, 20], 0, t.line);
        }
        c.fill([0, HEADER - 1, w + 1, 1], 0, t.line);
        c.text(
            if self.view.label == "翻译结果" {
                "\u{f2b7}"
            } else {
                "\u{e8d2}"
            },
            Font::Icon,
            [x + 15, 0, 28, HEADER],
            DT_CENTER,
            t.accent,
        );
        c.text(
            self.view.label,
            Font::Title,
            [x + 48, 0, 140, HEADER],
            DT_LEFT,
            t.text,
        );
        let end = self.header_end(w);
        let (status, ink) = match self.phase.get() {
            Phase::Ready => (format!("{} 字", self.count.get()), t.muted),
            Phase::Pending => ("处理中…".into(), t.accent),
            Phase::Failed => ("未完成".into(), t.danger),
        };
        c.text(
            &status,
            Font::Small,
            [end - 164, 0, 100, HEADER],
            DT_RIGHT,
            ink,
        );
        c.fill([end - 56, 18, 1, 20], 0, t.line);
        c.fill([x + 1, h - FOOTER, w - x, 1], 0, t.line);
        unsafe {
            BitBlt(dc, 0, 0, size.right, size.bottom, Some(c.dc), 0, 0, SRCCOPY)?;
        }
        Ok(())
    }

    fn button(&self, hwnd: HWND, item: &DRAWITEMSTRUCT) {
        let style = self.style.borrow();
        let c = style.draw(item.hDC);
        let t = style.theme;
        let id = item.CtlID as usize;
        let w = (item.rcItem.right as f32 / style.scale).round() as i32;
        let h = (item.rcItem.bottom as f32 / style.scale).round() as i32;
        let down = item.itemState.0 & ODS_SELECTED.0 != 0;
        let hot = self.hover.get() == id;
        let enabled = item.itemState.0 & ODS_DISABLED.0 == 0;
        let active = id == PIN && self.pinned.get();
        let primary = id == COPY && enabled;
        let bg = if id == CLOSE && down {
            t.tone(0xfacdd2, 0x69313c)
        } else if id == CLOSE && hot {
            t.tone(0xffe9ec, 0x4e2b34)
        } else if primary {
            if self.copied.get() {
                0x148367
            } else if down {
                0x3045b9
            } else if hot {
                0x5269ec
            } else {
                0x4057df
            }
        } else if down || active {
            t.tint
        } else if hot && enabled || id == SAVE || id == COPY {
            t.hover
        } else {
            t.bg
        };
        let ink = if id == CLOSE {
            if hot || down { t.danger } else { t.muted }
        } else if primary {
            0xffffff
        } else if !enabled {
            t.tone(0x98a4b8, 0x777e8d)
        } else if active || hot || id == TRANSLATE {
            t.accent
        } else {
            t.text
        };
        c.fill([0, 0, w + 1, h + 1], 0, t.bg);
        c.fill([0, 0, w, h], 8, bg);
        let (icon, label) = match id {
            COPY if self.copied.get() => ("\u{e73e}", "已复制"),
            COPY => ("\u{e8c8}", "复制全文"),
            SAVE => ("\u{e74e}", "保存文本"),
            TRANSLATE => ("\u{e8c1}", "翻译"),
            CLOSE => ("\u{e711}", ""),
            PIN => (if active { "\u{e77a}" } else { "\u{e718}" }, ""),
            FIT => ("\u{e9a6}", "适应"),
            SMALLER => ("\u{e738}", ""),
            LARGER => ("\u{e710}", ""),
            _ => ("", ""),
        };
        if id == ACTUAL {
            if let Some(img) = &self.view.image {
                let scale = self
                    .zoom
                    .scale(img, self.layout(hwnd).viewport, style.px(20));
                c.text(
                    &format!("{:.0}%", scale * 100.),
                    Font::Body,
                    [0, 0, w, h],
                    DT_CENTER,
                    ink,
                );
            }
        } else if label.is_empty() {
            c.text(icon, Font::Icon, [0, 0, w, h], DT_CENTER, ink);
        } else {
            let width = if matches!(id, FIT | TRANSLATE) {
                30
            } else {
                58
            };
            let left = (w - width - 23) / 2;
            c.text(icon, Font::Icon, [left, 0, 18, h], DT_CENTER, ink);
            c.text(
                label,
                Font::Body,
                [left + 23, 0, width + 3, h],
                DT_LEFT,
                ink,
            );
        }
        if item.itemState.0 & ODS_FOCUS.0 != 0 && item.itemState.0 & ODS_NOFOCUSRECT.0 == 0 {
            let mut r = item.rcItem;
            unsafe {
                let _ = InflateRect(&mut r, -3, -3);
                let _ = DrawFocusRect(c.dc, &r);
            }
        }
    }

    fn zoom(&self, hwnd: HWND, id: usize, p: Option<POINT>) {
        if let Some(img) = self.view.image.as_ref() {
            let r = self.layout(hwnd).viewport;
            self.zoom.change(img, r, self.style.borrow().px(20), id, p);
            unsafe {
                let _ = InvalidateRect(Some(hwnd), Some(&r), false);
                if let Ok(button) = GetDlgItem(Some(hwnd), ACTUAL as i32) {
                    refresh(button);
                }
            }
        }
    }

    fn command(&self, hwnd: HWND, id: usize, code: u32) -> Result<()> {
        if id == EDIT && code == EN_CHANGE {
            self.sync_text(hwnd);
        }
        if code != 0 {
            return Ok(());
        }
        unsafe {
            match id {
                CLOSE => {
                    SendMessageW(hwnd, WM_CLOSE, None, None);
                }
                PIN => {
                    let pinned = !self.pinned.get();
                    SetWindowPos(
                        hwnd,
                        Some(if pinned { HWND_TOPMOST } else { HWND_NOTOPMOST }),
                        0,
                        0,
                        0,
                        0,
                        SWP_NOSIZE | SWP_NOMOVE | SWP_NOACTIVATE,
                    )?;
                    self.pinned.set(pinned);
                    let button = GetDlgItem(Some(hwnd), PIN as i32)?;
                    SetWindowTextW(
                        button,
                        if pinned {
                            w!("取消置顶")
                        } else {
                            w!("窗口置顶")
                        },
                    )?;
                    refresh(button);
                }
                SMALLER | ACTUAL | LARGER | FIT => self.zoom(hwnd, id, None),
                _ if self.phase.get() != Phase::Ready || self.count.get() == 0 => {}
                COPY => {
                    crate::clipboard::copy_text(hwnd, &result_text(hwnd)?)?;
                    self.copied.set(true);
                    refresh(GetDlgItem(Some(hwnd), COPY as i32)?);
                    SetTimer(Some(hwnd), FEEDBACK, 1500, None);
                }
                SAVE => {
                    crate::output::save_text(hwnd, &result_text(hwnd)?)?;
                }
                TRANSLATE if self.view.translate => {
                    PostMessageW(
                        Some(GetWindow(hwnd, GW_OWNER)?),
                        WM_TRANSLATE_OCR,
                        WPARAM(0),
                        LPARAM(hwnd.0 as isize),
                    )?;
                }
                _ => {}
            }
        }
        Ok(())
    }
}

fn point(lp: LPARAM) -> POINT {
    POINT {
        x: lp.0 as i16 as i32,
        y: (lp.0 >> 16) as i16 as i32,
    }
}

unsafe extern "system" fn child_proc(
    child: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    id: usize,
    _: usize,
) -> LRESULT {
    unsafe {
        if let Ok(parent) = GetParent(child) {
            match msg {
                WM_MOUSEMOVE if id != EDIT => {
                    if let Some(s) = state(parent)
                        && s.hover.replace(id) != id
                    {
                        let _ = TrackMouseEvent(&mut TRACKMOUSEEVENT {
                            cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: child,
                            ..Default::default()
                        });
                        refresh(child);
                    }
                }
                WM_MOUSELEAVE if id != EDIT => {
                    if let Some(s) = state(parent)
                        && s.hover.get() == id
                    {
                        s.hover.set(0);
                    }
                    refresh(child);
                }
                WM_SETCURSOR if id != EDIT => {
                    if let Ok(cursor) = LoadCursorW(None, IDC_HAND) {
                        SetCursor(Some(cursor));
                        return LRESULT(1);
                    }
                }
                WM_MOUSEWHEEL => {
                    let mut p = point(lp);
                    let _ = ScreenToClient(parent, &mut p);
                    if let Some(s) = state(parent)
                        && PtInRect(&s.layout(parent).viewport, p).as_bool()
                    {
                        return SendMessageW(parent, msg, Some(wp), Some(lp));
                    }
                }
                WM_KEYDOWN => {
                    let key = VIRTUAL_KEY(wp.0 as u16);
                    let ctrl = GetKeyState(VK_CONTROL.0 as i32) < 0;
                    match key {
                        VK_ESCAPE => {
                            let _ = PostMessageW(Some(parent), WM_CLOSE, WPARAM(0), LPARAM(0));
                        }
                        VK_TAB => {
                            let prev = GetKeyState(VK_SHIFT.0 as i32) < 0;
                            if let Ok(next) = GetNextDlgTabItem(parent, Some(child), prev) {
                                let _ = SetFocus(Some(next));
                            }
                        }
                        VK_A if ctrl && id == EDIT => {
                            SendMessageW(child, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
                        }
                        VK_S if ctrl => {
                            SendMessageW(parent, WM_COMMAND, Some(WPARAM(SAVE)), None);
                        }
                        VK_RETURN if id != EDIT => {
                            SendMessageW(parent, WM_COMMAND, Some(WPARAM(id)), None);
                        }
                        _ => return DefSubclassProc(child, msg, wp, lp),
                    }
                    return LRESULT(0);
                }
                WM_CHAR if matches!(wp.0, 1 | 9 | 19 | 27) || (wp.0 == 13 && id != EDIT) => {
                    return LRESULT(0);
                }
                _ => {}
            }
        }
        DefSubclassProc(child, msg, wp, lp)
    }
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        if msg == WM_NCDESTROY {
            let ptr = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) as *const State;
            if !ptr.is_null() {
                drop(Rc::from_raw(ptr));
            }
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        let Some(s) = state(hwnd) else {
            return DefWindowProcW(hwnd, msg, wp, lp);
        };
        let result = match msg {
            WM_ERASEBKGND => return LRESULT(1),
            WM_NCHITTEST if s.view.image.is_none() => {
                // Respect the native resize border and keep both buttons clickable.
                let hit = DefWindowProcW(hwnd, msg, wp, lp);
                if hit.0 == HTCLIENT as isize {
                    let mut p = point(lp);
                    let layout = s.layout(hwnd);
                    if ScreenToClient(hwnd, &mut p).as_bool()
                        && p.y < layout.viewport.top
                        && p.x < s.style.borrow().px(s.header_end(layout.width) - 56)
                    {
                        return LRESULT(HTCAPTION as isize);
                    }
                }
                return hit;
            }
            WM_GETMINMAXINFO => {
                let m = &mut *(lp.0 as *mut MINMAXINFO);
                let style = s.style.borrow();
                m.ptMinTrackSize = POINT {
                    x: style.px(if s.view.image.is_some() { 710 } else { 398 }),
                    y: style.px(314),
                };
                Ok(())
            }
            WM_SIZE if wp.0 == SIZE_MINIMIZED as usize => {
                s.buffer.take();
                Ok(())
            }
            WM_SIZE => s.position(hwnd),
            WM_DPICHANGED => {
                let rect = *(lp.0 as *const RECT);
                Style::new((wp.0 & 0xffff) as f32 / 96., s.view.light).and_then(|style| {
                    let old = s.style.replace(style);
                    let edit = GetDlgItem(Some(hwnd), EDIT as i32)?;
                    SendMessageW(
                        edit,
                        WM_SETFONT,
                        Some(WPARAM(s.style.borrow().reading_font().0 as usize)),
                        Some(LPARAM(1)),
                    );
                    drop(old);
                    SetWindowPos(
                        hwnd,
                        None,
                        rect.left,
                        rect.top,
                        rect.right - rect.left,
                        rect.bottom - rect.top,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    )?;
                    s.position(hwnd)
                })
            }
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &mut ps);
                let result = s.paint(hwnd, dc, ps.rcPaint);
                let _ = EndPaint(hwnd, &ps);
                result
            }
            WM_PRINTCLIENT => {
                let mut r = RECT::default();
                let _ = GetClientRect(hwnd, &mut r);
                s.paint(hwnd, HDC(wp.0 as _), r)
            }
            WM_CTLCOLOREDIT | WM_CTLCOLORSTATIC => {
                let dc = HDC(wp.0 as _);
                let t = s.style.borrow().theme;
                let bg = popup::color(t.bg);
                SetTextColor(
                    dc,
                    popup::color(match s.phase.get() {
                        Phase::Ready => t.text,
                        Phase::Failed => t.danger,
                        Phase::Pending => t.muted,
                    }),
                );
                SetBkColor(dc, bg);
                SetDCBrushColor(dc, bg);
                return LRESULT(GetStockObject(DC_BRUSH).0 as isize);
            }
            WM_DRAWITEM => {
                s.button(hwnd, &*(lp.0 as *const DRAWITEMSTRUCT));
                return LRESULT(1);
            }
            WM_COMMAND => s.command(hwnd, wp.0 & 0xffff, (wp.0 >> 16) as u32),
            WM_TIMER if wp.0 == FEEDBACK => {
                let _ = KillTimer(Some(hwnd), FEEDBACK);
                s.copied.set(false);
                if let Ok(btn) = GetDlgItem(Some(hwnd), COPY as i32) {
                    refresh(btn);
                }
                Ok(())
            }
            WM_MOUSEWHEEL => {
                let mut p = point(lp);
                let _ = ScreenToClient(hwnd, &mut p);
                if PtInRect(&s.layout(hwnd).viewport, p).as_bool() {
                    s.zoom(
                        hwnd,
                        if (wp.0 >> 16) as i16 > 0 {
                            LARGER
                        } else {
                            SMALLER
                        },
                        Some(p),
                    );
                }
                Ok(())
            }
            WM_SETCURSOR if wp.0 == hwnd.0 as usize && lp.0 as u32 & 0xffff == HTCLIENT => {
                let mut p = POINT::default();
                if GetCursorPos(&mut p).is_ok()
                    && ScreenToClient(hwnd, &mut p).as_bool()
                    && PtInRect(&s.layout(hwnd).viewport, p).as_bool()
                    && let Ok(cursor) = LoadCursorW(None, IDC_HAND)
                {
                    SetCursor(Some(cursor));
                    return LRESULT(1);
                }
                return DefWindowProcW(hwnd, msg, wp, lp);
            }
            WM_LBUTTONDBLCLK | WM_LBUTTONDOWN
                if PtInRect(&s.layout(hwnd).viewport, point(lp)).as_bool() =>
            {
                if msg == WM_LBUTTONDBLCLK {
                    let action = if s.zoom.fitted() { ACTUAL } else { FIT };
                    s.zoom(hwnd, action, Some(point(lp)));
                } else {
                    s.zoom.begin(point(lp));
                    SetCapture(hwnd);
                }
                Ok(())
            }
            WM_MOUSEMOVE if s.zoom.panning() => {
                if let Some(img) = &s.view.image {
                    let r = s.layout(hwnd).viewport;
                    s.zoom.pan(point(lp), img, r, s.style.borrow().px(20));
                    let _ = InvalidateRect(Some(hwnd), Some(&r), false);
                }
                Ok(())
            }
            WM_LBUTTONUP if s.zoom.panning() => {
                s.zoom.end();
                ReleaseCapture()
            }
            WM_CAPTURECHANGED => {
                s.zoom.end();
                Ok(())
            }
            WM_CLOSE if s.phase.get() == Phase::Pending => {
                s.buffer.take();
                let _ = ShowWindow(hwnd, SW_HIDE);
                Ok(())
            }
            _ => return DefWindowProcW(hwnd, msg, wp, lp),
        };
        if let Err(err) = result {
            crate::report_error(Some(hwnd), "识别结果操作失败", &err);
        }
        LRESULT(0)
    }
}

pub fn result_text(hwnd: HWND) -> Result<String> {
    unsafe {
        let edit = GetDlgItem(Some(hwnd), EDIT as i32)?;
        let length = GetWindowTextLengthW(edit).max(0) as usize;
        let mut contents = vec![0u16; length + 1];
        let len = GetWindowTextW(edit, &mut contents).max(0) as usize;
        Ok(String::from_utf16_lossy(&contents[..len]))
    }
}
