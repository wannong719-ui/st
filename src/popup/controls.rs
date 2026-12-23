//! Keep native editing, scrolling and accessibility. Only the menu and
//! scrollbar paint are shared between ST's edit and list controls.
use super::{
    Anchor, Theme, color,
    menu::{Item, Menu},
};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::Gdi::*,
        System::{DataExchange::IsClipboardFormatAvailable, Ole::CF_UNICODETEXT},
        UI::{
            Controls::{EM_CANUNDO, EM_GETPASSWORDCHAR, EM_GETSEL, EM_SETSEL},
            Input::KeyboardAndMouse::{GetKeyState, SetFocus, VK_A, VK_CONTROL},
            Shell::{DefSubclassProc, SetWindowSubclass},
            WindowsAndMessaging::*,
        },
    },
    core::Result,
};

pub(crate) fn edit(hwnd: HWND) -> Result<()> {
    unsafe { SetWindowSubclass(hwnd, Some(edit_proc), 1, 0).ok() }
}

fn select_all(hwnd: HWND) {
    unsafe {
        SendMessageW(hwnd, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
    }
}

fn commands(hwnd: HWND) -> Vec<Item> {
    unsafe {
        let writable = GetWindowLongW(hwnd, GWL_STYLE) & ES_READONLY == 0;
        let masked = SendMessageW(hwnd, EM_GETPASSWORDCHAR, None, None).0 != 0;
        let (mut start, mut end) = (0u32, 0u32);
        SendMessageW(
            hwnd,
            EM_GETSEL,
            Some(WPARAM((&raw mut start) as usize)),
            Some(LPARAM((&raw mut end) as isize)),
        );
        let selected = end > start;
        let mut rows = Vec::with_capacity(8);
        if writable {
            rows.push(
                Item::new(WM_UNDO as usize, "\u{e7a7}", "撤销")
                    .shortcut("Ctrl+Z")
                    .enabled(SendMessageW(hwnd, EM_CANUNDO, None, None).0 != 0),
            );
            rows.push(Item::separator());
            rows.push(
                Item::new(WM_CUT as usize, "\u{e8c6}", "剪切")
                    .shortcut("Ctrl+X")
                    .enabled(selected && !masked),
            );
        }
        rows.push(
            Item::new(WM_COPY as usize, "\u{e8c8}", "复制")
                .shortcut("Ctrl+C")
                .enabled(selected && !masked),
        );
        if writable {
            rows.push(
                Item::new(WM_PASTE as usize, "\u{e77f}", "粘贴")
                    .shortcut("Ctrl+V")
                    .enabled(IsClipboardFormatAvailable(CF_UNICODETEXT.0 as u32).is_ok()),
            );
            rows.push(
                Item::new(WM_CLEAR as usize, "\u{e74d}", "删除")
                    .shortcut("Del")
                    .enabled(selected),
            );
        }
        rows.push(Item::separator());
        rows.push(
            Item::new(EM_SETSEL as usize, "\u{e8b3}", "全选")
                .shortcut("Ctrl+A")
                .enabled(GetWindowTextLengthW(hwnd) > 0),
        );
        rows
    }
}

fn context(hwnd: HWND, lp: LPARAM) -> Result<()> {
    unsafe {
        let owner = GetParent(hwnd)?;
        let _ = SetFocus(Some(hwnd));
        let mut point = POINT {
            x: lp.0 as i16 as i32,
            y: (lp.0 >> 16) as i16 as i32,
        };
        if point.x == -1 && point.y == -1 {
            point = POINT::default();
            let _ = GetCaretPos(&mut point);
            point.y += 16;
            ClientToScreen(hwnd, &mut point).ok()?;
        }
        let anchor = Anchor::at(point)?;
        let action =
            Menu::new(commands(hwnd), anchor.scale, super::light())?.track(owner, point) as u32;
        if action == 0 || GetParent(hwnd) != Ok(owner) {
            return Ok(());
        }
        match action {
            EM_SETSEL => select_all(hwnd),
            WM_UNDO | WM_CUT | WM_COPY | WM_PASTE | WM_CLEAR => {
                SendMessageW(hwnd, action, None, None);
            }
            _ => {}
        }
        Ok(())
    }
}

unsafe extern "system" fn edit_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    unsafe {
        match msg {
            WM_CONTEXTMENU => {
                if context(hwnd, lp).is_ok() {
                    return LRESULT(0);
                }
            }
            WM_KEYDOWN if wp.0 == VK_A.0 as usize && GetKeyState(VK_CONTROL.0 as i32) < 0 => {
                select_all(hwnd);
                return LRESULT(0);
            }
            WM_CHAR if wp.0 == 1 => return LRESULT(0),
            _ => {}
        }
        DefSubclassProc(hwnd, msg, wp, lp)
    }
}

pub(super) fn scrollbar(hwnd: HWND, light: bool) {
    unsafe {
        let _ = SetWindowSubclass(hwnd, Some(scroll_proc), 1, usize::from(light));
    }
}

unsafe extern "system" fn scroll_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    _: usize,
    light: usize,
) -> LRESULT {
    unsafe {
        let result = DefSubclassProc(hwnd, msg, wp, lp);
        if msg == WM_PRINT
            && lp.0 & PRF_NONCLIENT as isize != 0
            && GetWindowLongW(hwnd, GWL_STYLE) as u32 & WS_VSCROLL.0 != 0
        {
            paint_scrollbar(hwnd, Theme::new(light != 0), HDC(wp.0 as _));
        } else if matches!(
            msg,
            WM_NCPAINT
                | WM_PAINT
                | WM_VSCROLL
                | WM_MOUSEWHEEL
                | WM_NCLBUTTONDOWN
                | WM_NCMOUSEMOVE
                | WM_NCMOUSELEAVE
                | WM_KEYDOWN
                | WM_SIZE
                | WM_SETTEXT
                | EM_SETSEL
                | LB_SETTOPINDEX
                | LB_SETCURSEL
        ) && GetWindowLongW(hwnd, GWL_STYLE) as u32 & WS_VSCROLL.0 != 0
        {
            let dc = GetWindowDC(Some(hwnd));
            if !dc.is_invalid() {
                paint_scrollbar(hwnd, Theme::new(light != 0), dc);
                ReleaseDC(Some(hwnd), dc);
            }
        }
        result
    }
}

// Use the real thumb and arrow bounds, including high DPI and long documents.
// Windows still owns wheel, keyboard, drag and page scrolling.
fn paint_scrollbar(hwnd: HWND, t: Theme, dc: HDC) {
    unsafe {
        let mut info = SCROLLBARINFO {
            cbSize: size_of::<SCROLLBARINFO>() as u32,
            ..Default::default()
        };
        let mut window = RECT::default();
        if GetScrollBarInfo(hwnd, OBJID_VSCROLL, &mut info).is_err()
            || GetWindowRect(hwnd, &mut window).is_err()
        {
            return;
        }
        let mut r = info.rcScrollBar;
        let mut cursor = POINT::default();
        let hot = GetCursorPos(&mut cursor).is_ok() && PtInRect(&r, cursor).as_bool();
        let _ = OffsetRect(&mut r, -window.left, -window.top);
        let w = r.right - r.left;
        if w <= 0 || r.bottom <= r.top {
            return;
        }
        let brush = HBRUSH(GetStockObject(DC_BRUSH).0);
        let original = SetDCBrushColor(dc, color(t.bg));
        FillRect(dc, &r, brush);
        let ink = if hot {
            t.muted
        } else {
            t.tone(0xadb8cc, 0x687386)
        };
        let mid = (r.left + r.right) / 2;
        let size = (w / if hot { 4 } else { 6 }).max(2);
        let thumb = RECT {
            left: mid - size,
            right: mid + size,
            top: r.top + info.xyThumbTop,
            bottom: r.top + info.xyThumbBottom,
        };
        SetDCBrushColor(dc, color(ink));
        if thumb.bottom > thumb.top && super::rounded::paint(dc, thumb, size, ink, 0).is_err() {
            FillRect(dc, &thumb, brush);
        }
        let tip = (w / 5).max(2);
        for (center, sign) in [
            (r.top + info.dxyLineButton / 2, 1),
            (r.bottom - info.dxyLineButton / 2, -1),
        ] {
            for x in -tip..=tip {
                let y = center + sign * (x.abs() - tip / 2);
                FillRect(
                    dc,
                    &RECT {
                        left: mid + x,
                        right: mid + x + 1,
                        top: y,
                        bottom: y + 2,
                    },
                    brush,
                );
            }
        }
        SetDCBrushColor(dc, original);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::{
        Win32::UI::Controls::{
            EM_GETFIRSTVISIBLELINE, EM_LINESCROLL, EM_SETPASSWORDCHAR, EM_SETREADONLY,
        },
        core::w,
    };

    #[test]
    fn edit_menu_respects_selection_password_and_readonly() -> Result<()> {
        unsafe {
            let hwnd = CreateWindowExW(
                Default::default(),
                w!("EDIT"),
                w!("示例文本"),
                WS_POPUP,
                0,
                0,
                300,
                32,
                None,
                None,
                None,
                None,
            )?;
            edit(hwnd)?;
            for (selected, masked, readonly) in [
                (false, false, false),
                (true, false, false),
                (true, true, false),
                (true, false, true),
            ] {
                if selected {
                    select_all(hwnd);
                }
                SendMessageW(
                    hwnd,
                    EM_SETPASSWORDCHAR,
                    Some(WPARAM(if masked { 42 } else { 0 })),
                    None,
                );
                SendMessageW(hwnd, EM_SETREADONLY, Some(WPARAM(readonly as usize)), None);
                let menu = Menu::new(commands(hwnd), 1.5, !readonly)?;
                let state = |id| GetMenuState(menu.handle(), id, MF_BYCOMMAND);
                assert_ne!(state(WM_COPY), u32::MAX);
                assert_eq!(state(WM_COPY) & MF_DISABLED.0 == 0, selected && !masked);
                assert_eq!(
                    state(WM_CUT) & MF_DISABLED.0 == 0,
                    selected && !masked && !readonly
                );
                assert_eq!(state(WM_PASTE) == u32::MAX, readonly);
                assert_eq!(state(WM_CLEAR) == u32::MAX, readonly);
                assert_eq!(state(EM_SETSEL) & MF_DISABLED.0, 0);
            }
            DestroyWindow(hwnd)?;
        }
        Ok(())
    }

    #[test]
    fn long_text_thumb_follows_native_scroll_position() -> Result<()> {
        use windows::Win32::Foundation::SIZE;
        unsafe {
            let parent = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                w!("STATIC"),
                w!(""),
                WS_POPUP,
                GetSystemMetrics(SM_XVIRTUALSCREEN) - 1000,
                0,
                320,
                240,
                None,
                None,
                None,
                None,
            )?;
            let hwnd = CreateWindowExW(
                Default::default(),
                w!("EDIT"),
                w!(""),
                WS_VISIBLE
                    | WS_CHILD
                    | WS_VSCROLL
                    | WINDOW_STYLE((ES_MULTILINE | ES_AUTOVSCROLL) as u32),
                0,
                0,
                320,
                240,
                Some(parent),
                None,
                None,
                None,
            )?;
            let _ = ShowWindow(parent, SW_SHOWNOACTIVATE);
            let style = super::super::Style::new(1.5, true)?;
            SendMessageW(
                hwnd,
                WM_SETFONT,
                Some(WPARAM(style.reading_font().0 as usize)),
                None,
            );
            let mut window = RECT::default();
            GetWindowRect(hwnd, &mut window)?;
            let text: Vec<_> = "长文本滚动测试\r\n"
                .repeat(60)
                .encode_utf16()
                .chain(Some(0))
                .collect();
            SetWindowTextW(hwnd, windows::core::PCWSTR(text.as_ptr()))?;
            let surface = crate::pin::Surface::new(SIZE { cx: 320, cy: 240 })?;
            let mut previous = 0;
            for light in [true, false] {
                super::super::control_theme(hwnd, light);
                SendMessageW(
                    hwnd,
                    WM_PRINT,
                    Some(WPARAM(surface.dc.0 as usize)),
                    Some(LPARAM((PRF_CLIENT | PRF_NONCLIENT) as isize)),
                );
                let mut bar = SCROLLBARINFO {
                    cbSize: size_of::<SCROLLBARINFO>() as u32,
                    ..Default::default()
                };
                GetScrollBarInfo(hwnd, OBJID_VSCROLL, &mut bar)?;
                assert!(
                    bar.xyThumbTop > previous && bar.xyThumbBottom > bar.xyThumbTop,
                    "light={light}, previous={previous}, bar={bar:?}"
                );
                previous = bar.xyThumbTop;
                let mut r = bar.rcScrollBar;
                let _ = OffsetRect(&mut r, -window.left, -window.top);
                let mid = (r.left + r.right) / 2;
                let y = r.top + (bar.xyThumbTop + bar.xyThumbBottom) / 2;
                let t = Theme::new(light);
                assert_eq!(GetPixel(surface.dc, r.left, y), color(t.bg));
                assert_ne!(GetPixel(surface.dc, mid, y), color(t.bg));
                if light {
                    assert_ne!(
                        SendMessageW(hwnd, EM_LINESCROLL, None, Some(LPARAM(18))).0,
                        0
                    );
                    assert_eq!(SendMessageW(hwnd, EM_GETFIRSTVISIBLELINE, None, None).0, 18);
                }
            }
            DestroyWindow(parent)?;
        }
        Ok(())
    }
}
