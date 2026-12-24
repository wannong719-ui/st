use super::{Anchor, Font, Style, color};
use std::cell::{Cell, RefCell};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM},
        Graphics::{
            Dwm::{DWMWA_BORDER_COLOR, DwmSetWindowAttribute},
            Gdi::*,
        },
        System::Threading::GetCurrentThreadId,
        UI::{
            Controls::{DRAWITEMSTRUCT, MEASUREITEMSTRUCT, ODS_SELECTED, ODT_MENU},
            Input::KeyboardAndMouse::VK_RETURN,
            WindowsAndMessaging::*,
        },
    },
    core::{Error, PWSTR, Result},
};

thread_local! {
    static ACTIVE: RefCell<Option<Menu>> = const { RefCell::new(None) };
}

#[derive(Default)]
pub(crate) struct Item {
    id: usize,
    glyph: &'static str,
    label: String,
    shortcut: String,
    checked: bool,
    disabled: bool,
    danger: bool,
    children: Vec<Item>,
}

impl Item {
    /// Command IDs start at 1. A zero return value means dismissal.
    pub fn new(id: usize, glyph: &'static str, label: impl Into<String>) -> Self {
        Self {
            id,
            glyph,
            label: label.into(),
            ..Default::default()
        }
    }

    pub fn group(glyph: &'static str, label: &str, children: Vec<Self>) -> Self {
        Self {
            children,
            ..Self::new(0, glyph, label)
        }
    }

    pub fn separator() -> Self {
        Self::default()
    }

    pub fn checked(mut self, checked: bool) -> Self {
        self.checked = checked;
        self
    }

    pub fn enabled(mut self, enabled: bool) -> Self {
        self.disabled = !enabled;
        self
    }

    pub fn danger(mut self) -> Self {
        self.danger = true;
        self
    }

    pub fn shortcut(mut self, key: &str) -> Self {
        self.shortcut = key.into();
        self
    }
}

struct Row {
    item: Item,
    submenu: bool,
    width: i32,
    trailing: i32,
}

impl Row {
    fn is_separator(&self) -> bool {
        self.item.id == 0 && !self.submenu
    }

    fn height(&self) -> i32 {
        if self.is_separator() { 10 } else { 32 }
    }
}

pub(crate) struct Menu {
    root: HMENU,
    background: HBRUSH,
    style: Style,
    rows: Vec<Row>,
    styled: Cell<HWND>,
    selected: Cell<Option<usize>>,
}

pub(crate) fn at_cursor(hwnd: HWND, light: bool, items: Vec<Item>) -> Result<usize> {
    let anchor = Anchor::cursor()?;
    Ok(Menu::new(items, anchor.scale, light)?.track(hwnd, anchor.point))
}

// Anchor a button menu to the trailing edge, including keyboard invocation.
// Exclude the button so USER32 can flip above it at the work area's bottom.
pub(crate) fn choices(options: &[String], current: &str) -> Vec<Item> {
    options
        .iter()
        .enumerate()
        .map(|(i, name)| Item::new(i + 1, "", name).checked(name == current))
        .collect()
}

pub(crate) fn choose<'a>(
    owner: HWND,
    button: HWND,
    light: bool,
    options: &'a [String],
    current: &str,
) -> Result<Option<&'a String>> {
    let selected = below(owner, button, light, choices(options, current))?;
    Ok(options.get(selected.wrapping_sub(1)))
}

pub(crate) fn below(hwnd: HWND, button: HWND, light: bool, items: Vec<Item>) -> Result<usize> {
    let mut rect = RECT::default();
    unsafe {
        GetWindowRect(button, &mut rect)?;
    }
    let anchor = Anchor::at(POINT {
        x: rect.right - 1,
        y: rect.bottom - 1,
    })?;
    let menu = Menu::new(items, anchor.scale, light)?;
    let gap = menu.style.px(4);
    rect.top -= gap;
    rect.bottom += gap;
    Ok(menu.open(
        hwnd,
        POINT {
            x: rect.right,
            y: rect.bottom,
        },
        Some(rect),
    ))
}

impl Menu {
    pub(crate) fn new(items: Vec<Item>, scale: f32, light: bool) -> Result<Self> {
        let style = Style::new(scale, light)?;
        let root = unsafe { CreatePopupMenu()? };
        let mut menu = Self {
            root,
            background: unsafe { CreateSolidBrush(color(style.theme.bg)) },
            style,
            rows: Vec::new(),
            styled: Default::default(),
            selected: Default::default(),
        };
        if menu.background.is_invalid() {
            return Err(Error::from_thread());
        }
        let dc = unsafe { GetDC(None) };
        if dc.is_invalid() {
            return Err(Error::from_thread());
        }
        let saved = unsafe { SaveDC(dc) };
        let result = menu.populate(root, items, dc);
        unsafe {
            let _ = RestoreDC(dc, saved);
            ReleaseDC(None, dc);
        }
        result?;
        Ok(menu)
    }

    #[cfg(test)]
    pub(crate) fn handle(&self) -> HMENU {
        self.root
    }

    #[cfg(test)]
    pub(crate) fn shortcut(&self, index: usize) -> &str {
        &self.rows[index].item.shortcut
    }

    fn measure(&self, dc: HDC, font: Font, label: &str) -> i32 {
        if label.is_empty() {
            return 0;
        }
        let text: Vec<_> = label.encode_utf16().collect();
        let mut size = SIZE::default();
        unsafe {
            SelectObject(dc, self.style.fonts[font as usize].into());
            let _ = GetTextExtentPoint32W(dc, &text, &mut size);
        }
        (size.cx as f32 / self.style.scale).ceil() as i32
    }

    fn populate(&mut self, handle: HMENU, items: Vec<Item>, dc: HDC) -> Result<()> {
        self.configure(handle)?;
        for mut item in items {
            let children = std::mem::take(&mut item.children);
            let submenu = !children.is_empty();
            let trailing = if submenu {
                40
            } else if item.shortcut.is_empty() {
                16
            } else {
                32 + self.measure(dc, Font::Small, &item.shortcut).min(160)
            };
            let width = (44 + self.measure(dc, Font::Body, &item.label) + trailing).clamp(156, 400);
            let child = if submenu {
                Some(unsafe { CreatePopupMenu()? })
            } else {
                None
            };
            if let Err(err) = self.insert(handle, child, &item) {
                if let Some(child) = child {
                    unsafe {
                        let _ = DestroyMenu(child);
                    }
                }
                return Err(err);
            }
            self.rows.push(Row {
                item,
                submenu,
                width,
                trailing,
            });
            // After insertion the root owns this submenu, including on error.
            if let Some(child) = child {
                self.populate(child, children, dc)?;
            }
        }
        Ok(())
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

    fn insert(&self, menu: HMENU, sub: Option<HMENU>, item: &Item) -> Result<()> {
        // Retain a native string for accessibility. itemData indexes the active
        // menu, so Windows never receives a pointer into the growable Vec.
        let mut text: Vec<_> = item
            .label
            .replace('&', "&&")
            .encode_utf16()
            .chain(Some(0))
            .collect();
        let mut info = MENUITEMINFOW {
            cbSize: size_of::<MENUITEMINFOW>() as u32,
            fMask: MIIM_ID | MIIM_FTYPE | MIIM_DATA | MIIM_STRING | MIIM_STATE,
            fType: MFT_OWNERDRAW,
            wID: item.id as u32,
            dwTypeData: PWSTR(text.as_mut_ptr()),
            dwItemData: self.rows.len() + 1,
            ..Default::default()
        };
        if item.checked {
            info.fState |= MFS_CHECKED;
        }
        if item.disabled {
            info.fState |= MFS_DISABLED;
        }
        if item.id == 0 && sub.is_none() {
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
        Ok(())
    }

    pub(crate) fn track(self, hwnd: HWND, point: POINT) -> usize {
        self.open(hwnd, point, None)
    }

    fn open(self, hwnd: HWND, point: POINT, exclude: Option<RECT>) -> usize {
        if self.rows.is_empty() || ACTIVE.with_borrow(Option::is_some) {
            return 0;
        }
        let root = self.root;
        ACTIVE.set(Some(self));
        // The Windows selection fade leaves a rectangular copy of the row
        // after dismissal. End only our own menu before USER32 takes that copy.
        let filter = unsafe {
            SetWindowsHookExW(WH_MSGFILTER, Some(menu_filter), None, GetCurrentThreadId())
        };
        let mut flags = TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON;
        let params = exclude.map(|rect| {
            flags |= TPM_RIGHTALIGN | TPM_VERTICAL;
            TPMPARAMS {
                cbSize: size_of::<TPMPARAMS>() as u32,
                rcExclude: rect,
            }
        });
        let result = unsafe {
            TrackPopupMenuEx(
                root,
                flags.0,
                point.x,
                point.y,
                hwnd,
                params.as_ref().map(std::ptr::from_ref),
            )
        }
        .0 as usize;
        if let Ok(filter) = filter {
            unsafe {
                let _ = UnhookWindowsHookEx(filter);
            }
        }
        let selected = ACTIVE.take().and_then(|menu| menu.selected.get());
        unsafe {
            let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
        }
        // A click racing a capture must never execute a command.
        if crate::MenuCapture::started() {
            0
        } else {
            selected.unwrap_or(result)
        }
    }

    fn draw(&self, row: &DRAWITEMSTRUCT, data: &Row) {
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
        let r = row.rcItem;
        self.paint_row(row.hDC, r, data, row.itemState.0 & ODS_SELECTED.0 != 0);
        if data.submenu {
            // USER32 also draws a triangle after WM_DRAWITEM.
            unsafe {
                ExcludeClipRect(
                    row.hDC,
                    r.right - self.style.px(18),
                    r.top,
                    r.right,
                    r.bottom,
                );
            }
        }
    }

    fn paint_row(&self, dc: HDC, r: RECT, data: &Row, selected: bool) {
        let c = self.style.draw(dc);
        let width = ((r.right - r.left) as f32 / self.style.scale).round() as i32;
        unsafe {
            let _ = OffsetViewportOrgEx(dc, r.left, r.top, None);
        }
        let theme = &self.style.theme;
        let item = &data.item;
        if data.is_separator() {
            c.fill([0, 0, width, 10], 0, theme.bg);
            c.fill([12, 4, width - 24, 1], 0, theme.line);
            return;
        }
        let hot = selected && !item.disabled;
        c.fill([0, 0, width, 32], 0, theme.bg);
        if hot {
            let bg = if item.danger {
                theme.tone(0xffebee, 0x512f39)
            } else {
                theme.tint
            };
            c.fill([4, 1, width - 8, 30], 6, bg);
        }
        let disabled = theme.tone(0x929aaa, 0x818693);
        let text = if item.disabled {
            disabled
        } else if item.danger {
            theme.danger
        } else {
            theme.text
        };
        let icon = if item.disabled || item.danger {
            text
        } else if hot || item.checked {
            theme.accent
        } else {
            theme.muted
        };
        c.text(
            if item.checked { "\u{e73e}" } else { item.glyph },
            Font::Icon,
            [10, 0, 25, 32],
            DT_CENTER,
            icon,
        );
        c.text(
            &item.label,
            Font::Body,
            [43, 0, width - 43 - data.trailing, 32],
            DT_LEFT,
            text,
        );
        if data.submenu {
            c.text(
                "\u{e76c}",
                Font::Chevron,
                [width - 34, 0, 22, 32],
                DT_CENTER,
                icon,
            );
        } else if !item.shortcut.is_empty() {
            c.text(
                &item.shortcut,
                Font::Small,
                [width - data.trailing + 16, 0, data.trailing - 30, 32],
                DT_RIGHT,
                if item.disabled { disabled } else { theme.muted },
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

pub(crate) unsafe fn handle_message(message: u32, wp: WPARAM, param: LPARAM) -> bool {
    if !matches!(message, WM_MEASUREITEM | WM_DRAWITEM) || wp.0 != 0 {
        return false;
    }
    ACTIVE.with_borrow(|active| {
        let Some(menu) = active else { return false };
        if message == WM_MEASUREITEM {
            let Some(info) = (unsafe { (param.0 as *mut MEASUREITEMSTRUCT).as_mut() }) else {
                return false;
            };
            if info.CtlType != ODT_MENU {
                return false;
            }
            let Some(item) = menu.rows.get(info.itemData.wrapping_sub(1)) else {
                return false;
            };
            info.itemWidth = menu.style.px(item.width) as u32;
            info.itemHeight = menu.style.px(item.height()) as u32;
        } else {
            let Some(row) = (unsafe { (param.0 as *const DRAWITEMSTRUCT).as_ref() }) else {
                return false;
            };
            if row.CtlType != ODT_MENU {
                return false;
            }
            let Some(item) = menu.rows.get(row.itemData.wrapping_sub(1)) else {
                return false;
            };
            menu.draw(row, item);
        }
        true
    })
}

#[cfg(test)]
pub(crate) fn preview_states(build: impl Fn() -> Vec<Item>) -> Result<()> {
    use crate::pin::{Surface, export_preview};
    // Render on a private bitmap, independent of the foreground desktop.
    let surface = Surface::new(SIZE { cx: 768, cy: 336 })?;
    for (light, x) in [(true, 0), (false, 256)] {
        let items = build();
        let menu = Menu::new(items, 1.5, light)?;
        let c = menu.style.draw(surface.dc);
        let theme = menu.style.theme;
        c.fill([x, 0, 256, 224], 0, theme.tone(0xeff2f8, 0x17181e));
        let height = menu.rows.iter().map(Row::height).sum::<i32>() + 14;
        let top = (224 - height) / 2;
        c.fill([x + 35, top - 1, 186, height + 2], 10, theme.line);
        c.fill([x + 36, top, 184, height], 10, theme.bg);
        let mut y = top + 7;
        for row in &menu.rows {
            let r = c.rect([x + 36, y, 184, row.height()]);
            let hot = row.item.id == if light { 1 } else { 4 };
            menu.paint_row(surface.dc, r, row, hot);
            if hot {
                let pixel = unsafe { GetPixel(surface.dc, r.right - 30, r.top + 24) };
                assert_eq!(pixel, color(if light { theme.tint } else { 0x512f39 }));
            }
            y += row.height();
        }
    }
    if let Some(path) = std::env::var_os("ST_MENU_PREVIEW") {
        export_preview(&surface, path);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dynamic_labels_and_states_survive_nested_menus() -> Result<()> {
        let name = "A & B 模型".repeat(30);
        let items = vec![Item::group(
            "",
            "插件",
            vec![Item::group(
                "",
                "模型",
                vec![
                    Item::new(1, "", &name).checked(true),
                    Item::new(2, "", "不可用").enabled(false),
                ],
            )],
        )];
        let menu = Menu::new(items, 1.5, false)?;
        unsafe {
            let sub = GetSubMenu(GetSubMenu(menu.root, 0), 0);
            assert_eq!(GetMenuItemCount(Some(sub)), 2);
            assert_ne!(GetMenuState(sub, 1, MF_BYCOMMAND) & MF_CHECKED.0, 0);
            assert_ne!(GetMenuState(sub, 2, MF_BYCOMMAND) & MF_DISABLED.0, 0);
        }
        assert_eq!(menu.rows[2].item.label, name);
        assert_eq!(menu.rows[2].width, 400);
        // Options without icons must also paint correctly when unchecked.
        let surface = crate::pin::Surface::new(SIZE { cx: 600, cy: 48 })?;
        let r = RECT {
            left: 0,
            top: 0,
            right: 600,
            bottom: 48,
        };
        for row in &menu.rows[2..] {
            menu.paint_row(surface.dc, r, row, true);
            let bg = unsafe { GetPixel(surface.dc, 570, 24) };
            assert_eq!(
                bg,
                color(if row.item.disabled {
                    menu.style.theme.bg
                } else {
                    menu.style.theme.tint
                })
            );
        }
        Ok(())
    }
}
