use super::*;
use crate::popup::{self, Anchor, Button, Font, Style};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        UI::{
            Controls::{
                DRAWITEMSTRUCT, MEASUREITEMSTRUCT, ODS_FOCUS, ODS_NOFOCUSRECT, ODS_SELECTED,
                ODT_LISTBOX,
            },
            Input::KeyboardAndMouse::{EnableWindow, SetFocus},
            WindowsAndMessaging::*,
        },
    },
    core::{PCWSTR, w},
};

const CLASS: PCWSTR = w!("StClipboardHistory");
const ROW: i32 = 46;

struct Ui {
    style: RefCell<Style>,
    empty: Cell<Option<&'static str>>,
}

pub struct Window {
    hwnd: HWND,
    search: HWND,
    list: HWND,
    indices: Vec<usize>,
    loading: Arc<()>,
    ui: Rc<Ui>,
}

impl Window {
    pub fn register(instance: HINSTANCE) -> Result<()> {
        unsafe {
            let class = WNDCLASSW {
                hInstance: instance,
                hIcon: crate::icon::application(instance)?,
                lpfnWndProc: Some(window_proc),
                lpszClassName: CLASS,
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                ..Default::default()
            };
            if RegisterClassW(&class) == 0 {
                return Err(Error::from_thread());
            }
            Ok(())
        }
    }

    pub fn show(instance: HINSTANCE, owner: HWND, history: &History) -> Result<Self> {
        unsafe {
            let anchor = Anchor::cursor()?;
            let work = anchor.work;
            let scale = anchor
                .scale
                .min((work.right - work.left) as f32 / 560.)
                .min((work.bottom - work.top) as f32 / 320.);
            let style = Style::new(scale, popup::light())?;
            let width = style.px(680).min(work.right - work.left);
            let height = style.px(510).min(work.bottom - work.top);
            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_CONTROLPARENT,
                CLASS,
                w!("剪贴板历史"),
                WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
                work.left + (work.right - work.left - width) / 2,
                work.top + (work.bottom - work.top - height) / 2,
                width,
                height,
                Some(owner),
                None,
                Some(instance),
                None,
            )?;
            let mut window = Self {
                hwnd,
                search: HWND::default(),
                list: HWND::default(),
                indices: Vec::new(),
                loading: Arc::new(()),
                ui: Rc::new(Ui {
                    style: RefCell::new(style),
                    empty: Cell::new(None),
                }),
            };
            // The window is destroyed in Window::drop before releasing this allocation.
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, Rc::as_ptr(&window.ui) as isize);
            let create = |class, title, flags: u32, id: usize| {
                CreateWindowExW(
                    WINDOW_EX_STYLE::default(),
                    class,
                    title,
                    WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(flags),
                    0,
                    0,
                    0,
                    0,
                    Some(hwnd),
                    Some(HMENU(id as _)),
                    Some(instance),
                    None,
                )
            };
            window.search = create(w!("EDIT"), w!(""), ES_AUTOHSCROLL as u32, SEARCH)?;
            window.list = create(
                w!("LISTBOX"),
                w!(""),
                WS_VSCROLL.0
                    | (LBS_NOTIFY | LBS_OWNERDRAWFIXED | LBS_HASSTRINGS | LBS_NOINTEGRALHEIGHT)
                        as u32,
                LIST,
            )?;
            for (id, title) in [
                (COPY, w!("复制")),
                (PIN, w!("贴图")),
                (OCR, w!("文字识别")),
                (DELETE, w!("删除")),
                (CLEAR, w!("清空")),
                (CLOSE, w!("关闭")),
            ] {
                popup::track_button(create(w!("BUTTON"), title, BS_OWNERDRAW as u32, id)?);
            }
            window.ui.apply(hwnd)?;
            window.load_entries(owner, history)?;
            window.refresh(history)?;
            #[cfg(not(test))]
            {
                let _ = ShowWindow(hwnd, SW_SHOW);
                window.focus();
            }
            Ok(window)
        }
    }

    pub fn sync_theme(&self) {
        let scale = self.ui.style.borrow().scale;
        self.ui.restyle(self.hwnd, scale);
    }

    pub fn set_ocr(&self, enabled: bool) {
        unsafe {
            if let Ok(button) = GetDlgItem(Some(self.hwnd), OCR as i32) {
                let _ = ShowWindow(button, if enabled { SW_SHOW } else { SW_HIDE });
                let _ = self.ui.layout(self.hwnd);
            }
        }
    }

    pub fn focus(&self) {
        unsafe {
            let _ = SetForegroundWindow(self.hwnd);
            let _ = SetFocus(Some(self.search));
        }
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    fn load_entries(&self, owner: HWND, history: &History) -> Result<()> {
        let pending: Vec<_> = history
            .entries
            .iter()
            .filter(|entry| entry.summary.get().is_none())
            .map(Arc::downgrade)
            .collect();
        if pending.is_empty() {
            return Ok(());
        }
        let window = Arc::downgrade(&self.loading);
        let owner = owner.0 as isize;
        let id = self.hwnd.0 as isize;
        std::thread::Builder::new()
            .name("clipboard-index".into())
            .spawn(move || {
                let mut last = std::time::Instant::now();
                let notify = || unsafe {
                    let _ = PostMessageW(
                        Some(HWND(owner as _)),
                        WM_HISTORY_COMMAND,
                        WPARAM(LOADED),
                        LPARAM(id),
                    );
                };
                for entry in pending {
                    if window.upgrade().is_none() {
                        return;
                    }
                    if let Some(entry) = entry.upgrade() {
                        entry.load_summary();
                    }
                    if last.elapsed().as_millis() >= 150 {
                        notify();
                        last = std::time::Instant::now();
                    }
                }
                notify();
            })?;
        Ok(())
    }

    pub fn refresh(&mut self, history: &History) -> Result<()> {
        self.populate(history, None)
    }

    pub fn loaded(&mut self, history: &History) -> Result<()> {
        self.populate(history, self.selected())
    }

    fn populate(&mut self, history: &History, selected: Option<usize>) -> Result<()> {
        unsafe {
            let len = GetWindowTextLengthW(self.search).max(0) as usize;
            let mut buffer = vec![0; len + 1];
            let len = GetWindowTextW(self.search, &mut buffer).max(0) as usize;
            let query = String::from_utf16_lossy(&buffer[..len])
                .trim()
                .to_lowercase();
            let top = SendMessageW(self.list, LB_GETTOPINDEX, None, None);
            self.indices.clear();
            SendMessageW(self.list, WM_SETREDRAW, None, None);
            SendMessageW(self.list, LB_RESETCONTENT, None, None);
            for (index, entry) in history.entries.iter().enumerate() {
                let Some(label) = entry.matching_label(&query) else {
                    continue;
                };
                let label: Vec<_> = label.encode_utf16().chain(Some(0)).collect();
                let inserted = SendMessageW(
                    self.list,
                    LB_ADDSTRING,
                    None,
                    Some(LPARAM(label.as_ptr() as isize)),
                );
                if inserted.0 >= 0 {
                    self.indices.push(index);
                }
            }
            if !self.indices.is_empty() {
                let row = selected.and_then(|index| self.indices.iter().position(|&i| i == index));
                SendMessageW(
                    self.list,
                    LB_SETCURSEL,
                    Some(WPARAM(row.unwrap_or(0))),
                    None,
                );
                if row.is_some() && top.0 > 0 {
                    SendMessageW(
                        self.list,
                        LB_SETTOPINDEX,
                        Some(WPARAM(top.0 as usize)),
                        None,
                    );
                }
            }
            SendMessageW(self.list, WM_SETREDRAW, Some(WPARAM(1)), None);
            self.ui.empty.set(
                self.indices.is_empty().then_some(
                    if history
                        .entries
                        .iter()
                        .any(|entry| entry.summary.get().is_none())
                    {
                        "正在加载剪贴板记录…"
                    } else if query.is_empty() {
                        "暂无剪贴板记录"
                    } else {
                        "没有找到匹配的记录"
                    },
                ),
            );
            let _ = ShowWindow(
                self.list,
                if self.indices.is_empty() {
                    SW_HIDE
                } else {
                    SW_SHOWNA
                },
            );
            let _ = InvalidateRect(Some(self.list), None, true);
            let _ = InvalidateRect(Some(self.hwnd), None, false);
            self.update_actions(history);
            Ok(())
        }
    }

    pub fn update_actions(&self, history: &History) {
        let content = self
            .selected()
            .and_then(|index| history.entries.get(index))
            .and_then(|entry| entry.summary.get()?.as_ref());
        let image = content.is_some_and(|summary| summary.image);
        for (id, enabled) in [
            (COPY, content.is_some()),
            (DELETE, content.is_some()),
            (PIN, image),
            (OCR, image),
            (CLEAR, !history.entries.is_empty()),
        ] {
            unsafe {
                if let Ok(button) = GetDlgItem(Some(self.hwnd), id as i32) {
                    let _ = EnableWindow(button, enabled);
                }
            }
        }
    }

    pub fn selected(&self) -> Option<usize> {
        let index = unsafe { SendMessageW(self.list, LB_GETCURSEL, None, None).0 };
        self.indices.get(index as usize).copied()
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

impl Ui {
    fn restyle(&self, hwnd: HWND, scale: f32) {
        let light = popup::light();
        if self.style.borrow().theme.light == light && self.style.borrow().scale == scale {
            return;
        }
        if let Ok(next) = Style::new(scale, light) {
            let old = self.style.replace(next);
            let _ = self.apply(hwnd);
            drop(old);
        }
    }

    fn apply(&self, hwnd: HWND) -> Result<()> {
        let style = self.style.borrow();
        popup::frame(hwnd, style.theme);
        unsafe {
            for id in SEARCH..=LIST {
                let child = GetDlgItem(Some(hwnd), id as i32)?;
                popup::control_theme(child, style.theme.light);
                SendMessageW(
                    child,
                    WM_SETFONT,
                    Some(WPARAM(style.body_font().0 as usize)),
                    Some(LPARAM(1)),
                );
                if id == LIST {
                    SendMessageW(
                        child,
                        LB_SETITEMHEIGHT,
                        None,
                        Some(LPARAM(style.px(ROW) as isize)),
                    );
                }
            }
            self.layout(hwnd)?;
            let _ = RedrawWindow(
                Some(hwnd),
                None,
                None,
                RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN,
            );
        }
        Ok(())
    }

    fn layout(&self, hwnd: HWND) -> Result<()> {
        let style = self.style.borrow();
        let px = |v| style.px(v);
        unsafe {
            let mut r = RECT::default();
            GetClientRect(hwnd, &mut r)?;
            let (w, h) = (r.right, r.bottom);
            if let Ok(search) = GetDlgItem(Some(hwnd), SEARCH as i32) {
                MoveWindow(search, px(98), px(28), w - px(132), px(22), true)?;
            }
            if let Ok(list) = GetDlgItem(Some(hwnd), LIST as i32) {
                MoveWindow(list, px(24), px(78), w - px(48), h - px(156), true)?;
            }
            let ocr = GetDlgItem(Some(hwnd), OCR as i32)
                .is_ok_and(|b| GetWindowLongW(b, GWL_STYLE) as u32 & WS_VISIBLE.0 != 0);
            let count = if ocr { 6 } else { 5 };
            let mut column = 0;
            let x = |n| px(18) + n * (w - px(28)) / count;
            for id in COPY..=CLOSE {
                if !ocr && id == OCR {
                    continue;
                }
                if let Ok(button) = GetDlgItem(Some(hwnd), id as i32) {
                    MoveWindow(
                        button,
                        x(column),
                        h - px(54),
                        x(column + 1) - x(column) - px(8),
                        px(36),
                        true,
                    )?;
                    column += 1;
                }
            }
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
        Ok(())
    }

    fn paint(&self, hwnd: HWND, dc: HDC) {
        let mut r = RECT::default();
        if unsafe { GetClientRect(hwnd, &mut r) }.is_err() {
            return;
        }
        let style = self.style.borrow();
        let t = style.theme;
        let c = style.draw(dc);
        let w = (r.right as f32 / style.scale).round() as i32;
        let h = (r.bottom as f32 / style.scale).round() as i32;
        c.fill([0, 0, w + 1, h + 1], 0, t.bg);
        c.fill([18, 16, w - 36, 42], 10, t.hover);
        c.text("\u{e721}", Font::Icon, [28, 16, 22, 42], DT_CENTER, t.muted);
        c.text("搜索", Font::Body, [56, 16, 36, 42], DT_LEFT, t.muted);
        c.fill([18, 72, w - 36, h - 144], 12, t.line);
        c.fill([19, 73, w - 38, h - 146], 11, t.bg);
        if let Some(label) = self.empty.get() {
            c.text(
                label,
                Font::Body,
                [24, 78, w - 48, h - 156],
                DT_CENTER,
                t.muted,
            );
        }
    }

    fn draw_item(&self, item: &DRAWITEMSTRUCT) {
        let style = self.style.borrow();
        if item.CtlType != ODT_LISTBOX {
            style.button(
                item,
                match item.CtlID as usize {
                    COPY => Button::Primary,
                    DELETE | CLEAR => Button::Delete,
                    _ => Button::Normal,
                },
            );
            return;
        }
        if item.itemID == u32::MAX {
            return;
        }
        let index = Some(WPARAM(item.itemID as usize));
        let capacity = unsafe { SendMessageW(item.hwndItem, LB_GETTEXTLEN, index, None).0 };
        if capacity < 0 {
            return;
        }
        let mut label = vec![0u16; capacity as usize + 1];
        let len = unsafe {
            SendMessageW(
                item.hwndItem,
                LB_GETTEXT,
                index,
                Some(LPARAM(label.as_mut_ptr() as isize)),
            )
            .0
        };
        if len < 0 {
            return;
        }
        let label = String::from_utf16_lossy(&label[..len as usize]);
        let (kind, detail) = label.split_once("  ").unwrap_or(("", &label));
        let t = style.theme;
        let r = item.rcItem;
        let w = ((r.right - r.left) as f32 / style.scale).round() as i32;
        let c = style.draw(item.hDC);
        unsafe {
            let _ = OffsetViewportOrgEx(item.hDC, r.left, r.top, None);
        }
        let selected = item.itemState.0 & ODS_SELECTED.0 != 0;
        let focus =
            item.itemState.0 & ODS_FOCUS.0 != 0 && item.itemState.0 & ODS_NOFOCUSRECT.0 == 0;
        c.fill([0, 0, w + 1, ROW], 0, t.bg);
        if focus {
            c.fill([0, 2, w, ROW - 4], 9, t.accent);
        }
        let bg = if selected { t.tint } else { t.bg };
        c.fill([1, 3, w - 2, ROW - 6], 8, bg);
        c.fill([12, 10, 48, 26], 7, if selected { t.bg } else { t.hover });
        c.text(
            kind,
            Font::Small,
            [12, 10, 48, 26],
            DT_CENTER,
            if selected { t.accent } else { t.muted },
        );
        c.text(detail, Font::Body, [74, 0, w - 90, ROW], DT_LEFT, t.text);
    }
}

unsafe extern "system" fn window_proc(hwnd: HWND, message: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        let Some(ui) = (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Ui).as_ref() else {
            return DefWindowProcW(hwnd, message, wp, lp);
        };
        match message {
            WM_NCDESTROY => {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                return DefWindowProcW(hwnd, message, wp, lp);
            }
            WM_GETMINMAXINFO => {
                let min = &mut *(lp.0 as *mut MINMAXINFO);
                let style = ui.style.borrow();
                min.ptMinTrackSize = POINT {
                    x: style.px(560),
                    y: style.px(320),
                };
            }
            WM_DPICHANGED => {
                ui.restyle(hwnd, (wp.0 & 0xffff) as f32 / 96.);
                let r = *(lp.0 as *const RECT);
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            WM_SIZE => {
                if wp.0 != SIZE_MINIMIZED as usize {
                    let _ = ui.layout(hwnd);
                }
            }
            WM_ERASEBKGND => return LRESULT(1),
            WM_MEASUREITEM => {
                (*(lp.0 as *mut MEASUREITEMSTRUCT)).itemHeight = ui.style.borrow().px(ROW) as u32;
                return LRESULT(1);
            }
            WM_DRAWITEM => {
                ui.draw_item(&*(lp.0 as *const DRAWITEMSTRUCT));
                return LRESULT(1);
            }
            WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX => {
                let t = ui.style.borrow().theme;
                return LRESULT(popup::control_color(
                    HDC(wp.0 as _),
                    t.text,
                    if message == WM_CTLCOLOREDIT {
                        t.hover
                    } else {
                        t.bg
                    },
                ));
            }
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &mut ps);
                ui.paint(hwnd, dc);
                let _ = EndPaint(hwnd, &ps);
            }
            WM_PRINTCLIENT => ui.paint(hwnd, HDC(wp.0 as _)),
            WM_COMMAND | WM_CLOSE => return command(hwnd, message, wp, lp),
            _ => return DefWindowProcW(hwnd, message, wp, lp),
        }
        LRESULT(0)
    }
}

unsafe fn command(hwnd: HWND, message: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        let id = wp.0 & 0xffff;
        let notification = (wp.0 >> 16) as u32;
        let command = match message {
            WM_CLOSE => CLOSE,
            WM_COMMAND if lp.0 == 0 && id == IDCANCEL.0 as usize => CLOSE,
            WM_COMMAND if id == SEARCH && notification == EN_CHANGE => SEARCH,
            WM_COMMAND if id == LIST && notification == LBN_SELCHANGE => SELECT,
            WM_COMMAND if id == LIST && notification == LBN_DBLCLK => COPY,
            WM_COMMAND if (COPY..=CLOSE).contains(&id) => id,
            _ => return DefWindowProcW(hwnd, message, wp, lp),
        };
        if let Ok(owner) = GetWindow(hwnd, GW_OWNER) {
            let _ = PostMessageW(
                Some(owner),
                WM_HISTORY_COMMAND,
                WPARAM(command),
                LPARAM(hwnd.0 as isize),
            );
        }
        LRESULT(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires a Windows desktop"]
    fn actions_follow_selected_content() -> Result<()> {
        use windows::Win32::{
            System::LibraryLoader::GetModuleHandleW, UI::Input::KeyboardAndMouse::IsWindowEnabled,
        };
        let mut history = History {
            directory: PathBuf::new(),
            sequence: 0,
            entries: [
                Content::Text("截图已保存，可在历史记录中查看。".into()),
                Content::Image(vec![0; 146944]),
                Content::Files(vec!["界面设计.png".into(), "项目说明.txt".into()]),
            ]
            .into_iter()
            .map(|content| {
                Arc::new(Entry {
                    path: PathBuf::new(),
                    stamp: UNIX_EPOCH,
                    size: 0,
                    summary: OnceLock::from(Some(Summary::new(content, String::new(), 0))),
                })
            })
            .collect(),
        };
        unsafe {
            let instance = HINSTANCE(GetModuleHandleW(None)?.0);
            Window::register(instance)?;
            let mut window = Window::show(instance, HWND::default(), &history)?;
            let hwnd = window.hwnd;
            let enabled =
                |id: usize| IsWindowEnabled(GetDlgItem(Some(hwnd), id as i32).unwrap()).as_bool();
            for i in 0..3 {
                SendMessageW(window.list, LB_SETCURSEL, Some(WPARAM(i)), None);
                window.update_actions(&history);
                window.loaded(&history)?;
                assert_eq!(window.selected(), Some(i));
                assert_eq!(enabled(PIN), i == 1);
                assert_eq!(enabled(OCR), i == 1);
                assert!(enabled(COPY) && enabled(DELETE) && enabled(CLEAR));
            }
            for (mode, name) in [
                (crate::settings::Appearance::Light, "clipboard-light.png"),
                (crate::settings::Appearance::Dark, "clipboard-dark.png"),
            ] {
                popup::set_appearance(mode);
                window.sync_theme();
                SendMessageW(window.list, LB_SETCURSEL, Some(WPARAM(1)), None);
                window.update_actions(&history);
                popup::preview(&popup::client_preview(hwnd)?, name);
            }
            SetWindowTextW(window.search, w!("项目说明"))?;
            window.refresh(&history)?;
            assert_eq!(window.selected(), Some(2));
            assert!(!enabled(PIN) && !enabled(OCR));
            window.set_ocr(false);
            SetWindowTextW(window.search, w!(""))?;
            history.entries.clear();
            window.refresh(&history)?;
            popup::preview(&popup::client_preview(hwnd)?, "clipboard-empty.png");
            assert!(
                !enabled(COPY)
                    && !enabled(DELETE)
                    && !enabled(CLEAR)
                    && !enabled(PIN)
                    && !enabled(OCR)
            );

            // Load an encrypted record through the real background worker and owner message.
            let dir = tempfile::tempdir()?;
            let settings = Settings::default();
            let mut stored = History::at(dir.path().to_owned(), &settings)?;
            stored.insert(Content::Text("synthetic".into()), &settings)?;
            let reopened = History::at(dir.path().to_owned(), &settings)?;
            let mut lazy = Window::show(instance, hwnd, &reopened)?;
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            loop {
                let mut msg = MSG::default();
                if PeekMessageW(
                    &mut msg,
                    Some(hwnd),
                    WM_HISTORY_COMMAND,
                    WM_HISTORY_COMMAND,
                    PM_REMOVE,
                )
                .as_bool()
                    && msg.wParam.0 == LOADED
                    && msg.lParam.0 == lazy.hwnd.0 as isize
                {
                    lazy.loaded(&reopened)?;
                    break;
                }
                assert!(std::time::Instant::now() < deadline);
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            assert_eq!(lazy.selected(), Some(0));
        }
        Ok(())
    }
}
