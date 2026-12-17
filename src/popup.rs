use windows::{
    Win32::{
        Foundation::{COLORREF, HWND, POINT, RECT},
        Graphics::Gdi::*,
        UI::{
            HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
            WindowsAndMessaging::GetCursorPos,
        },
    },
    core::{Error, Result, w},
};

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
        let r = self.rect(area);
        unsafe {
            SetDCBrushColor(self.dc, color(rgb));
            if radius == 0 {
                FillRect(self.dc, &r, HBRUSH(GetStockObject(DC_BRUSH).0));
            } else {
                let d = self.style.px(2 * radius);
                let _ = RoundRect(self.dc, r.left, r.top, r.right, r.bottom, d, d);
            }
        }
    }

    pub fn text(&self, value: &str, font: Font, area: [i32; 4], align: DRAW_TEXT_FORMAT, rgb: u32) {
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
