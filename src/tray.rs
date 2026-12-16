use super::*;
use crate::popup::{Anchor, Font, Style, color};
use windows::{
    Win32::{
        Graphics::{
            Dwm::{DWMWA_BORDER_COLOR, DwmSetWindowAttribute},
            Gdi::{
                CreateSolidBrush, DT_CENTER, DT_LEFT, DT_RIGHT, DeleteObject, ExcludeClipRect,
                HBRUSH, OffsetViewportOrgEx, WindowFromDC,
            },
        },
        System::Threading::GetCurrentThreadId,
        UI::Controls::{DRAWITEMSTRUCT, MEASUREITEMSTRUCT, ODS_SELECTED, ODT_MENU},
    },
    core::PWSTR,
};

thread_local! {
    static ACTIVE: RefCell<Option<Menu>> = const { RefCell::new(None) };
}

struct Item {
    glyph: &'static str,
    label: &'static str,
    shortcut: String,
    width: i32,
    submenu: bool,
}

pub(super) struct Menu {
    root: HMENU,
    background: HBRUSH,
    style: Style,
    items: Vec<Item>,
    styled: std::cell::Cell<HWND>,
    selected: std::cell::Cell<Option<usize>>,
}

pub(super) fn show(
    hwnd: HWND,
    options: &settings::Settings,
    can_capture: bool,
) -> Result<TrayAction> {
    let anchor = Anchor::cursor()?;
    let menu = Menu::new(options, anchor.scale, options.appearance.light())?;
    Ok(menu.track(hwnd, anchor.point, can_capture))
}

impl Menu {
    pub(super) fn new(options: &settings::Settings, scale: f32, light: bool) -> Result<Self> {
        let style = Style::new(scale, light)?;
        let root = unsafe { CreatePopupMenu()? };
        let mut menu = Self {
            root,
            background: unsafe { CreateSolidBrush(color(style.theme.bg)) },
            style,
            items: Vec::new(),
            styled: Default::default(),
            selected: Default::default(),
        };
        menu.configure(root)?;
        menu.item(root, MENU_SNIP, "\u{e8c6}", "截图", &options.capture_hotkey)?;
        menu.item(root, MENU_PIN, "\u{e718}", "贴图", &options.pin_hotkey)?;
        menu.item(root, MENU_HISTORY, "\u{e81c}", "截图历史", "")?;
        if options.clipboard_history {
            menu.item(
                root,
                MENU_CLIPBOARD,
                "\u{e77f}",
                "剪贴板历史",
                crate::channel::ID.clipboard,
            )?;
        }
        menu.separator()?;
        menu.group(
            "\u{e740}",
            "更多截图",
            &[
                (MENU_FULLSCREEN, "\u{e7f4}", "当前显示器全屏"),
                (MENU_DESKTOP, "\u{e7f8}", "全部显示器"),
                (MENU_PREVIOUS, "\u{e7a7}", "恢复上次选区"),
            ],
        )?;
        menu.group(
            "\u{e8b9}",
            "贴图管理",
            &[
                (MENU_OPEN_IMAGE, "\u{e8e5}", "从文件贴图…"),
                (MENU_REVEAL_PINS, "\u{e7b3}", "显示所有贴图"),
                (MENU_RESTORE_PINS, "\u{e962}", "取消鼠标穿透"),
            ],
        )?;
        if options.extensions.canvas {
            menu.group(
                "\u{e70f}",
                "演示画布",
                &[
                    (MENU_DESKTOP_CANVAS, "\u{e7f4}", "桌面画布"),
                    (MENU_WHITEBOARD, "\u{e7c3}", "白板"),
                    (MENU_IMAGE_CANVAS, "\u{e91b}", "图片画布…"),
                ],
            )?;
        }
        if options.extensions.ocr.enabled {
            menu.item(root, MENU_OCR_IMAGE, "\u{e8d2}", "图片文字识别…", "")?;
        }
        #[cfg(feature = "legacy-tools")]
        if options.extensions.translation {
            menu.item(
                root,
                MENU_TRANSLATION,
                "\u{e775}",
                "翻译剪贴板文字",
                crate::channel::ID.translation,
            )?;
        }
        menu.separator()?;
        menu.item(root, MENU_EXTENSIONS, "\u{e74c}", "扩展管理", "")?;
        menu.item(root, MENU_SETTINGS, "\u{e713}", "设置", "")?;
        menu.separator()?;
        menu.item(root, MENU_EXIT, "\u{e7e8}", "退出", "")?;
        Ok(menu)
    }

    fn configure(&self, handle: HMENU) -> Result<()> {
        let info = MENUINFO {
            cbSize: size_of::<MENUINFO>() as u32,
            fMask: MIM_BACKGROUND | MIM_STYLE,
            hbrBack: self.background,
            dwStyle: MNS_NOCHECK,
            ..Default::default()
        };
        unsafe { SetMenuInfo(handle, &info) }
    }

    fn separator(&mut self) -> Result<()> {
        self.insert(
            self.root,
            0,
            None,
            Item {
                glyph: "",
                label: "",
                shortcut: String::new(),
                width: 0,
                submenu: false,
            },
        )
    }

    fn group(
        &mut self,
        glyph: &'static str,
        label: &'static str,
        entries: &[(usize, &'static str, &'static str)],
    ) -> Result<()> {
        let sub = unsafe { CreatePopupMenu()? };
        if let Err(err) = self.insert(
            self.root,
            0,
            Some(sub),
            Item {
                glyph,
                label,
                shortcut: String::new(),
                width: 212,
                submenu: true,
            },
        ) {
            unsafe {
                let _ = DestroyMenu(sub);
            }
            return Err(err);
        }
        self.configure(sub)?;
        for &(id, icon, title) in entries {
            self.item(sub, id, icon, title, "")?;
        }
        Ok(())
    }

    fn item(
        &mut self,
        menu: HMENU,
        id: usize,
        glyph: &'static str,
        label: &'static str,
        shortcut: &str,
    ) -> Result<()> {
        let shortcut = if crate::channel::hotkeys_enabled() {
            shortcut
        } else {
            ""
        };
        let width = if menu == self.root {
            212.max(84 + 8 * shortcut.len() as i32)
        } else {
            168
        };
        self.insert(
            menu,
            id,
            None,
            Item {
                glyph,
                label,
                shortcut: shortcut.to_owned(),
                width,
                submenu: false,
            },
        )
    }

    fn insert(&mut self, menu: HMENU, id: usize, sub: Option<HMENU>, item: Item) -> Result<()> {
        // Retain a native string for accessibility. itemData indexes the active
        // menu, so Windows never receives a pointer into the growable Vec.
        let mut text: Vec<_> = item.label.encode_utf16().chain(Some(0)).collect();
        let mut info = MENUITEMINFOW {
            cbSize: size_of::<MENUITEMINFOW>() as u32,
            fMask: MIIM_ID | MIIM_FTYPE | MIIM_DATA | MIIM_STRING,
            fType: MFT_OWNERDRAW,
            wID: id as u32,
            dwTypeData: PWSTR(text.as_mut_ptr()),
            dwItemData: self.items.len() + 1,
            ..Default::default()
        };
        if item.label.is_empty() {
            info.fType |= MFT_SEPARATOR;
            info.fMask = MIIM_FTYPE | MIIM_DATA;
        }
        if let Some(child) = sub {
            info.fMask |= MIIM_SUBMENU;
            info.hSubMenu = child;
        }
        unsafe {
            InsertMenuItemW(menu, u32::MAX, true, &info)?;
        }
        self.items.push(item);
        Ok(())
    }

    pub(super) fn track(self, hwnd: HWND, point: POINT, can_capture: bool) -> TrayAction {
        let root = self.root;
        ACTIVE.set(Some(self));
        // The Windows selection fade leaves a rectangular copy of the row
        // after dismissal. End only our own menu before USER32 takes that copy.
        let filter = unsafe {
            SetWindowsHookExW(WH_MSGFILTER, Some(menu_filter), None, GetCurrentThreadId())
        };
        let result = track_tray_menu(hwnd, root, point, can_capture);
        if let Ok(filter) = filter {
            unsafe {
                let _ = UnhookWindowsHookEx(filter);
            }
        }
        let selected = ACTIVE.take().and_then(|menu| menu.selected.get());
        unsafe {
            let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
        }
        match (result, selected) {
            (TrayAction::Command(0), Some(id)) => TrayAction::Command(id),
            (action, _) => action,
        }
    }

    fn draw(&self, row: &DRAWITEMSTRUCT, item: &Item) {
        // On the first paint Windows supplies a memory DC, so find the
        // native popup by its menu handle before it becomes visible.
        let mut hwnd = unsafe { WindowFromDC(row.hDC) };
        if hwnd.is_invalid() && row.rcItem.top == 0 {
            hwnd = popup_window(HMENU(row.hwndItem.0));
        }
        if !hwnd.is_invalid() && self.styled.replace(hwnd) != hwnd {
            crate::popup::round_window(hwnd);
            let border = color(self.style.theme.line);
            unsafe {
                let _ = DwmSetWindowAttribute(
                    hwnd,
                    DWMWA_BORDER_COLOR,
                    (&raw const border).cast(),
                    size_of_val(&border) as u32,
                );
            }
        }
        let c = self.style.draw(row.hDC);
        let r = row.rcItem;
        let width = ((r.right - r.left) as f32 / self.style.scale).round() as i32;
        unsafe {
            let _ = OffsetViewportOrgEx(row.hDC, r.left, r.top, None);
        }
        let theme = &self.style.theme;
        if item.label.is_empty() {
            c.fill([0, 0, width, 10], 0, theme.bg);
            c.fill([12, 4, width - 24, 1], 0, theme.line);
            return;
        }
        let hot = row.itemState.0 & ODS_SELECTED.0 != 0;
        c.fill([0, 0, width, 32], 0, theme.bg);
        if hot {
            c.fill([4, 1, width - 8, 30], 6, theme.tint);
        }
        c.text(
            item.glyph,
            Font::Icon,
            [10, 0, 25, 32],
            DT_CENTER,
            if hot { theme.accent } else { theme.muted },
        );
        c.text(
            item.label,
            Font::Body,
            [43, 0, width - 58, 32],
            DT_LEFT,
            theme.text,
        );
        if item.submenu {
            c.text(
                "\u{e76c}",
                Font::Chevron,
                [width - 34, 0, 22, 32],
                DT_CENTER,
                if hot { theme.accent } else { theme.muted },
            );
            // USER32 adds its own triangle after WM_DRAWITEM returns. Restore
            // the original coordinates first and clip only that row's arrow.
            drop(c);
            unsafe {
                ExcludeClipRect(
                    row.hDC,
                    r.right - self.style.px(18),
                    r.top,
                    r.right,
                    r.bottom,
                );
            }
        } else if !item.shortcut.is_empty() {
            c.text(
                &item.shortcut,
                Font::Small,
                [80, 0, width - 97, 32],
                DT_RIGHT,
                theme.muted,
            );
        }
    }
}

unsafe extern "system" fn menu_filter(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        if code == MSGF_MENU as i32 && accept_command(&*(lp.0 as *const MSG)) {
            return LRESULT(1);
        }
        CallNextHookEx(None, code, wp, lp)
    }
}

fn accept_command(msg: &MSG) -> bool {
    let point = match msg.message {
        WM_LBUTTONUP | WM_RBUTTONUP => Some(msg.pt),
        WM_KEYDOWN if msg.wParam.0 == VK_RETURN.0 as usize => None,
        _ => return false,
    };
    ACTIVE.with_borrow(|active| {
        let Some(menu) = active else { return false };
        let Some(id) = highlighted_command(menu.root, point) else {
            return false;
        };
        if unsafe { EndMenu() }.is_err() {
            return false;
        }
        menu.selected.set(Some(id));
        true
    })
}

// Follow the native highlight into an open submenu. A release outside the
// highlighted item, a group, or a disabled item stays with TrackPopupMenu.
fn highlighted_command(mut menu: HMENU, point: Option<POINT>) -> Option<usize> {
    unsafe {
        loop {
            let pos = (0..GetMenuItemCount(Some(menu))).find(|&i| {
                let state = GetMenuState(menu, i as u32, MF_BYPOSITION);
                state & (MF_HILITE | MF_DISABLED | MF_GRAYED).0 == MF_HILITE.0
            })?;
            let child = GetSubMenu(menu, pos);
            if !child.is_invalid() {
                menu = child;
                continue;
            }
            if point.is_some_and(|p| MenuItemFromPoint(None, menu, p) != pos) {
                return None;
            }
            let id = GetMenuItemID(menu, pos);
            return (id != u32::MAX && id != 0).then_some(id as usize);
        }
    }
}

fn popup_window(menu: HMENU) -> HWND {
    const MENU_CLASS_ATOM: u32 = 0x8000; // Win32 popup class #32768.
    unsafe extern "system" fn find(hwnd: HWND, param: LPARAM) -> windows::core::BOOL {
        unsafe {
            let (menu, found) = &mut *(param.0 as *mut (HMENU, HWND));
            if GetClassLongW(hwnd, GCW_ATOM) == MENU_CLASS_ATOM
                && SendMessageW(hwnd, MN_GETHMENU, None, None).0 == menu.0 as isize
            {
                *found = hwnd;
                return false.into();
            }
            true.into()
        }
    }
    let mut search = (menu, HWND::default());
    unsafe {
        let _ = EnumThreadWindows(
            GetCurrentThreadId(),
            Some(find),
            LPARAM((&raw mut search) as isize),
        );
    }
    search.1
}

impl Drop for Menu {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyMenu(self.root);
            let _ = DeleteObject(self.background.into());
        }
    }
}

pub(super) unsafe fn paint(message: u32, param: LPARAM) -> bool {
    ACTIVE.with_borrow(|active| {
        let Some(menu) = active else { return false };
        if message == WM_MEASUREITEM {
            let Some(info) = (unsafe { (param.0 as *mut MEASUREITEMSTRUCT).as_mut() }) else {
                return false;
            };
            if info.CtlType != ODT_MENU {
                return false;
            }
            let Some(item) = menu.items.get(info.itemData.wrapping_sub(1)) else {
                return false;
            };
            info.itemWidth = menu.style.px(item.width) as u32;
            info.itemHeight = menu.style.px(if item.label.is_empty() { 10 } else { 32 }) as u32;
        } else {
            let Some(row) = (unsafe { (param.0 as *const DRAWITEMSTRUCT).as_ref() }) else {
                return false;
            };
            if row.CtlType != ODT_MENU {
                return false;
            }
            let Some(item) = menu.items.get(row.itemData.wrapping_sub(1)) else {
                return false;
            };
            menu.draw(row, item);
        }
        true
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_preserve_commands_and_follow_preferences() -> Result<()> {
        let mut options = settings::Settings {
            capture_hotkey: "Ctrl+Shift+A".into(),
            pin_hotkey: String::new(),
            ..Default::default()
        };
        options.extensions.ocr.enabled = false;
        options.extensions.translation = false;
        let menu = Menu::new(&options, 1., true)?;
        assert_eq!(menu.items[0].shortcut, "Ctrl+Shift+A");
        assert!(menu.items[1].shortcut.is_empty());
        unsafe {
            // Nine visible rows plus three separators.
            assert_eq!(GetMenuItemCount(Some(menu.root)), 12);
            assert_eq!(GetMenuItemID(menu.root, 2), MENU_HISTORY as u32);
            for (pos, ids) in [
                (4, [MENU_FULLSCREEN, MENU_DESKTOP, MENU_PREVIOUS]),
                (5, [MENU_OPEN_IMAGE, MENU_REVEAL_PINS, MENU_RESTORE_PINS]),
                (6, [MENU_DESKTOP_CANVAS, MENU_WHITEBOARD, MENU_IMAGE_CANVAS]),
            ] {
                let child = GetSubMenu(menu.root, pos);
                assert_eq!(GetMenuItemCount(Some(child)), 3);
                for (i, id) in ids.into_iter().enumerate() {
                    assert_eq!(GetMenuItemID(child, i as i32), id as u32);
                }
            }
        }
        options.extensions.canvas = false;
        options.extensions.ocr.enabled = true;
        options.clipboard_history = true;
        let menu = Menu::new(&options, 1.5, false)?;
        assert!(!menu.items.iter().any(|row| row.label == "演示画布"));
        assert!(menu.items.iter().any(|row| row.label == "图片文字识别…"));
        assert!(
            menu.items
                .iter()
                .any(|row| row.shortcut == crate::channel::ID.clipboard)
        );
        Ok(())
    }
}
