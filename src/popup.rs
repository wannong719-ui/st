pub(crate) mod controls;
pub(crate) mod dialog;
pub(crate) mod hint;
#[cfg(feature = "legacy-tools")]
pub(crate) mod legacy;
pub(crate) mod menu;
pub(crate) mod rounded;

use windows::{
    Win32::{
        Foundation::{COLORREF, HWND, POINT, RECT},
        Graphics::Gdi::*,
        UI::{
            HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
            WindowsAndMessaging::{GetCursorPos, GetWindowTextLengthW, GetWindowTextW},
        },
    },
    core::{Error, Result, w},
};

pub fn control_text(hwnd: HWND) -> String {
    String::from_utf16_lossy(&read_edit(hwnd))
}

pub fn read_edit(edit: HWND) -> Vec<u16> {
    unsafe {
        let length = GetWindowTextLengthW(edit).max(0) as usize;
        let mut contents = vec![0u16; length + 1];
        let len = GetWindowTextW(edit, &mut contents).max(0) as usize;
        contents.truncate(len);
        contents
    }
}

pub fn round_window(hwnd: HWND) {
    use windows::Win32::Graphics::Dwm::*;
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&DWMWCP_ROUND as *const DWM_WINDOW_CORNER_PREFERENCE).cast(),
            size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
        );
    }
}

pub struct Anchor {
    pub point: POINT,
    pub work: RECT,
    pub scale: f32,
}

impl Anchor {
    pub fn cursor() -> Result<Self> {
        unsafe {
            let mut point = POINT::default();
            GetCursorPos(&mut point)?;
            Self::at(point)
        }
    }

    pub fn at(point: POINT) -> Result<Self> {
        unsafe {
            let monitor = MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST);
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            GetMonitorInfoW(monitor, &mut info).ok()?;
            let (mut x, mut y) = (96, 96);
            GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y)?;
            Ok(Self {
                point,
                work: info.rcWork,
                scale: x as f32 / 96.,
            })
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Theme {
    pub light: bool,
    pub bg: u32,
    pub text: u32,
    pub muted: u32,
    pub line: u32,
    pub hover: u32,
    pub accent: u32,
    pub tint: u32,
    pub danger: u32,
}

impl Theme {
    pub fn tone(self, light: u32, dark: u32) -> u32 {
        if self.light { light } else { dark }
    }

    pub fn new(light: bool) -> Self {
        if light {
            Self {
                light,
                bg: 0xffffff,
                text: 0x192338,
                muted: 0x5c6880,
                line: 0xe2e7ef,
                hover: 0xf1f4fa,
                accent: 0x4157db,
                tint: 0xe9edff,
                danger: 0xc03347,
            }
        } else {
            Self {
                light,
                bg: 0x22242a,
                text: 0xf4f5fa,
                muted: 0xb3bbca,
                line: 0x3c404a,
                hover: 0x333740,
                accent: 0xa3b3ff,
                tint: 0x343e64,
                danger: 0xff92a0,
            }
        }
    }
}

pub fn color(rgb: u32) -> COLORREF {
    COLORREF(rgb.swap_bytes() >> 8)
}

#[derive(Clone, Copy)]
pub enum Font {
    Body,
    Small,
    Title,
    Icon,
    Chevron,
    Reading,
}

pub struct Style {
    pub scale: f32,
    pub theme: Theme,
    fonts: [HFONT; 6],
}

impl Style {
    pub fn new(scale: f32, light: bool) -> Result<Self> {
        let text = w!("Microsoft YaHei UI");
        let icons = w!("Segoe MDL2 Assets");
        let fonts = [
            (14, 400, text),
            (12, 400, text),
            (16, 700, text),
            (16, 400, icons),
            (11, 400, icons),
            (16, 400, text),
        ]
        .map(|(size, weight, face)| unsafe {
            CreateFontW(
                -(size as f32 * scale).round() as i32,
                0,
                0,
                0,
                weight,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                CLEARTYPE_QUALITY,
                0,
                face,
            )
        });
        let style = Self {
            scale,
            theme: Theme::new(light),
            fonts,
        };
        if fonts.iter().any(|f| f.is_invalid()) {
            return Err(Error::from_thread());
        }
        Ok(style)
    }

    pub fn body_font(&self) -> HFONT {
        self.fonts[Font::Body as usize]
    }

    pub fn reading_font(&self) -> HFONT {
        self.fonts[Font::Reading as usize]
    }

    pub fn px(&self, dip: i32) -> i32 {
        (dip as f32 * self.scale).round() as i32
    }

    pub fn draw(&self, dc: HDC) -> Canvas<'_> {
        unsafe {
            let saved = SaveDC(dc);
            SetBkMode(dc, TRANSPARENT);
            SelectObject(dc, GetStockObject(NULL_PEN));
            SelectObject(dc, GetStockObject(DC_BRUSH));
            Canvas {
                style: self,
                dc,
                saved,
            }
        }
    }
}

impl Drop for Style {
    fn drop(&mut self) {
        for font in self.fonts {
            unsafe {
                let _ = DeleteObject(font.into());
            }
        }
    }
}

pub struct Canvas<'a> {
    style: &'a Style,
    pub dc: HDC,
    saved: i32,
}

impl Canvas<'_> {
    pub fn rect(&self, [x, y, w, h]: [i32; 4]) -> RECT {
        let px = |v| self.style.px(v);
        RECT {
            left: px(x),
            top: px(y),
            right: px(x + w),
            bottom: px(y + h),
        }
    }

    pub fn fill(&self, area: [i32; 4], radius: i32, rgb: u32) {
        self.fill_pixels(self.rect(area), self.style.px(radius), rgb);
    }

    fn fill_pixels(&self, r: RECT, radius: i32, rgb: u32) {
        if radius > 0 && rounded::paint(self.dc, r, radius, rgb, 0).is_ok() {
            return;
        }
        unsafe {
            SetDCBrushColor(self.dc, color(rgb));
            if radius == 0 {
                FillRect(self.dc, &r, HBRUSH(GetStockObject(DC_BRUSH).0));
            } else {
                let _ = RoundRect(
                    self.dc,
                    r.left,
                    r.top,
                    r.right,
                    r.bottom,
                    radius * 2,
                    radius * 2,
                );
            }
        }
    }

    pub(crate) fn button_face(&self, bounds: RECT, bg: u32, focus: bool, border: bool) {
        let theme = self.style.theme;
        self.fill_pixels(bounds, 0, theme.bg);
        if bg == theme.bg && !focus && !border {
            return;
        }
        // Use the physical control bounds for every layer so fractional scaling
        // doesn't leave one corner clipped or shift the keyboard focus ring.
        let layer = |inset, color| {
            let pad = self.style.px(inset);
            self.fill_pixels(
                RECT {
                    left: bounds.left + pad,
                    top: bounds.top + pad,
                    right: bounds.right - pad,
                    bottom: bounds.bottom - pad,
                },
                self.style.px(8) - pad,
                color,
            );
        };
        if focus {
            layer(0, theme.accent);
            layer(2, theme.bg);
            layer(3, bg);
        } else if border {
            layer(0, theme.line);
            layer(1, bg);
        } else {
            layer(0, bg);
        }
    }

    pub fn text(&self, value: &str, font: Font, area: [i32; 4], align: DRAW_TEXT_FORMAT, rgb: u32) {
        if value.is_empty() {
            return;
        }
        let mut buffer: Vec<_> = value.encode_utf16().collect();
        let mut rect = self.rect(area);
        unsafe {
            SelectObject(self.dc, self.style.fonts[font as usize].into());
            SetTextColor(self.dc, color(rgb));
            DrawTextW(
                self.dc,
                &mut buffer,
                &mut rect,
                align | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS,
            );
        }
    }
}

impl Drop for Canvas<'_> {
    fn drop(&mut self) {
        unsafe {
            let _ = RestoreDC(self.dc, self.saved);
        }
    }
}

// The UI thread owns all application windows. Resolve System on each open.
thread_local! {
    static APPEARANCE:std::cell::Cell<crate::settings::Appearance>=const{std::cell::Cell::new(crate::settings::Appearance::System)};
}

pub(crate) fn set_appearance(appearance: crate::settings::Appearance) {
    APPEARANCE.set(appearance);
}
pub(crate) fn light() -> bool {
    APPEARANCE.get().light()
}

pub(crate) fn frame(hwnd: HWND, theme: Theme) {
    use windows::Win32::Graphics::Dwm::*;
    round_window(hwnd);
    for (attr, value) in [
        (DWMWA_USE_IMMERSIVE_DARK_MODE, u32::from(!theme.light)),
        (DWMWA_CAPTION_COLOR, color(theme.bg).0),
        (DWMWA_TEXT_COLOR, color(theme.text).0),
        (DWMWA_BORDER_COLOR, color(theme.line).0),
    ] {
        unsafe {
            let _ = DwmSetWindowAttribute(
                hwnd,
                attr,
                (&raw const value).cast(),
                size_of_val(&value) as u32,
            );
        }
    }
}

pub(crate) fn control_theme(hwnd: HWND, light: bool) {
    controls::scrollbar(hwnd, light);
    let name = if light {
        w!("Explorer")
    } else {
        w!("DarkMode_Explorer")
    };
    unsafe {
        let _ =
            windows::Win32::UI::Controls::SetWindowTheme(hwnd, name, windows::core::PCWSTR::null());
    }
}

// EDIT wraps long file paths differently from DrawText. Check the actual
// line count after applying the font and sizing the control.
pub(crate) fn sync_scrollbar(edit: HWND, font: HFONT) {
    use windows::Win32::{
        Foundation::LPARAM,
        UI::{
            Controls::{EM_GETLINECOUNT, EM_GETRECT, ShowScrollBar},
            WindowsAndMessaging::*,
        },
    };
    unsafe {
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
        let prev = SelectObject(dc, font.into());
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

pub(crate) fn control_color(dc: HDC, fg: u32, bg: u32) -> isize {
    unsafe {
        SetTextColor(dc, color(fg));
        SetBkColor(dc, color(bg));
        SetDCBrushColor(dc, color(bg));
        GetStockObject(DC_BRUSH).0 as isize
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Button {
    Normal,
    Primary,
    Danger,
    Delete,
    Close,
}

pub(crate) fn track_button(hwnd: HWND) {
    use windows::Win32::{
        Foundation::{LPARAM, LRESULT, WPARAM},
        UI::{
            Controls::WM_MOUSELEAVE,
            Input::KeyboardAndMouse::*,
            Shell::{DefSubclassProc, SetWindowSubclass},
            WindowsAndMessaging::*,
        },
    };
    unsafe extern "system" fn track(
        hwnd: HWND,
        msg: u32,
        wp: WPARAM,
        lp: LPARAM,
        _: usize,
        _: usize,
    ) -> LRESULT {
        unsafe {
            if msg == WM_MOUSEMOVE {
                let mut event = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    hwndTrack: hwnd,
                    dwFlags: TME_QUERY,
                    ..Default::default()
                };
                let _ = TrackMouseEvent(&mut event);
                if event.hwndTrack != hwnd || !event.dwFlags.contains(TME_LEAVE) {
                    event.hwndTrack = hwnd;
                    event.dwFlags = TME_LEAVE;
                    let _ = TrackMouseEvent(&mut event);
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            } else if msg == WM_MOUSELEAVE {
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            DefSubclassProc(hwnd, msg, wp, lp)
        }
    }
    unsafe {
        let _ = SetWindowSubclass(hwnd, Some(track), 1, 0);
    }
}

impl Style {
    pub(crate) fn button(&self, item: &windows::Win32::UI::Controls::DRAWITEMSTRUCT, kind: Button) {
        use windows::Win32::UI::{Controls::*, WindowsAndMessaging::*};
        let t = self.theme;
        let mut cursor = POINT::default();
        let mut label = [0u16; 128];
        let (len, hot) = unsafe {
            (
                GetWindowTextW(item.hwndItem, &mut label) as usize,
                GetCursorPos(&mut cursor).is_ok() && WindowFromPoint(cursor) == item.hwndItem,
            )
        };
        let disabled = item.itemState.0 & ODS_DISABLED.0 != 0;
        let active = hot || item.itemState.0 & ODS_SELECTED.0 != 0;
        let r = item.rcItem;
        let width = ((r.right - r.left) as f32 / self.scale).round() as i32;
        let height = ((r.bottom - r.top) as f32 / self.scale).round() as i32;
        let c = self.draw(item.hDC);
        let (bg, fg) = if disabled {
            (t.hover, t.tone(0x929aaa, 0x818693))
        } else {
            match kind {
                Button::Primary => (if active { 0x3246c9 } else { 0x4157e5 }, 0xffffff),
                Button::Danger => (if active { 0xa5263a } else { 0xc03347 }, 0xffffff),
                Button::Delete => (
                    if active {
                        t.tone(0xffebee, 0x512f39)
                    } else {
                        t.bg
                    },
                    t.danger,
                ),
                _ => (if active { t.hover } else { t.bg }, t.text),
            }
        };
        let focus =
            item.itemState.0 & ODS_FOCUS.0 != 0 && item.itemState.0 & ODS_NOFOCUSRECT.0 == 0;
        c.button_face(
            r,
            bg,
            focus,
            matches!(kind, Button::Normal | Button::Delete),
        );
        let title = String::from_utf16_lossy(&label[..len]);
        let (text, font) = if matches!(kind, Button::Close) {
            ("\u{e711}", Font::Icon)
        } else {
            (title.as_str(), Font::Body)
        };
        c.text(text, font, [0, 0, width, height], DT_CENTER, fg);
    }

    pub(crate) fn paragraph(
        &self,
        dc: HDC,
        text: &str,
        area: [i32; 4],
        ink: u32,
        measure: bool,
    ) -> i32 {
        if text.is_empty() {
            return 0;
        }
        let c = self.draw(dc);
        let mut rect = c.rect(area);
        let mut text: Vec<_> = text.encode_utf16().collect();
        let mut flags = DT_WORDBREAK | DT_NOPREFIX | DT_EDITCONTROL;
        if measure {
            flags |= DT_CALCRECT;
        }
        unsafe {
            SelectObject(dc, self.fonts[Font::Body as usize].into());
            SetTextColor(dc, color(ink));
            DrawTextW(dc, &mut text, &mut rect, flags);
        }
        ((rect.bottom - rect.top) as f32 / self.scale).ceil() as i32
    }
}

#[cfg(test)]
pub(crate) fn client_preview(hwnd: HWND) -> Result<crate::pin::Surface> {
    use windows::Win32::{
        Foundation::{LPARAM, SIZE, WPARAM},
        UI::WindowsAndMessaging::*,
    };
    unsafe {
        let mut r = RECT::default();
        GetClientRect(hwnd, &mut r)?;
        let mut outer = RECT::default();
        GetWindowRect(hwnd, &mut outer)?;
        let mut origin = POINT::default();
        ClientToScreen(hwnd, &mut origin).ok()?;
        let surface = crate::pin::Surface::new(SIZE {
            cx: outer.right - outer.left,
            cy: outer.bottom - outer.top,
        })?;
        SendMessageW(
            hwnd,
            WM_PRINT,
            Some(WPARAM(surface.dc.0 as usize)),
            Some(LPARAM((PRF_CLIENT | PRF_CHILDREN | PRF_NONCLIENT) as isize)),
        );
        let client = crate::pin::Surface::new(SIZE {
            cx: r.right,
            cy: r.bottom,
        })?;
        BitBlt(
            client.dc,
            0,
            0,
            r.right,
            r.bottom,
            Some(surface.dc),
            origin.x - outer.left,
            origin.y - outer.top,
            SRCCOPY,
        )?;
        Ok(client)
    }
}

#[cfg(test)]
pub(crate) fn preview(surface: &crate::pin::Surface, name: &str) {
    if let Some(dir) = std::env::var_os("ST_SETTINGS_PREVIEW") {
        crate::pin::export_preview(
            surface,
            std::path::PathBuf::from(dir).join(name).into_os_string(),
        );
    }
}
