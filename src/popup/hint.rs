//! Non-activating ST hints, rendered once per message.
use super::{Anchor, Font, Style};
use crate::pin::Surface;
use windows::{
    Win32::{
        Foundation::*, Graphics::Gdi::*, System::LibraryLoader::GetModuleHandleW,
        UI::WindowsAndMessaging::*,
    },
    core::{Error, PCWSTR, Result, w},
};

const CLASS: PCWSTR = w!("StTransientHint");
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Hover,
    Progress,
    Notice,
}

pub(crate) struct Bubble {
    hwnd: HWND,
    _image: Box<Surface>,
}

fn render(anchor: &Anchor, text: &str, kind: Kind, light: bool) -> Result<(Surface, RECT)> {
    let style = Style::new(anchor.scale, light)?;
    let t = style.theme;
    let work = anchor.work;
    let px = |v| style.px(v);
    let scratch = Surface::new(SIZE { cx: 1, cy: 1 })?;
    let mut size = SIZE::default();
    let units: Vec<_> = text.encode_utf16().collect();
    unsafe {
        let _canvas = style.draw(scratch.dc);
        SelectObject(scratch.dc, style.body_font().into());
        let _ = GetTextExtentPoint32W(scratch.dc, &units, &mut size);
    }
    let indent = if kind == Kind::Hover { 14 } else { 44 };
    let max_width = 420
        .min(((work.right - work.left) as f32 / style.scale) as i32 - 20)
        .max(100);
    let width = ((size.cx as f32 / style.scale).ceil() as i32 + indent + 16).clamp(60, max_width);
    let content = width - indent - 14;
    let lines = style.paragraph(scratch.dc, text, [0, 0, content, 2000], 0, true);
    let height = lines.clamp(
        20,
        ((work.bottom - work.top) as f32 / style.scale) as i32 / 2 + 20,
    ) + 22;
    let (w, h) = (px(width), px(height));
    let point = anchor.point;
    let (x, y) = if kind == Kind::Notice {
        (work.right - w - px(18), work.bottom - h - px(18))
    } else {
        let below = point.y + px(20);
        (
            point.x,
            if below + h > work.bottom {
                point.y - h - px(10)
            } else {
                below
            },
        )
    };
    let left = x.clamp(work.left, (work.right - w).max(work.left));
    let top = y.clamp(work.top, (work.bottom - h).max(work.top));
    let image = Surface::new(SIZE { cx: w, cy: h })?;
    let c = style.draw(image.dc);
    c.fill([0, 0, width, height], 0, t.line);
    c.fill([1, 1, width - 2, height - 2], 9, t.bg);
    if kind != Kind::Hover {
        c.fill([11, 10, 24, 24], 8, t.tint);
        c.text(
            if kind == Kind::Progress {
                "\u{e8c1}"
            } else {
                "\u{e946}"
            },
            Font::Icon,
            [11, 10, 24, 24],
            DT_CENTER,
            t.accent,
        );
    }
    style.paragraph(
        image.dc,
        text,
        [indent, 11, content, height - 20],
        t.text,
        false,
    );
    drop(c);
    Ok((
        image,
        RECT {
            left,
            top,
            right: left + w,
            bottom: top + h,
        },
    ))
}

impl Bubble {
    pub(crate) fn progress(point: POINT) -> Result<Self> {
        Self::show(
            Anchor::at(point)?,
            "正在翻译…",
            Kind::Progress,
            super::light(),
        )
    }
    pub(crate) fn notice(text: &str) -> Result<Self> {
        Self::show(Anchor::cursor()?, text, Kind::Notice, super::light())
    }
    pub(crate) fn hover(point: POINT, text: &str, light: bool) -> Result<Self> {
        Self::show(Anchor::at(point)?, text, Kind::Hover, light)
    }

    fn show(anchor: Anchor, text: &str, kind: Kind, light: bool) -> Result<Self> {
        let (image, r) = render(&anchor, text, kind, light)?;
        let image = Box::new(image);
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        unsafe {
            let instance = HINSTANCE(GetModuleHandleW(None)?.0);
            let class = WNDCLASSW {
                hInstance: instance,
                lpfnWndProc: Some(proc),
                lpszClassName: CLASS,
                ..Default::default()
            };
            if RegisterClassW(&class) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
                return Err(Error::from_thread());
            }
            let title: Vec<_> = text.encode_utf16().chain(Some(0)).collect();
            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST
                    | WS_EX_NOACTIVATE
                    | WS_EX_TOOLWINDOW
                    | WS_EX_TRANSPARENT
                    | WS_EX_LAYERED,
                CLASS,
                PCWSTR(title.as_ptr()),
                WS_POPUP,
                r.left,
                r.top,
                w,
                h,
                None,
                None,
                Some(instance),
                None,
            )?;
            let bubble = Self {
                hwnd,
                _image: image,
            };
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, bubble._image.dc.0 as isize);
            // Layered + transparent lets pointer input pass through to other processes.
            SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA)?;
            let d = (20. * anchor.scale).round() as i32;
            let region = CreateRoundRectRgn(0, 0, w + 1, h + 1, d, d);
            if SetWindowRgn(hwnd, Some(region), false) == 0 {
                let _ = DeleteObject(region.into());
            }
            if kind == Kind::Notice && SetTimer(Some(hwnd), 1, 4000, None) == 0 {
                return Err(Error::from_thread());
            }
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            Ok(bubble)
        }
    }
}

impl Drop for Bubble {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_NCHITTEST => return LRESULT(HTTRANSPARENT as isize),
            WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
            WM_TIMER => {
                let _ = KillTimer(Some(hwnd), 1);
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
            WM_CLOSE => {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &mut ps);
                let image = HDC(GetWindowLongPtrW(hwnd, GWLP_USERDATA) as _);
                if !image.is_invalid() {
                    let r = ps.rcPaint;
                    let _ = BitBlt(
                        dc,
                        r.left,
                        r.top,
                        r.right - r.left,
                        r.bottom - r.top,
                        Some(image),
                        r.left,
                        r.top,
                        SRCCOPY,
                    );
                }
                let _ = EndPaint(hwnd, &ps);
            }
            _ => return DefWindowProcW(hwnd, msg, wp, lp),
        }
        LRESULT(0)
    }
}

#[test]
fn hints_fit_monitor_edges() -> Result<()> {
    let anchor = Anchor {
        point: POINT { x: -5, y: 892 },
        work: RECT {
            left: -1600,
            top: 0,
            right: 0,
            bottom: 900,
        },
        scale: 1.5,
    };
    for (kind, text, light, file) in [
        (Kind::Progress, "正在翻译…", false, "progress.png"),
        (Kind::Hover, "下载并安装", true, "tooltip.png"),
        (
            Kind::Notice,
            "请先结束截图、画布、插件或识别任务，再重新启动 ST",
            false,
            "notice.png",
        ),
    ] {
        let (image, r) = render(&anchor, text, kind, light)?;
        assert!(r.left >= anchor.work.left && r.right <= anchor.work.right);
        assert!(r.top >= anchor.work.top && r.bottom <= anchor.work.bottom);
        super::preview(&image, file);
    }
    Ok(())
}

#[test]
#[ignore = "requires a Windows desktop"]
fn nonactivating_bubbles() -> Result<()> {
    // Use an offscreen work area and message the test window directly.
    let anchor = || Anchor {
        point: POINT {
            x: -31900,
            y: -31900,
        },
        work: RECT {
            left: -32000,
            top: -32000,
            right: -30000,
            bottom: -30000,
        },
        scale: 1.,
    };
    unsafe {
        for kind in [Kind::Notice, Kind::Hover, Kind::Progress] {
            let focus = windows::Win32::UI::Input::KeyboardAndMouse::GetFocus();
            let bubble = Bubble::show(anchor(), "提示", kind, false)?;
            let hwnd = bubble.hwnd;
            assert_eq!(
                windows::Win32::UI::Input::KeyboardAndMouse::GetFocus(),
                focus
            );
            assert_ne!(
                GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_NOACTIVATE.0,
                0
            );
            assert_eq!(
                SendMessageW(hwnd, WM_MOUSEACTIVATE, None, None).0,
                MA_NOACTIVATE as isize
            );
            assert_eq!(
                SendMessageW(hwnd, WM_NCHITTEST, None, None).0,
                HTTRANSPARENT as isize
            );
            assert!(IsWindowVisible(hwnd).as_bool());
            if kind == Kind::Notice {
                SendMessageW(hwnd, WM_TIMER, Some(WPARAM(1)), None);
                assert!(!IsWindowVisible(hwnd).as_bool());
            }
            drop(bubble);
            assert!(!IsWindow(Some(hwnd)).as_bool());
        }
    }
    Ok(())
}
