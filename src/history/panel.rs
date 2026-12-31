use super::{Action, Entry, History, file_path};
use crate::{
    HOST_EVENTS, HostEvent,
    capture::Frame,
    output,
    pin::Surface,
    popup::{Anchor, Canvas, Font, Style},
    settings::Settings,
};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    path::{Path, PathBuf},
    sync::mpsc::{Receiver, Sender, TryRecvError, channel},
};
use windows::{
    Win32::{
        Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, SIZE, WPARAM},
        Graphics::Gdi::*,
        UI::{Controls::WM_MOUSELEAVE, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
    core::{Error, PCWSTR, Result, w},
};

const CLASS: PCWSTR = w!("StCaptureHistory");
const THUMB_READY: u32 = WM_APP + 23;
const WIDTH: i32 = 444;
const HEADER: i32 = 54;
const FOOTER: i32 = 48;
const ROW: i32 = 72;
const ACTIONS: [(Action, &str); 4] = [
    (Action::Copy, "复制"),
    (Action::Pin, "贴图"),
    (Action::Save, "保存"),
    (Action::Delete, "删除"),
];
const ACTION_X: i32 = 252;
const ACTION_W: i32 = 44;

type Page = Vec<(String, PathBuf)>;
type Thumb = (String, Option<Frame>);

fn thumbnail(path: &Path) -> Option<Frame> {
    let image = output::read_image(path, Some(image::ImageFormat::Png))
        .ok()?
        .into_rgba8();
    let ratio = (168.0 / image.width() as f32)
        .min(104.0 / image.height() as f32)
        .min(1.);
    let fit = |n: u32| ((n as f32 * ratio).round() as u32).max(1);
    let small = image::imageops::thumbnail(&image, fit(image.width()), fit(image.height()));
    output::from_image(image::DynamicImage::ImageRgba8(small)).ok()
}

fn thumbnails(hwnd: HWND) -> Result<(Sender<Page>, Receiver<Thumb>)> {
    let (request, pages) = channel::<Page>();
    let (completed, results) = channel();
    let handle = hwnd.0 as usize;
    std::thread::Builder::new()
        .name("history-thumbnails".into())
        .spawn(move || {
            while let Ok(mut page) = pages.recv() {
                loop {
                    // A page change supersedes all work except the current decode.
                    match pages.try_recv() {
                        Ok(new) => {
                            page = new;
                            continue;
                        }
                        Err(TryRecvError::Disconnected) => return,
                        Err(TryRecvError::Empty) => {}
                    }
                    let Some((id, path)) = page.pop() else { break };
                    if completed.send((id, thumbnail(&path))).is_err() {
                        return;
                    }
                    unsafe {
                        let _ = PostMessageW(
                            Some(HWND(handle as _)),
                            THUMB_READY,
                            WPARAM(0),
                            LPARAM(0),
                        );
                    }
                }
            }
        })?;
    Ok((request, results))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hit {
    Row(usize, Action),
    Command(Action),
    Page(i32),
}

struct State {
    hwnd: HWND,
    host: HWND,
    style: Style,
    surface: Surface,
    directory: PathBuf,
    entries: RefCell<Vec<Entry>>,
    enabled: bool,
    rows: usize,
    page: Cell<usize>,
    wheel: Cell<i32>,
    hover: Cell<Option<Hit>>,
    pressed: Cell<Option<Hit>>,
    keyboard: Cell<Option<usize>>,
    request: Sender<Page>,
    results: Receiver<Thumb>,
    images: RefCell<HashMap<String, Option<Frame>>>,
}

pub struct Window(Box<State>);

impl Window {
    pub fn register(instance: HINSTANCE) -> Result<()> {
        unsafe {
            let class = WNDCLASSW {
                hInstance: instance,
                lpszClassName: CLASS,
                style: CS_DROPSHADOW,
                lpfnWndProc: Some(proc),
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                ..Default::default()
            };
            if RegisterClassW(&class) == 0 {
                return Err(Error::from_thread());
            }
        }
        Ok(())
    }

    pub fn show(
        instance: HINSTANCE,
        host: HWND,
        history: &History,
        options: &Settings,
    ) -> Result<Self> {
        let panel = Self::create(
            instance,
            host,
            history,
            options.history_enabled,
            Anchor::cursor()?,
            options.appearance.light(),
        )?;
        unsafe {
            let _ = ShowWindow(panel.hwnd(), SW_SHOW);
            let _ = SetForegroundWindow(panel.hwnd());
            let _ = SetFocus(Some(panel.hwnd()));
        }
        Ok(panel)
    }

    fn create(
        instance: HINSTANCE,
        host: HWND,
        history: &History,
        enabled: bool,
        anchor: Anchor,
        light: bool,
    ) -> Result<Self> {
        let w = anchor.work;
        let scale = anchor
            .scale
            .min((w.right - w.left - 16) as f32 / WIDTH as f32)
            .min((w.bottom - w.top - 16) as f32 / (HEADER + FOOTER + ROW * 2) as f32);
        let style = Style::new(scale, light)?;
        let room = ((w.bottom - w.top - 16) as f32 / scale) as i32;
        let available = ((room - HEADER - FOOTER) / ROW).clamp(2, 5) as usize;
        let rows = history.index.entries.len().clamp(2, available);
        let size = SIZE {
            cx: style.px(WIDTH),
            cy: style.px(HEADER + FOOTER + ROW * rows as i32),
        };
        let x = anchor
            .point
            .x
            .clamp(w.left + 8, (w.right - size.cx - 8).max(w.left + 8));
        let y = anchor
            .point
            .y
            .clamp(w.top + 8, (w.bottom - size.cy - 8).max(w.top + 8));
        let surface = Surface::new(size)?;
        unsafe {
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
                CLASS,
                w!("截图历史"),
                WS_POPUP,
                x,
                y,
                size.cx,
                size.cy,
                Some(host),
                None,
                Some(instance),
                None,
            )?;
            let (request, results) = thumbnails(hwnd).inspect_err(|_| {
                let _ = DestroyWindow(hwnd);
            })?;
            let panel = Self(Box::new(State {
                hwnd,
                host,
                style,
                surface,
                enabled,
                rows,
                directory: history.directory.clone(),
                entries: RefCell::default(),
                page: Cell::new(0),
                wheel: Cell::new(0),
                hover: Cell::default(),
                pressed: Cell::default(),
                keyboard: Cell::default(),
                request,
                results,
                images: RefCell::default(),
            }));
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, (&*panel.0 as *const State) as isize);
            crate::popup::round_window(hwnd);
            panel.refresh(history);
            Ok(panel)
        }
    }

    pub fn hwnd(&self) -> HWND {
        self.0.hwnd
    }

    pub fn refresh(&self, history: &History) {
        self.0.entries.replace(history.index.entries.clone());
        self.0.set_page(self.0.page.get());
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        unsafe {
            SetWindowLongPtrW(self.hwnd(), GWLP_USERDATA, 0);
            let _ = DestroyWindow(self.hwnd());
        }
    }
}

impl State {
    fn footer(&self) -> i32 {
        HEADER + ROW * self.rows as i32
    }
    fn pages(&self) -> usize {
        self.entries.borrow().len().div_ceil(self.rows).max(1)
    }
    fn start(&self) -> usize {
        self.page.get() * self.rows
    }
    fn repaint(&self) {
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }

    fn set_page(&self, page: usize) {
        self.page.set(page.min(self.pages() - 1));
        self.hover.set(None);
        self.pressed.set(None);
        self.keyboard.set(None);
        let entries = self.entries.borrow();
        let rows = &entries[self.start()..entries.len().min(self.start() + self.rows)];
        let mut images = self.images.borrow_mut();
        images.retain(|id, _| rows.iter().any(|e| e.id == *id));
        let request = rows
            .iter()
            .rev()
            .filter(|e| !images.contains_key(&e.id))
            .map(|e| (e.id.clone(), file_path(&self.directory, &e.id)))
            .collect();
        let _ = self.request.send(request);
        self.repaint();
    }

    fn receive(&self) {
        let entries = self.entries.borrow();
        for (id, frame) in self.results.try_iter() {
            if entries
                .iter()
                .skip(self.start())
                .take(self.rows)
                .any(|e| e.id == id)
            {
                self.images.borrow_mut().insert(id, frame);
            }
        }
        self.repaint();
    }

    fn hit(&self, x: i32, y: i32) -> Option<Hit> {
        if !(0..WIDTH).contains(&x) || !(0..self.footer() + FOOTER).contains(&y) {
            return None;
        }
        if y < HEADER {
            return (x >= WIDTH - 52).then_some(Hit::Command(Action::Close));
        }
        if y >= self.footer() {
            return match x {
                10..=100 if !self.entries.borrow().is_empty() => Some(Hit::Command(Action::Clear)),
                334..=434 => Some(Hit::Command(Action::Manage)),
                148..=182 if self.page.get() > 0 => Some(Hit::Page(-1)),
                262..=296 if self.page.get() + 1 < self.pages() => Some(Hit::Page(1)),
                _ => None,
            };
        }
        let index = self.start() + ((y - HEADER) / ROW) as usize;
        if index >= self.entries.borrow().len() {
            return None;
        }
        if x < ACTION_X {
            return Some(Hit::Row(index, Action::Pin));
        }
        let column = ((x - ACTION_X) / ACTION_W) as usize;
        let &(action, _) = ACTIONS.get(column)?;
        ((y - HEADER) % ROW >= 17 && (y - HEADER) % ROW < 55).then_some(Hit::Row(index, action))
    }

    fn send(&self, hit: Hit) {
        let (action, id) = match hit {
            Hit::Page(delta) => {
                let page = self
                    .page
                    .get()
                    .saturating_add_signed(delta as isize)
                    .min(self.pages() - 1);
                if page != self.page.get() {
                    self.set_page(page);
                }
                return;
            }
            Hit::Command(action) => (action, None),
            Hit::Row(index, action) => {
                let Some(entry) = self.entries.borrow().get(index).cloned() else {
                    return;
                };
                (action, Some(entry.id))
            }
        };
        HOST_EVENTS.with_borrow_mut(|q| {
            q.push_back(HostEvent::History {
                window: self.hwnd.0 as isize,
                action,
                id,
            })
        });
        unsafe {
            let _ = PostMessageW(Some(self.host), WM_NULL, WPARAM(0), LPARAM(0));
        }
    }

    fn key(&self, key: VIRTUAL_KEY) {
        let count = self.entries.borrow().len();
        let current = self.keyboard.get().unwrap_or(self.start());
        match key {
            VK_ESCAPE => self.send(Hit::Command(Action::Close)),
            VK_LEFT | VK_PRIOR => self.send(Hit::Page(-1)),
            VK_RIGHT | VK_NEXT => self.send(Hit::Page(1)),
            VK_UP | VK_DOWN | VK_HOME | VK_END if count > 0 => {
                let index = match key {
                    VK_HOME => 0,
                    VK_END => count - 1,
                    VK_UP => current.saturating_sub(1),
                    _ if self.keyboard.get().is_none() => current,
                    _ => (current + 1).min(count - 1),
                };
                if index / self.rows != self.page.get() {
                    self.set_page(index / self.rows);
                }
                self.keyboard.set(Some(index));
                self.repaint();
            }
            VK_RETURN | VK_C => self.send(Hit::Row(current, Action::Copy)),
            VK_P => self.send(Hit::Row(current, Action::Pin)),
            VK_S => self.send(Hit::Row(current, Action::Save)),
            VK_DELETE if self.keyboard.get().is_some() => {
                self.send(Hit::Row(current, Action::Delete))
            }
            _ => {}
        }
    }

    fn draw(&self) {
        let c = self.style.draw(self.surface.dc);
        let t = &self.style.theme;
        let entries = self.entries.borrow();
        let hover = self.hover.get();
        let footer = self.footer();
        c.fill([0, 0, WIDTH, footer + FOOTER], 0, t.line);
        c.fill([1, 1, WIDTH - 2, footer + FOOTER - 2], 0, t.bg);
        c.text(
            "\u{e81c}",
            Font::Icon,
            [14, 0, 26, HEADER],
            DT_CENTER,
            t.accent,
        );
        c.text(
            "截图历史",
            Font::Title,
            [47, 0, 76, HEADER],
            DT_LEFT,
            t.text,
        );
        c.fill([124, 16, 52, 22], 6, t.tint);
        c.text(
            &format!("{} 张", entries.len()),
            Font::Small,
            [124, 16, 52, 22],
            DT_CENTER,
            t.accent,
        );
        if hover == Some(Hit::Command(Action::Close)) {
            c.fill([397, 11, 34, 32], 6, t.hover);
        }
        c.text(
            "\u{e711}",
            Font::Icon,
            [397, 11, 34, 32],
            DT_CENTER,
            t.muted,
        );
        c.fill([16, HEADER - 1, WIDTH - 32, 1], 0, t.line);

        if entries.is_empty() {
            let mid = (HEADER + footer) / 2;
            c.fill([WIDTH / 2 - 24, mid - 62, 48, 48], 12, t.tint);
            c.text(
                "\u{e91b}",
                Font::Icon,
                [0, mid - 62, WIDTH, 48],
                DT_CENTER,
                t.accent,
            );
            c.text(
                if self.enabled {
                    "暂无截图记录"
                } else {
                    "截图历史已关闭"
                },
                Font::Body,
                [0, mid - 6, WIDTH, 26],
                DT_CENTER,
                t.text,
            );
            c.text(
                if self.enabled {
                    "复制、保存或贴出的截图会显示在这里"
                } else {
                    "点击下方“管理历史”可重新开启"
                },
                Font::Small,
                [0, mid + 22, WIDTH, 22],
                DT_CENTER,
                t.muted,
            );
        }
        let images = self.images.borrow();
        for (row, entry) in entries
            .iter()
            .skip(self.start())
            .take(self.rows)
            .enumerate()
        {
            let index = self.start() + row;
            let y = HEADER + row as i32 * ROW;
            let hot = matches!(hover,Some(Hit::Row(i,_)) if i==index);
            if hot || self.keyboard.get() == Some(index) {
                c.fill([7, y + 3, WIDTH - 14, ROW - 6], 8, t.hover);
                if self.keyboard.get() == Some(index) {
                    c.fill([7, y + 21, 3, 30], 1, t.accent);
                }
            }
            c.fill([16, y + 9, 86, 54], 6, t.line);
            match images.get(&entry.id) {
                Some(Some(frame)) => draw_thumb(&c, frame, y),
                thumb => c.text(
                    if thumb.is_some() {
                        "无法加载"
                    } else {
                        "…"
                    },
                    Font::Small,
                    [16, y + 9, 86, 54],
                    DT_CENTER,
                    t.muted,
                ),
            }
            let mut parts = entry.label.split("  ");
            let stamp = parts.next().unwrap_or_default();
            let date = stamp.get(5..19).unwrap_or(stamp);
            let size = parts.next().unwrap_or_default();
            let detail = match parts.next() {
                Some(source) => format!("{size} · {source}"),
                None => size.to_owned(),
            };
            c.text(date, Font::Body, [114, y + 12, 134, 24], DT_LEFT, t.text);
            c.text(
                &detail,
                Font::Small,
                [114, y + 36, 134, 22],
                DT_LEFT,
                t.muted,
            );
            for (column, &(action, label)) in ACTIONS.iter().enumerate() {
                let x = ACTION_X + column as i32 * ACTION_W;
                let active = hover == Some(Hit::Row(index, action));
                let color = if active && action == Action::Delete {
                    t.danger
                } else if active || matches!(action, Action::Copy | Action::Pin) {
                    t.accent
                } else {
                    t.muted
                };
                if active {
                    c.fill([x + 1, y + 20, ACTION_W - 2, 32], 6, t.tint);
                }
                c.text(
                    label,
                    Font::Body,
                    [x, y + 20, ACTION_W, 32],
                    DT_CENTER,
                    color,
                );
            }
        }

        c.fill([16, footer, WIDTH - 32, 1], 0, t.line);
        if !entries.is_empty() {
            c.text(
                "清空历史",
                Font::Body,
                [18, footer, 84, FOOTER],
                DT_LEFT,
                if hover == Some(Hit::Command(Action::Clear)) {
                    t.danger
                } else {
                    t.muted
                },
            );
        }
        if self.pages() > 1 {
            for (x, delta, glyph, on) in [
                (148, -1, "\u{e76b}", self.page.get() > 0),
                (262, 1, "\u{e76c}", self.page.get() + 1 < self.pages()),
            ] {
                if hover == Some(Hit::Page(delta)) {
                    c.fill([x, footer + 8, 34, 32], 6, t.hover);
                }
                c.text(
                    glyph,
                    Font::Icon,
                    [x, footer, 34, FOOTER],
                    DT_CENTER,
                    if on { t.muted } else { t.line },
                );
            }
            c.text(
                &format!("{} / {}", self.page.get() + 1, self.pages()),
                Font::Small,
                [182, footer, 80, FOOTER],
                DT_CENTER,
                t.muted,
            );
        }
        if hover == Some(Hit::Command(Action::Manage)) {
            c.fill([334, footer + 7, 100, 34], 6, t.tint);
        }
        c.text(
            "\u{e713}",
            Font::Icon,
            [340, footer, 24, FOOTER],
            DT_CENTER,
            t.accent,
        );
        c.text(
            "管理历史",
            Font::Body,
            [369, footer, 64, FOOTER],
            DT_LEFT,
            t.accent,
        );
    }
}

fn draw_thumb(c: &Canvas<'_>, frame: &Frame, y: i32) {
    let (w, h) = (frame.width as i32, frame.height as i32);
    let factor = (82. / w as f32).min(50. / h as f32);
    let (dw, dh) = (
        ((w as f32 * factor).round() as i32).max(1),
        ((h as f32 * factor).round() as i32).max(1),
    );
    let r = c.rect([59 - dw / 2, y + ROW / 2 - dh / 2, dw, dh]);
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    unsafe {
        SetStretchBltMode(c.dc, HALFTONE);
        let _ = SetBrushOrgEx(c.dc, 0, 0, None);
        StretchDIBits(
            c.dc,
            r.left,
            r.top,
            r.right - r.left,
            r.bottom - r.top,
            0,
            0,
            w,
            h,
            Some(frame.pixels.as_ptr().cast()),
            &info,
            DIB_RGB_COLORS,
            SRCCOPY,
        );
    }
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        let Some(state) = (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const State).as_ref() else {
            return DefWindowProcW(hwnd, msg, wp, lp);
        };
        match msg {
            WM_ERASEBKGND => return LRESULT(1),
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &mut ps);
                state.draw();
                let r = ps.rcPaint;
                let _ = BitBlt(
                    dc,
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    Some(state.surface.dc),
                    r.left,
                    r.top,
                    SRCCOPY,
                );
                let _ = EndPaint(hwnd, &ps);
            }
            THUMB_READY => state.receive(),
            WM_CLOSE => state.send(Hit::Command(Action::Close)),
            WM_ACTIVATE if wp.0 & 0xffff == WA_INACTIVE as usize => {
                state.send(Hit::Command(Action::Close))
            }
            WM_KEYDOWN => state.key(VIRTUAL_KEY(wp.0 as u16)),
            WM_MOUSEWHEEL => {
                let delta = state.wheel.get() + (wp.0 >> 16) as i16 as i32;
                state.wheel.set(delta % WHEEL_DELTA as i32);
                state.send(Hit::Page(-delta / WHEEL_DELTA as i32));
            }
            WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP => {
                let coord = |v: i16| (v as f32 / state.style.scale).floor() as i32;
                let hit = state.hit(coord(lp.0 as i16), coord((lp.0 >> 16) as i16));
                if msg == WM_MOUSEMOVE {
                    if hit != state.hover.replace(hit) {
                        let _ = TrackMouseEvent(&mut TRACKMOUSEEVENT {
                            cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: hwnd,
                            ..Default::default()
                        });
                        state.repaint();
                    }
                } else if msg == WM_LBUTTONDOWN {
                    state.pressed.set(hit);
                } else if state.pressed.take() == hit
                    && let Some(hit) = hit
                {
                    state.send(hit);
                }
            }
            WM_MOUSELEAVE => {
                state.hover.set(None);
                state.pressed.set(None);
                state.repaint();
            }
            WM_SETCURSOR if lp.0 as u32 & 0xffff == HTCLIENT && state.hover.get().is_some() => {
                let _ = SetCursor(LoadCursorW(None, IDC_HAND).ok());
                return LRESULT(1);
            }
            _ => return DefWindowProcW(hwnd, msg, wp, lp),
        }
        LRESULT(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Settings;
    use windows::Win32::{
        Foundation::{POINT, RECT},
        System::LibraryLoader::GetModuleHandleW,
    };

    fn instance() -> Result<HINSTANCE> {
        let instance = unsafe { HINSTANCE(GetModuleHandleW(None)?.0) };
        static REGISTER: std::sync::OnceLock<Result<()>> = std::sync::OnceLock::new();
        REGISTER
            .get_or_init(|| Window::register(instance))
            .clone()?;
        Ok(instance)
    }

    #[test]
    fn history_button_hover_preserves_the_footer_corners() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let history = History::at(temp.path().to_owned())?;
        for light in [true, false] {
            let anchor = Anchor {
                point: POINT::default(),
                work: RECT {
                    right: 1280,
                    bottom: 720,
                    ..Default::default()
                },
                scale: 1.25,
            };
            let panel =
                Window::create(instance()?, HWND::default(), &history, true, anchor, light)?;
            let s = &panel.0;
            s.hover.set(Some(Hit::Command(Action::Manage)));
            s.draw();
            let r = s
                .style
                .draw(s.surface.dc)
                .rect([334, s.footer() + 7, 100, 34]);
            let pixel = |x| unsafe { GetPixel(s.surface.dc, x, r.top) };
            assert_eq!(pixel(r.left), crate::popup::color(s.style.theme.bg));
            assert_eq!(
                pixel((r.left + r.right) / 2),
                crate::popup::color(s.style.theme.tint)
            );
            assert_eq!(pixel(r.right - 1), pixel(r.left));
            crate::popup::preview(
                &s.surface,
                if light {
                    "history-light.png"
                } else {
                    "history-dark.png"
                },
            );
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires a Windows desktop"]
    fn history_panel_loads_visible_rows_and_dispatches_by_id() -> Result<()> {
        let instance = instance()?;
        let path = std::env::temp_dir().join(format!(
            "st-panel-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mut history = History::at(path.clone())?;
        let anchor = |scale| Anchor {
            point: POINT { x: 1810, y: 990 },
            work: RECT {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1040,
            },
            scale,
        };
        let preview = |panel: &Window, name: &str| {
            panel.0.draw();
            if let Some(dir) = std::env::var_os("ST_TRAY_PREVIEW") {
                crate::pin::export_preview(
                    &panel.0.surface,
                    std::path::PathBuf::from(dir)
                        .join(format!("{name}.png"))
                        .into_os_string(),
                );
            }
        };
        let panel = Window::create(instance, HWND::default(), &history, true, anchor(1.), true)?;
        preview(&panel, "empty");
        assert_eq!(panel.0.hit(20, HEADER + 20), None);
        drop(panel);
        for (i, name) in [
            "settings",
            "annotation-edit",
            "text-input",
            "settings",
            "mosaic",
            "eyedropper-cursor",
            "annotation-edit",
        ]
        .iter()
        .enumerate()
        {
            let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("preview")
                .join(format!("{name}.png"));
            let frame = output::decode_image(&std::fs::read(path)?, image::ImageFormat::Png)?;
            let (width, height) = (frame.width, frame.height);
            history = super::super::Write::Record(super::super::Record::capture(
                std::sync::Arc::new(frame),
                "复制",
                &Settings::default(),
            ))
            .apply(history)?;
            history.index.entries[0].label = format!(
                "2026-12-15 14:{:02}:00  {} × {}  复制",
                i * 8,
                width,
                height
            );
        }
        let wait = |p: &Window| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
            while p.0.images.borrow().len() < 5 && std::time::Instant::now() < deadline {
                std::thread::sleep(std::time::Duration::from_millis(10));
                p.0.receive();
            }
            assert_eq!(p.0.images.borrow().len(), 5);
            assert!(p.0.images.borrow().values().all(|v| {
                v.as_ref()
                    .is_some_and(|f| f.width <= 168 && f.height <= 104)
            }));
        };
        let panel = Window::create(instance, HWND::default(), &history, true, anchor(1.), true)?;
        wait(&panel);
        let s = &panel.0;
        s.hover.set(s.hit(266, HEADER + 36));
        preview(&panel, "history");
        // Send the registered hotkey message to the test host with a real
        // panel visible. No keyboard input or user history is needed.
        unsafe {
            let _ = ShowWindow(panel.hwnd(), SW_SHOWNOACTIVATE);
            let _ = UpdateWindow(panel.hwnd());
            let _ = windows::Win32::Graphics::Dwm::DwmFlush();
            crate::host_proc(
                HWND::default(),
                WM_HOTKEY,
                WPARAM(crate::HOTKEY_SNIP as usize),
                LPARAM((VK_F1.0 as isize) << 16),
            );
            assert!(matches!(
                HOST_EVENTS.with_borrow_mut(|q| q.pop_front()),
                Some(HostEvent::StartCapture)
            ));
            let scene = crate::capture_scene(None, false, None)?;
            let mut rect = RECT::default();
            GetWindowRect(panel.hwnd(), &mut rect)?;
            let point = POINT {
                x: rect.left + 32 - scene.frame.bounds.left,
                y: rect.top + 30 - scene.frame.bounds.top,
            };
            assert!(
                scene
                    .regions
                    .layers_at(point)
                    .iter()
                    .any(|r| r.kind == crate::regions::RegionKind::Window
                        && (r.bounds.left + 32 - point.x).abs() < 8
                        && (r.bounds.top + 30 - point.y).abs() < 8)
            );
            let _ = ShowWindow(panel.hwnd(), SW_HIDE);
        }
        for (col, (action, _)) in ACTIONS.iter().enumerate() {
            let hit = s
                .hit(ACTION_X + col as i32 * ACTION_W + 20, HEADER + 36)
                .unwrap();
            assert_eq!(hit, Hit::Row(0, *action));
            s.send(hit);
            let Some(HostEvent::History {
                action: actual, id, ..
            }) = HOST_EVENTS.with_borrow_mut(|q| q.pop_front())
            else {
                panic!("missing row action")
            };
            assert_eq!(*action, actual);
            assert_eq!(id.as_deref(), Some(history.index.entries[0].id.as_str()));
        }
        s.key(VK_NEXT);
        assert_eq!(s.page.get(), 1);
        assert_eq!(s.hit(25, HEADER + 20), Some(Hit::Row(5, Action::Pin)));
        assert_eq!(s.hit(25, HEADER + ROW * 2 + 20), None);
        s.key(VK_END);
        assert_eq!(s.keyboard.get(), Some(6));
        history.delete(Some(6))?;
        history.delete(Some(5))?;
        panel.refresh(&history);
        assert_eq!(s.page.get(), 0);
        wait(&panel);
        drop(panel);
        let dark = Window::create(
            instance,
            HWND::default(),
            &history,
            true,
            anchor(1.5),
            false,
        )?;
        wait(&dark);
        preview(&dark, "history-dark");
        assert_eq!(
            dark.0.hit(390, dark.0.footer() + 16),
            Some(Hit::Command(Action::Manage))
        );
        drop(dark);
        history.delete(None)?;
        std::fs::remove_file(path.join("index.toml"))?;
        std::fs::remove_dir(path)?;
        Ok(())
    }
}
