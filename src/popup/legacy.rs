//! Compatibility windows use fixed pixel coordinates. Keep their control
//! metrics at 1x, but share the application's fonts, colours and buttons.
use super::{Button, Style};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        UI::{
            Controls::{DRAWITEMSTRUCT, ODT_BUTTON},
            Shell::{DefSubclassProc, SetWindowSubclass},
            WindowsAndMessaging::*,
        },
    },
    core::Result,
};

struct Panel {
    style: Style,
    primary: usize,
}

pub(crate) fn attach(hwnd: HWND, primary: usize) -> Result<HFONT> {
    let style = Style::new(1., super::light())?;
    let font = style.body_font();
    super::frame(hwnd, style.theme);
    let panel = Box::new(Panel { style, primary });
    unsafe {
        SetWindowSubclass(hwnd, Some(proc), 1, (&*panel as *const Panel) as usize).ok()?;
    }
    // The subclass owns the fonts until every child has been destroyed.
    let _ = Box::into_raw(panel);
    Ok(font)
}

pub(crate) fn control(child: HWND, font: HFONT, button: bool) {
    if button {
        super::track_button(child)
    } else {
        super::control_theme(child, super::light())
    }
    unsafe {
        SendMessageW(
            child,
            WM_SETFONT,
            Some(WPARAM(font.0 as usize)),
            Some(LPARAM(1)),
        );
    }
}

unsafe extern "system" fn proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    _: usize,
    data: usize,
) -> LRESULT {
    unsafe {
        let panel = &*(data as *const Panel);
        let t = panel.style.theme;
        match msg {
            WM_ERASEBKGND => {
                let dc = HDC(wp.0 as _);
                let mut rect = RECT::default();
                let _ = GetClientRect(hwnd, &mut rect);
                SetDCBrushColor(dc, super::color(t.bg));
                FillRect(dc, &rect, HBRUSH(GetStockObject(DC_BRUSH).0));
                LRESULT(1)
            }
            WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT => {
                // Read-only edits also send WM_CTLCOLORSTATIC.
                let mut class = [0u16; 16];
                let len = GetClassNameW(HWND(lp.0 as _), &mut class) as usize;
                let bg = if msg == WM_CTLCOLOREDIT
                    || String::from_utf16_lossy(&class[..len]).eq_ignore_ascii_case("edit")
                {
                    t.hover
                } else {
                    t.bg
                };
                LRESULT(super::control_color(HDC(wp.0 as _), t.text, bg))
            }
            WM_DRAWITEM if lp.0 != 0 => {
                let item = &*(lp.0 as *const DRAWITEMSTRUCT);
                if item.CtlType == ODT_BUTTON {
                    panel.style.button(
                        item,
                        if wp.0 == panel.primary {
                            Button::Primary
                        } else {
                            Button::Normal
                        },
                    );
                    LRESULT(1)
                } else {
                    DefSubclassProc(hwnd, msg, wp, lp)
                }
            }
            WM_NCDESTROY => {
                let result = DefSubclassProc(hwnd, msg, wp, lp);
                drop(Box::from_raw(data as *mut Panel));
                result
            }
            _ => DefSubclassProc(hwnd, msg, wp, lp),
        }
    }
}
