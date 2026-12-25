use crate::{
    extensions::{self, Entry, entries, matches},
    output::Format,
};
use crate::{
    icon,
    pin::Surface,
    popup::{
        Theme,
        menu::{self, Item},
    },
    settings::{Appearance, HOTKEY_COUNT, OcrEngine, Settings},
    startup, updates,
};
use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    sync::mpsc::{Receiver, channel},
};
use windows::{
    Win32::{
        Foundation::{E_FAIL, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM},
        Graphics::Gdi::*,
        UI::{
            Controls::{
                DRAWITEMSTRUCT, EM_GETMODIFY, EM_SETLIMITTEXT, EM_SETMODIFY, ODS_FOCUS,
                ODS_NOFOCUSRECT,
            },
            HiDpi::{AdjustWindowRectExForDpi, GetDpiForMonitor, MDT_EFFECTIVE_DPI},
            Input::KeyboardAndMouse::*,
            Shell::{DefSubclassProc, SetWindowSubclass},
            WindowsAndMessaging::*,
        },
    },
    core::{Error, PCWSTR, Result, w},
};

mod changelog;
mod editor;
mod paint;
mod reorder;
mod shortcuts;
mod tips;
use crate::plugins::configuration::{
    self, Action as ConfigAction, ChoiceDisplay, Editor, Kind, MAX_FIELDS, Values,
};
use crate::plugins::{Category, DownloadPrompt};
use editor::*;
use reorder::{Drag, GRIP, WM_GRIP};
use tips::{Tip, Tips};

pub const WM_SETTINGS_REQUEST: u32 = WM_APP + 8;
const WM_UPDATE_READY: u32 = WM_APP + 25;
const CLASS: PCWSTR = w!("StSettings");
const NAV: usize = 100;
const DIRECTORY: usize = 110;
const BROWSE: usize = 111;
const FORMAT: usize = 112;
const RESTORE: usize = 115;
const RESTART_ADMIN: usize = 116;
const ALWAYS_ADMIN: usize = 117;
const AUTO_START: usize = 118;
const RECORD: usize = 180;
const DEFAULT_KEY: usize = RECORD + HOTKEY_COUNT;
const CLEAR_KEY: usize = DEFAULT_KEY + HOTKEY_COUNT;
const HISTORY: usize = 130;
const LIMIT: usize = 131;
const DAYS: usize = 132;
const CAPACITY: usize = 133;
const CLEAR_HISTORY: usize = 134;
const CLIPBOARD: usize = 135;
const DEFAULTS: usize = 140;
const APPEARANCE: usize = 150;
const EDITS: [usize; 5] = [DIRECTORY, LIMIT, DAYS, CAPACITY, SEARCH];
const SEARCH: usize = 10;
const TAB: usize = 20;
const TOGGLE: usize = 30;
const PIN: usize = 40;
const RESET: usize = 50;
const RELOAD_LOCAL: usize = 52;
const PREVIOUS: usize = 53;
const NEXT: usize = 54;
const CHECK_APP: usize = 55;
const CHANGELOG: usize = 56;
const REPOSITORY: usize = 57;
const DOWNLOAD_APP: usize = 58;
const OCR_ENGINE: usize = 170;
const ENGINES_PER_PAGE: usize = 3;
const OCR_SETTINGS: usize = 163;
const OCR_WINDOWS: usize = 161;
const OCR_FALLBACK: usize = 162;
const PROMPT_CANCEL: usize = 164;
const PROMPT_ACCEPT: usize = 165;
const PROMPT_CLOSE: usize = 166;
const UPDATE_ALL: usize = 167;
const AUTO_UPDATE: usize = 168;
const REFRESH_CATALOG: usize = 169;
const EXTENSION_KEYS: usize = 60;
const EXTENSIONS_MORE: usize = 59;
const MENU_IMPORT: usize = 1;
const MENU_GUIDE: usize = 2;
const MENU_FOLDER: usize = 3;
const GUIDE_URL: &str = "https://github.com/wannong719-ui/st-plugins/tree/main/docs/v3";
const UPDATES_PER_PAGE: usize = 7;
const PLUGIN: usize = 200;
const PER_PAGE: usize = 7;
const TABS: [&str; 4] = ["全部扩展", "已启用", "已停用", "待下载"];
const WIDTH: i32 = 848;
const HEIGHT: i32 = 600;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Page {
    General,
    Keys,
    History,
    Extensions,
    Ocr,
    About,
}
const PAGES: [Page; 6] = [
    Page::General,
    Page::Keys,
    Page::History,
    Page::Extensions,
    Page::Ocr,
    Page::About,
];

#[derive(Debug, PartialEq)]
pub enum Request {
    Close,
    ClearHistory,
    RefreshCatalog,
    ImportLocal,
    AutoUpdate(Category),
    UpdateAll(Category),
    UpdatesConfirmed(Vec<DownloadPrompt>),
    Plugin(crate::plugins::Command),
    DownloadConfirmed(Box<DownloadPrompt>),
    PluginImage(String),
    ExtractImage(String),
    PluginSettings(String),
    CheckPlugin(ConfigAction),
    PluginToggle(String, bool),
    ToolbarOrder(Vec<String>),
    Toggle(usize),
    Pin(usize),
    Directory(String),
    Format(Format),
    Appearance(Appearance),
    Engine(OcrEngine),
    Fallback,
    Restore,
    RestartAdmin,
    RestartForUpdate,
    UpdateNotice(&'static str),
    AlwaysAdmin,
    AutoStart(bool),
    History,
    Limit(usize, String),
    Hotkey(usize, String),
    Binding {
        id: String,
        global: bool,
        value: String,
        replace: Option<String>,
    },
    Translator(String),
    Automatic(String, i8),
    Defaults,
}

impl Request {
    // Each queued edit applies to the latest saved settings, including edits made on another page.
    pub fn update(self, settings: &mut Settings) -> Result<()> {
        let check_keys = matches!(
            self,
            Self::Hotkey(..) | Self::Toggle(4 | 3) | Self::Defaults
        );
        match self {
            Self::Binding {
                id,
                global,
                value,
                replace,
            } => {
                if let Some(old) = replace {
                    settings.bind(&old, global, String::new());
                }
                settings.bind(&id, global, value);
            }
            Self::Translator(id) => settings.translator = Some(id),
            Self::Automatic(id, step) => {
                if let Some(n) = settings.automatic.iter().position(|x| *x == id) {
                    if step == 0 {
                        settings.automatic.remove(n);
                    } else {
                        let target = n
                            .saturating_add_signed(step as isize)
                            .min(settings.automatic.len() - 1);
                        settings.automatic.swap(n, target);
                    }
                } else if step == 0 {
                    settings.automatic.push(id);
                }
            }
            Self::ToolbarOrder(order) => settings.toolbar_order = order,
            Self::PluginToggle(id, pin) => {
                let tool = settings.plugins.entry(id).or_default();
                if pin {
                    tool.pinned = !tool.pinned;
                } else {
                    tool.enabled = !tool.enabled;
                }
            }
            Self::ImportLocal
            | Self::RefreshCatalog
            | Self::UpdateAll(_)
            | Self::UpdatesConfirmed(_)
            | Self::Plugin(_)
            | Self::DownloadConfirmed(_)
            | Self::PluginImage(_)
            | Self::ExtractImage(_)
            | Self::PluginSettings(_)
            | Self::CheckPlugin(_) => unreachable!(),
            Self::Toggle(id) => {
                extensions::change(settings, id, false);
            }
            Self::Pin(id) => {
                extensions::change(settings, id, true);
            }
            Self::Format(value) => settings.format = value,
            Self::Appearance(value) => settings.appearance = value,
            Self::Engine(value) => {
                if let Some(id) = value.id() {
                    settings.plugins.entry(id.into()).or_default().enabled = true;
                }
                settings.ocr_engine = value;
            }
            Self::Fallback => settings.ocr_fallback = !settings.ocr_fallback,
            Self::Directory(path) => settings.save_directory = path,
            Self::Restore => settings.restore_pins = !settings.restore_pins,
            Self::AlwaysAdmin => settings.run_as_admin = !settings.run_as_admin,
            Self::AutoUpdate(category) => settings.plugin_updates.toggle(category),
            Self::History => settings.history_enabled = !settings.history_enabled,
            Self::Hotkey(i, key) => match i {
                0 => settings.capture_hotkey = key,
                1 => settings.pin_hotkey = key,
                crate::HISTORY_INDEX => settings.history_hotkey = key,
                crate::SELECTION_INDEX => settings.selection_hotkey = key,
                _ => unreachable!(),
            },
            Self::Defaults => {
                // Reset built-in tools without re-enabling external programs.
                *settings = Settings {
                    plugins: std::mem::take(&mut settings.plugins),
                    ..Settings::default()
                };
            }
            Self::Limit(id, text) => {
                let value = text.parse::<u64>().unwrap_or(0);
                match id {
                    LIMIT if (1..=500).contains(&value) => settings.history_limit = value as usize,
                    DAYS if (1..=3650).contains(&value) => settings.history_days = value,
                    CAPACITY if (1..=16384).contains(&value) => settings.history_max_mb = value,
                    _ => {
                        return Err(Error::new(
                            E_FAIL,
                            match id {
                                LIMIT => "最大条数应为 1–500 的整数",
                                DAYS => "保留天数应为 1–3650 的整数",
                                _ => "最大容量应为 1–16384 MB 的整数",
                            },
                        ));
                    }
                }
            }
            Self::Close
            | Self::ClearHistory
            | Self::RestartForUpdate
            | Self::UpdateNotice(_)
            | Self::RestartAdmin
            | Self::AutoStart(_) => {
                unreachable!()
            }
        }
        settings.validate()?;
        if !check_keys {
            return Ok(());
        }
        for key in settings.hotkeys()?.into_iter().flatten() {
            if key.modifiers == crate::channel::extension_modifiers()
                && key.key == u32::from(b'V')
                && settings.clipboard_history
            {
                return Err(Error::new(
                    E_FAIL,
                    "快捷键与已启用的扩展冲突，请先更改快捷键。",
                ));
            }
        }
        Ok(())
    }
}

fn folder(hwnd: HWND, current: &str) -> Result<Option<String>> {
    use windows::Win32::{
        System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree},
        UI::Shell::*,
    };
    unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
        dialog.SetOptions(
            dialog.GetOptions()?
                | FOS_PICKFOLDERS
                | FOS_FORCEFILESYSTEM
                | FOS_PATHMUSTEXIST
                | FOS_DONTADDTORECENT,
        )?;
        dialog.SetTitle(w!("选择截图保存目录"))?;
        if !current.is_empty() {
            let path: Vec<_> = current.encode_utf16().chain(Some(0)).collect();
            let item: Result<IShellItem> = SHCreateItemFromParsingName(PCWSTR(path.as_ptr()), None);
            if let Ok(item) = item {
                let _ = dialog.SetFolder(&item);
            }
        }
        if let Err(err) = dialog.Show(Some(hwnd)) {
            if err.code() == windows::Win32::Foundation::ERROR_CANCELLED.to_hresult() {
                return Ok(None);
            }
            return Err(err);
        }
        let raw = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
        let path = raw.to_string();
        CoTaskMemFree(Some(raw.as_ptr().cast()));
        Ok(Some(path.map_err(super::win_error)?))
    }
}

fn hotkey_name(key: u32, mods: HOT_KEY_MODIFIERS) -> Option<String> {
    let mut text = String::new();
    for (flag, label) in [
        (MOD_CONTROL, "Ctrl+"),
        (MOD_ALT, "Alt+"),
        (MOD_SHIFT, "Shift+"),
        (MOD_WIN, "Win+"),
    ] {
        if mods.contains(flag) {
            text.push_str(label)
        }
    }
    if (VK_F1.0 as u32..=VK_F24.0 as u32).contains(&key) {
        text.push_str(&format!("F{}", key - VK_F1.0 as u32 + 1));
    } else if !text.is_empty() && matches!(key,0x30..=0x39|0x41..=0x5a) {
        text.push(key as u8 as char)
    } else {
        return None;
    }
    Some(text)
}

const STYLE: WINDOW_STYLE =
    WINDOW_STYLE(WS_CAPTION.0 | WS_SYSMENU.0 | WS_MINIMIZEBOX.0 | WS_CLIPCHILDREN.0);

enum PluginPrompt {
    Updates(Vec<DownloadPrompt>, usize),
    Download(Box<DownloadPrompt>),
    Remove(Box<crate::plugins::Row>),
}

impl PluginPrompt {
    fn id(&self) -> &str {
        match self {
            Self::Updates(..) => "",
            Self::Download(p) => &p.id,
            Self::Remove(p) => &p.id,
        }
    }
}

fn plugin_menu(p: &crate::plugins::Row, dev: bool) -> Vec<Item> {
    let mut items = Vec::new();
    if p.tool.enabled
        && p.local.as_ref().is_none_or(|input| input.file)
        && p.profile.category == Category::Extension
        && p.profile.capability != crate::plugins::Capability::Interactive
    {
        items.push(Item::new(1, "\u{eb9f}", "从图片运行…"));
        if let Some(tools) = crate::plugins::image_tools(p.profile.capability) {
            items.push(Item::new(5, "\u{e721}", tools.menu));
        }
    }
    if !dev {
        if p.update {
            items.push(Item::new(2, "\u{e896}", "下载更新"));
        }
        if p.rollback {
            items.push(Item::new(3, "\u{e81c}", "切换到备份版本"));
        }
        if !items.is_empty() {
            items.push(Item::separator());
        }
        items.push(Item::new(4, "\u{e74d}", "卸载…").danger());
    }
    items
}

#[derive(Clone)]
pub enum PluginActivity {
    Background,
    Row(String, &'static str),
}

impl PluginActivity {
    fn label_for(&self, id: &str) -> Option<&'static str> {
        match self {
            Self::Row(target, label) if target == id => Some(label),
            _ => None,
        }
    }
}

struct State {
    hwnd: HWND,
    owner: HWND,
    instance: HINSTANCE,
    controls: Vec<(usize, HWND)>,
    choice_controls: RefCell<Vec<(usize, HWND)>>,
    page: Cell<Page>,
    changelog: Cell<Option<changelog::Scroll>>,
    pointer_at_tab: Cell<Option<POINT>>,
    hovered: Cell<Option<usize>>,
    tips: RefCell<Tips>,
    elevated: bool,
    plugin_access_error: Option<&'static str>,
    startup: Cell<Option<startup::Status>>,
    usage: Cell<Option<(usize, u64)>>,
    recording: Cell<Option<usize>>,
    binding: RefCell<Option<(String, bool)>>,
    settings: RefCell<Settings>,
    theme: Cell<Theme>,
    font: Cell<HFONT>,
    items: RefCell<Vec<Entry>>,
    drag: Cell<Option<Drag>>,

    filter: Cell<i32>,
    plugin_page: Cell<usize>,
    focus_engine: Cell<Option<usize>>,
    engines: RefCell<Vec<crate::plugins::Row>>,
    plugin_rows: RefCell<Vec<Option<crate::plugins::Row>>>,
    plugin_status: RefCell<String>,
    catalog_checking: Cell<bool>,
    catalog_fresh: Cell<bool>,
    update_progress: Cell<Option<(Category, usize, usize)>>,
    plugin_activity: RefCell<Option<PluginActivity>>,
    prompt: RefCell<Option<PluginPrompt>>,
    editor_load: Cell<EditorLoad>,
    above_capture: Cell<bool>,
    editor: RefCell<Option<Editor>>,
    feedback: RefCell<Option<String>>,
    update: RefCell<updates::Status>,
    update_pending: RefCell<Option<Receiver<updates::Status>>>,
    requests: RefCell<VecDeque<Request>>,
    canvas: RefCell<Option<paint::Canvas>>,
    surface: RefCell<Option<Surface>>,
}

pub struct Window(Box<State>);

fn frame(area: RECT, dpi: u32) -> Result<RECT> {
    let mut chrome = RECT::default();
    unsafe { AdjustWindowRectExForDpi(&mut chrome, STYLE, false, WS_EX_CONTROLPARENT, dpi)? };
    let w = chrome.right - chrome.left;
    let h = chrome.bottom - chrome.top;
    let scale = (dpi as f32 / 96.0)
        .min((area.right - area.left - w - 16) as f32 / WIDTH as f32)
        .min((area.bottom - area.top - h - 16) as f32 / HEIGHT as f32);
    let width = (WIDTH as f32 * scale).round() as i32 + w;
    let height = (HEIGHT as f32 * scale).round() as i32 + h;
    let left = (area.left + area.right - width) / 2;
    let top = (area.top + area.bottom - height) / 2;
    Ok(RECT {
        left,
        top,
        right: left + width,
        bottom: top + height,
    })
}

impl Window {
    pub fn register(instance: HINSTANCE) -> Result<()> {
        unsafe {
            let class = WNDCLASSW {
                hInstance: instance,
                lpszClassName: CLASS,
                lpfnWndProc: Some(proc),
                hIcon: icon::application(instance)?,
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                ..Default::default()
            };
            if RegisterClassW(&class) == 0 {
                return Err(Error::from_thread());
            }
        }
        Ok(())
    }

    pub fn new(
        instance: HINSTANCE,
        owner: HWND,
        plugin_access_error: Option<&'static str>,
    ) -> Result<Self> {
        Self::new_with_role(
            instance,
            owner,
            crate::admin::elevated(),
            plugin_access_error,
        )
    }

    fn new_with_role(
        instance: HINSTANCE,
        owner: HWND,
        elevated: bool,
        plugin_access_error: Option<&'static str>,
    ) -> Result<Self> {
        unsafe {
            let mut cursor = POINT::default();
            GetCursorPos(&mut cursor)?;
            let monitor = MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST);
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            GetMonitorInfoW(monitor, &mut info).ok()?;
            let (mut dpi, mut dy) = (96, 96);
            GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut dy)?;
            let r = frame(info.rcWork, dpi)?;
            let hwnd = CreateWindowExW(
                WS_EX_CONTROLPARENT,
                CLASS,
                crate::channel::ID.settings,
                STYLE,
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
                // The tray host is hidden. Keep this window independent so it can
                // be restored from the taskbar and selected with Alt+Tab.
                None,
                None,
                Some(instance),
                None,
            )?;
            crate::popup::frame(hwnd, Theme::new(true));
            let mut window = Self(Box::new(State {
                hwnd,
                owner,
                instance,
                controls: Vec::new(),
                choice_controls: RefCell::default(),
                page: Cell::new(Page::General),
                changelog: Cell::new(None),
                pointer_at_tab: Cell::default(),
                hovered: Cell::default(),
                tips: RefCell::new(Tips::default()),
                elevated,
                plugin_access_error,
                startup: Cell::default(),
                usage: Cell::new(None),
                recording: Cell::new(None),
                binding: RefCell::default(),
                settings: RefCell::default(),
                theme: Cell::new(Theme::new(true)),
                font: Cell::default(),
                items: RefCell::default(),
                drag: Cell::default(),

                filter: Cell::new(0),
                plugin_page: Cell::new(0),
                focus_engine: Cell::new(None),
                engines: RefCell::default(),
                plugin_rows: RefCell::default(),
                plugin_status: RefCell::default(),
                catalog_checking: Cell::default(),
                catalog_fresh: Cell::default(),
                update_progress: Cell::default(),
                plugin_activity: RefCell::default(),
                prompt: RefCell::default(),
                editor_load: Cell::default(),
                above_capture: Cell::default(),
                editor: RefCell::default(),
                feedback: RefCell::default(),
                update: RefCell::default(),
                update_pending: RefCell::default(),
                requests: RefCell::default(),
                canvas: RefCell::default(),
                surface: RefCell::default(),
            }));
            let child = |class, style, id: usize| {
                CreateWindowExW(
                    WINDOW_EX_STYLE::default(),
                    class,
                    w!(""),
                    WS_CHILD | WS_TABSTOP | WINDOW_STYLE(style),
                    0,
                    0,
                    1,
                    1,
                    Some(hwnd),
                    Some(HMENU(id as _)),
                    Some(instance),
                    None,
                )
            };
            let mut ids: Vec<_> = (NAV..NAV + PAGES.len())
                .chain(APPEARANCE..APPEARANCE + Appearance::ALL.len())
                .chain(DIRECTORY..FORMAT + Format::ALL.len())
                .chain([AUTO_START, RESTORE, RESTART_ADMIN, ALWAYS_ADMIN])
                .chain(RECORD..CLEAR_KEY + HOTKEY_COUNT)
                .chain(HISTORY..=CLIPBOARD)
                .chain([OCR_WINDOWS, OCR_FALLBACK, OCR_SETTINGS])
                .chain(OCR_ENGINE..OCR_ENGINE + ENGINES_PER_PAGE)
                .chain(TAB..TAB + TABS.len())
                .chain([SEARCH])
                .collect();
            for item in entries(Default::default(), false) {
                if item.pinnable {
                    ids.push(PIN + item.id)
                }
                ids.push(TOGGLE + item.id);
            }
            ids.extend([
                RESET,
                EXTENSION_KEYS,
                DEFAULTS,
                PREVIOUS,
                NEXT,
                CHANGELOG,
                REPOSITORY,
                CHECK_APP,
                DOWNLOAD_APP,
            ]);
            if crate::plugins::development() {
                ids.push(RELOAD_LOCAL);
            } else {
                ids.extend([AUTO_UPDATE, UPDATE_ALL, REFRESH_CATALOG, EXTENSIONS_MORE]);
            }
            for i in 0..PER_PAGE {
                let base = PLUGIN + 3 * i;
                ids.extend([GRIP + i, CONFIGURE + i, base + 1, base, base + 2]);
            }
            ids.push(BACK);
            for i in 0..MAX_FIELDS {
                ids.extend([INPUT + i, FIELD + i]);
            }
            ids.extend([TEST, CANCEL, SAVE]);
            ids.extend([PROMPT_CANCEL, PROMPT_ACCEPT, PROMPT_CLOSE]);
            for id in ids {
                let hwnd = if is_edit(id) {
                    let numeric = matches!(id, LIMIT | DAYS | CAPACITY);
                    let edit = child(
                        w!("EDIT"),
                        (ES_AUTOHSCROLL | if numeric { ES_NUMBER | ES_CENTER } else { 0 }) as u32,
                        id,
                    )?;
                    crate::popup::controls::edit(edit)?;
                    if !numeric {
                        SetWindowSubclass(edit, Some(hint_proc), 1, 0).ok()?;
                    }
                    SendMessageW(
                        edit,
                        EM_SETLIMITTEXT,
                        Some(WPARAM(if is_input(id) {
                            4096
                        } else if id == DIRECTORY {
                            32767
                        } else if numeric {
                            9
                        } else {
                            255
                        })),
                        None,
                    );
                    edit
                } else {
                    let button = child(w!("BUTTON"), BS_OWNERDRAW as u32, id)?;
                    if (GRIP..GRIP + PER_PAGE).contains(&id) {
                        SetWindowSubclass(button, Some(reorder::grip_proc), id, 0).ok()?;
                    }
                    button
                };
                window.0.controls.push((id, hwnd));
            }
            // The box is stable until Drop clears GWLP_USERDATA on this same UI thread.
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, (&*window.0 as *const State) as isize);
            window.0.resize()?;
            Ok(window)
        }
    }

    pub fn hwnd(&self) -> HWND {
        self.0.hwnd
    }
    pub fn next_request(&self) -> Option<Request> {
        self.0.requests.borrow_mut().pop_front()
    }
    pub fn show(&self, page: Page) -> Result<()> {
        self.0.prompt.take();
        // Keep the initial tab stop without showing a keyboard focus cue.
        self.0.focus_cues(None);
        self.0.recording.set(None);
        self.0.discard_editor()?;
        self.0.navigate(page)?;
        unsafe {
            let hwnd = self.hwnd();
            if IsIconic(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            } else {
                SetWindowPos(
                    hwnd,
                    None,
                    0,
                    0,
                    0,
                    0,
                    SWP_SHOWWINDOW | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER,
                )?;
            }
            let _ = SetForegroundWindow(hwnd);
            let _ = SetFocus(Some(self.0.control(if page == Page::Extensions {
                SEARCH
            } else {
                NAV + page as usize
            })));
        }
        Ok(())
    }

    #[cfg(test)]
    fn sync(&self, s: &Settings, usage: Option<(usize, u64)>) -> Result<()> {
        self.sync_with_plugins(s, usage, vec![], "")
    }

    pub fn ready_to_install(&self) -> bool {
        matches!(*self.0.update.borrow(), updates::Status::Ready(_))
    }

    pub fn wait_to_install(&self, reason: &'static str) -> bool {
        if *self.0.update.borrow() == updates::Status::Ready(reason) {
            return false;
        }
        self.0.update.replace(updates::Status::Ready(reason));
        if self.0.page.get() == Page::About {
            let _ = self.0.refresh();
        }
        true
    }

    pub fn updating_app(&self) -> bool {
        matches!(
            *self.0.update.borrow(),
            updates::Status::Downloading(_) | updates::Status::Ready(_)
        )
    }

    pub fn update_failed(&self) {
        self.0
            .update
            .replace(updates::Status::Failed("安装未完成，请重试或手动安装"));
        let _ = self.0.refresh();
    }

    pub fn resume_update(&self) -> Result<()> {
        if self.0.elevated {
            self.0.update.replace(updates::Status::Failed(
                "无法切换到普通权限，请从普通用户桌面启动 ST 后更新",
            ));
            return self.0.refresh();
        }
        self.0.check_update(UpdateTask::Resume)
    }

    pub fn showing_extensions(&self) -> bool {
        self.0.page.get() == Page::Extensions
    }

    pub(crate) fn show_imported(&self, id: &str) {
        if self.showing_extensions() && !self.editing_plugin() {
            let index = self
                .0
                .engines
                .borrow()
                .iter()
                .position(|p| p.id.split('@').next() == Some(id));
            if let Some(i) = index {
                self.0.page.set(Page::Ocr);
                self.0.focus_engine.set(Some(i));
                let _ = self.0.refresh();
                return;
            }
            self.0.filter.set(0);
            self.0.plugin_page.set(0);
            unsafe {
                let _ = SetWindowTextW(self.0.control(SEARCH), &windows::core::HSTRING::from(id));
            }
        }
    }

    pub fn showing_plugins(&self) -> bool {
        matches!(self.0.page.get(), Page::Extensions | Page::Ocr)
    }

    pub fn update_category(&self) -> Option<Category> {
        self.0.update_category()
    }

    pub fn confirm_updates(&self, items: Vec<DownloadPrompt>) -> Result<()> {
        if items.is_empty() || Some(items[0].profile.category) != self.0.update_category() {
            return Ok(());
        }
        self.0.show_plugin_prompt(PluginPrompt::Updates(items, 0))
    }

    pub fn set_update_state(
        &self,
        checking: bool,
        fresh: bool,
        progress: Option<(Category, usize, usize)>,
    ) {
        self.0.catalog_checking.set(checking);
        self.0.catalog_fresh.set(fresh);
        self.0.update_progress.set(progress);
    }

    pub fn confirm_download(&self, prompt: DownloadPrompt) -> Result<()> {
        self.0
            .show_plugin_prompt(PluginPrompt::Download(Box::new(prompt)))
    }

    pub fn editing_plugin(&self) -> bool {
        self.0.editor.borrow().is_some() || self.0.prompt.borrow().is_some()
    }

    pub fn busy_for_setup(&self) -> bool {
        self.editing_plugin() || self.0.update_pending.borrow().is_some() || self.ready_to_install()
    }

    pub fn input_feedback(&self, text: Option<String>) {
        self.0.feedback.replace(text);
    }

    pub fn set_plugin_activity(&self, activity: Option<&PluginActivity>) {
        if activity.is_some() {
            self.0.feedback.take();
        } else if self.0.editor_load.take() != EditorLoad::Idle {
            unsafe {
                let _ = KillTimer(Some(self.hwnd()), EDITOR_TIMER);
            }
        }
        self.0.plugin_activity.replace(activity.cloned());
    }

    pub fn sync_with_plugins(
        &self,
        s: &Settings,
        usage: Option<(usize, u64)>,
        plugins: Vec<crate::plugins::Row>,
        status: &str,
    ) -> Result<()> {
        let theme = Theme::new(s.appearance.light());
        if self.0.theme.replace(theme) != theme {
            crate::popup::frame(self.hwnd(), theme);
        }
        self.0.startup.set(startup::status().ok());
        self.0.usage.set(usage);
        self.0.settings.replace(s.clone());
        let mut items = entries(s.extensions, s.clipboard_history);
        let (mut engines, plugins): (Vec<_>, _) = plugins
            .into_iter()
            .partition(|p| p.profile.category == Category::Ocr);
        // Keep the three sizes in the same positions across downloads and updates.
        engines.sort_by_key(|p| match p.id.as_str() {
            crate::plugins::PADDLE_TINY => (0, false, false),
            crate::plugins::PADDLE => (1, false, false),
            crate::plugins::PADDLE_MEDIUM => (2, false, false),
            _ => (3, !p.installed, !p.update),
        });
        self.0.engines.replace(engines);
        extensions::add_plugins(&mut items, plugins);
        extensions::sort_entries(&mut items, &s.toolbar_order);
        if self.0.drag.get().is_some_and(|d| !d.released)
            && !extensions::active_tools(&self.0.items.borrow())
                .eq(extensions::active_tools(&items))
        {
            self.0.stop_drag();
        }
        self.0.items.replace(items);
        self.0.plugin_status.replace(status.to_string());
        for (id, text) in [
            (DIRECTORY, s.save_directory.clone()),
            (LIMIT, s.history_limit.to_string()),
            (DAYS, s.history_days.to_string()),
            (CAPACITY, s.history_max_mb.to_string()),
        ] {
            let edit = self.0.control(id);
            unsafe {
                if SendMessageW(edit, EM_GETMODIFY, None, None).0 == 0 && control_text(edit) != text
                {
                    let buf: Vec<_> = text.encode_utf16().chain(Some(0)).collect();
                    SetWindowTextW(edit, PCWSTR(buf.as_ptr()))?;
                }
            }
        }
        self.0.refresh()
    }

    // Intercept before IsDialogMessageW. Already registered shortcuts arrive as WM_HOTKEY.
    pub fn handle_key(&self, msg: &MSG) -> bool {
        let state = &self.0;
        let result = state.key(msg);
        match result {
            Ok(handled) => handled,
            Err(err) => {
                crate::report_error(Some(self.hwnd()), "快捷键设置失败", &err);
                true
            }
        }
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        unsafe {
            SetWindowLongPtrW(self.hwnd(), GWLP_USERDATA, 0);
            let _ = DestroyWindow(self.hwnd());
            let font = self.0.font.get();
            if !font.is_invalid() {
                let _ = DeleteObject(font.into());
            }
        }
    }
}

enum UpdateTask {
    Check,
    Resume,
    Download(String, updates::Package),
}

impl State {
    fn update_category(&self) -> Option<Category> {
        if crate::plugins::development() || self.plugin_access_error.is_some() {
            return None;
        }
        match self.page.get() {
            Page::Extensions => Some(Category::Extension),
            Page::Ocr => Some(Category::Ocr),
            _ => None,
        }
    }

    fn update_count(&self, category: Category) -> usize {
        let available = |p: &&crate::plugins::Row| p.update;
        match category {
            Category::Extension => self
                .items
                .borrow()
                .iter()
                .filter_map(|i| i.plugin.as_ref())
                .filter(available)
                .count(),
            Category::Ocr => self.engines.borrow().iter().filter(available).count(),
        }
    }

    fn can_refresh_catalog(&self) -> bool {
        self.update_category().is_some()
            && !self.catalog_checking.get()
            && self.update_progress.get().is_none()
            && !self.plugin_busy()
    }

    fn plugin_busy(&self) -> bool {
        self.plugin_activity.borrow().is_some()
    }

    fn plugin_row_busy(&self, id: &str) -> bool {
        self.plugin_activity.borrow().as_ref().is_some_and(|a| {
            self.editor_load.get() != EditorLoad::Idle || a.label_for(id).is_some()
        })
    }

    fn show_plugin_prompt(&self, prompt: PluginPrompt) -> Result<()> {
        self.stop_drag();
        if !matches!(self.page.get(), Page::Extensions | Page::Ocr)
            || self.plugin_busy()
            || self.editor.borrow().is_some()
            || self.prompt.borrow().is_some()
        {
            return Ok(());
        }
        self.prompt.replace(Some(prompt));
        if let Err(err) = self.refresh() {
            self.prompt.take();
            return Err(err);
        }
        // Enter must remain harmless until focus moves to the primary action.
        unsafe {
            let _ = SetFocus(Some(self.control(PROMPT_CANCEL)));
        }
        Ok(())
    }

    fn finish_plugin_prompt(&self, accept: bool) -> Result<()> {
        let Some(prompt) = self.prompt.take() else {
            return Ok(());
        };
        self.restore_capture_order()?;
        self.refresh()?;
        let focus = self
            .plugin_rows
            .borrow()
            .iter()
            .position(|p| p.as_ref().is_some_and(|p| p.id == prompt.id()))
            .filter(|_| !self.plugin_busy())
            .map_or(
                if matches!(prompt, PluginPrompt::Updates(..)) {
                    UPDATE_ALL
                } else if self.page.get() == Page::Ocr {
                    OCR_WINDOWS
                } else {
                    SEARCH
                },
                |i| PLUGIN + 3 * i,
            );
        unsafe {
            let _ = SetFocus(Some(self.control(focus)));
        }
        if accept && !self.plugin_busy() {
            match prompt {
                PluginPrompt::Updates(list, _) => self.send(Request::UpdatesConfirmed(list))?,
                PluginPrompt::Download(p) => self.send(Request::DownloadConfirmed(p))?,
                PluginPrompt::Remove(p) => {
                    // A refresh can reorder the list while the prompt is visible.
                    let unchanged = |row: &crate::plugins::Row| {
                        row.installed
                            && row.id == p.id
                            && row.version == p.version
                            && row.rollback == p.rollback
                    };
                    if self.plugin_access_error.is_none()
                        && self.plugin_rows.borrow().iter().flatten().any(unchanged)
                    {
                        self.send(Request::Plugin(crate::plugins::Command::Remove(p.id)))?;
                    }
                }
            }
        }
        Ok(())
    }

    fn navigate(&self, page: Page) -> Result<()> {
        self.stop_drag();
        self.leave_changelog();
        let previous = self.page.replace(page);
        if previous != page {
            self.plugin_page.set(0);
        }
        self.refresh()?;
        if matches!(page, Page::Extensions | Page::Ocr)
            && previous != page
            && self.plugin_access_error.is_none()
            && !crate::plugins::development()
        {
            self.send(Request::RefreshCatalog)?;
        }
        Ok(())
    }

    fn active_engine(&self, settings: &Settings) -> bool {
        self.plugin_access_error.is_none()
            && self
                .engines
                .borrow()
                .iter()
                .any(|p| p.installed && p.tool.enabled && settings.ocr_engine.id() == Some(&p.id))
    }

    fn resize(&self) -> Result<()> {
        self.stop_drag();
        unsafe {
            let mut r = RECT::default();
            GetClientRect(self.hwnd, &mut r)?;
            let scale = r.right as f32 / WIDTH as f32;
            let px = |v: f32| (v * scale).round() as i32;
            let font = CreateFontW(
                -px(14.),
                0,
                0,
                0,
                400,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                CLEARTYPE_QUALITY,
                0,
                w!("Microsoft YaHei UI"),
            );
            if !font.is_invalid() {
                for id in EDITS.into_iter().chain(INPUT..INPUT + MAX_FIELDS) {
                    SendMessageW(
                        self.control(id),
                        WM_SETFONT,
                        Some(WPARAM(font.0 as usize)),
                        None,
                    );
                }
                let old = self.font.replace(font);
                if !old.is_invalid() {
                    let _ = DeleteObject(old.into());
                }
            }
            self.surface.replace(Some(Surface::new(SIZE {
                cx: r.right,
                cy: r.bottom,
            })?));
            self.canvas.replace(None);
            self.refresh()
        }
    }

    fn refresh(&self) -> Result<()> {
        let query = control_text(self.control(SEARCH));
        let filter = self.filter.get();
        let items = self.items.borrow();
        if items.is_empty() {
            return Ok(());
        }
        let rows: Vec<_> = items
            .iter()
            .filter(|item| {
                self.page.get() == Page::Extensions
                    && (matches(item, filter, &query)
                        || item.plugin.as_ref().is_some_and(|p| {
                            let b = self.settings.borrow().binding(&p.id);
                            matches(item, filter, "")
                                && [b.capture, b.global]
                                    .iter()
                                    .any(|k| !k.is_empty() && k.eq_ignore_ascii_case(query.trim()))
                        }))
            })
            .collect();
        let mut client = RECT::default();
        unsafe {
            GetClientRect(self.hwnd, &mut client)?;
        }
        let scale = client.right as f32 / WIDTH as f32;
        let controls = {
            let surface = self.surface.borrow();
            let Some(surface) = surface.as_ref() else {
                return Ok(());
            };
            let mut cache = self.canvas.borrow_mut();
            if cache.is_none() {
                *cache = Some(paint::Canvas::new(self.instance, scale)?);
            }
            let result =
                cache
                    .as_mut()
                    .unwrap()
                    .render(self, surface.dc, client, &rows, query.is_empty());
            if result.is_err() {
                *cache = None;
            }
            let controls = result?;
            let canvas = cache.as_mut().unwrap();
            self.tips.borrow_mut().sync(self, &mut canvas.tips, scale);
            controls
        };
        // Prepare native labels before starting the deferred layout. Move, show
        // and hide the child windows as one batch over the finished back buffer.
        unsafe {
            for (id, _, label) in &controls {
                if !is_edit(*id) {
                    let control = self.control(*id);
                    if control_text(control) != *label {
                        let label: Vec<_> = label.encode_utf16().chain(Some(0)).collect();
                        SetWindowTextW(control, PCWSTR(label.as_ptr()))?;
                    }
                }
            }
            let flags = SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOREDRAW;
            let choices = self.choice_controls.borrow();
            let mut layout = BeginDeferWindowPos((self.controls.len() + choices.len()) as i32)?;
            for &(id, control) in self.controls.iter().chain(choices.iter()) {
                if let Some((_, r, _)) = controls.iter().find(|(key, _, _)| *key == id) {
                    layout = DeferWindowPos(
                        layout,
                        control,
                        None,
                        r.left,
                        r.top,
                        r.right - r.left,
                        r.bottom - r.top,
                        flags | SWP_SHOWWINDOW,
                    )?;
                } else if GetWindowLongW(control, GWL_STYLE) as u32 & WS_VISIBLE.0 != 0 {
                    if GetFocus() == control {
                        let _ = SetFocus(Some(self.control(NAV + self.page.get() as usize)));
                    }
                    layout = DeferWindowPos(
                        layout,
                        control,
                        None,
                        0,
                        0,
                        0,
                        0,
                        flags | SWP_HIDEWINDOW | SWP_NOMOVE | SWP_NOSIZE,
                    )?;
                }
            }
            EndDeferWindowPos(layout)?;
            let _ = RedrawWindow(
                Some(self.hwnd),
                None,
                None,
                RDW_INVALIDATE | RDW_ALLCHILDREN,
            );
        }
        Ok(())
    }

    fn control(&self, id: usize) -> HWND {
        unsafe { GetDlgItem(Some(self.hwnd), id as i32).unwrap_or_default() }
    }
    fn send(&self, change: Request) -> Result<()> {
        unsafe {
            PostMessageW(
                Some(self.owner),
                WM_SETTINGS_REQUEST,
                WPARAM(0),
                LPARAM(self.hwnd.0 as isize),
            )?;
        }
        self.requests.borrow_mut().push_back(change);
        Ok(())
    }
    fn commit(&self, id: usize) -> Result<()> {
        let edit = self.control(id);
        unsafe {
            if SendMessageW(edit, EM_GETMODIFY, None, None).0 == 0 {
                return Ok(());
            }
            SendMessageW(edit, EM_SETMODIFY, None, None);
        }
        let value = control_text(edit).trim().to_owned();
        self.send(if id == DIRECTORY {
            Request::Directory(value)
        } else {
            Request::Limit(id, value)
        })
    }

    fn focus_cues(&self, pointer_at_tab: Option<POINT>) {
        self.pointer_at_tab.set(pointer_at_tab);
        let action = if pointer_at_tab.is_some() {
            UIS_CLEAR
        } else {
            UIS_SET
        };
        unsafe {
            SendMessageW(
                self.hwnd,
                WM_CHANGEUISTATE,
                Some(WPARAM((action | UISF_HIDEFOCUS << 16) as usize)),
                None,
            );
        }
    }

    fn key(&self, msg: &MSG) -> Result<bool> {
        if self.drag.get().is_some_and(|d| d.released)
            && matches!(
                msg.message,
                WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_KEYDOWN | WM_SYSKEYDOWN
            )
        {
            self.stop_drag();
            self.refresh()?;
        }
        if self.drag.get().is_some() {
            if matches!(msg.message, WM_KEYDOWN | WM_SYSKEYDOWN) {
                self.stop_drag();
                self.refresh()?;
                return Ok(msg.wParam.0 == VK_ESCAPE.0 as usize);
            }
            return Ok(false);
        }
        self.tips.borrow_mut().event(self, msg);
        if matches!(
            msg.message,
            WM_MOUSEMOVE | windows::Win32::UI::Controls::WM_MOUSELEAVE
        ) && matches!(self.page.get(), Page::Extensions | Page::Ocr | Page::About)
        {
            self.track_action(msg);
        }
        let code = msg.wParam.0 as u32;
        let down = matches!(msg.message, WM_KEYDOWN | WM_SYSKEYDOWN);
        let tab = msg.message == WM_KEYDOWN && code == u32::from(VK_TAB.0);
        if msg.message == WM_KEYDOWN
            && self.changelog.get().is_some()
            && (msg.hwnd == self.hwnd || unsafe { IsChild(self.hwnd, msg.hwnd).as_bool() })
            && self.changelog_key(VIRTUAL_KEY(code as u16))?
        {
            return Ok(true);
        }
        if msg.message == WM_KEYDOWN
            && code == u32::from(VK_ESCAPE.0)
            && self.prompt.borrow().is_some()
            && (msg.hwnd == self.hwnd || unsafe { IsChild(self.hwnd, msg.hwnd).as_bool() })
        {
            self.finish_plugin_prompt(false)?;
            return Ok(true);
        }
        // Windows can post WM_MOUSEMOVE after a layout change with a stationary pointer.
        let moved = msg.message == WM_MOUSEMOVE
            && self
                .pointer_at_tab
                .get()
                .is_some_and(|point| point != msg.pt);
        if (tab
            || moved
            || matches!(
                msg.message,
                WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN
            ))
            && (msg.hwnd == self.hwnd || unsafe { IsChild(self.hwnd, msg.hwnd).as_bool() })
        {
            self.focus_cues(tab.then_some(msg.pt));
        }
        if let Some(index) = self.recording.get() {
            if !(down || msg.message == WM_HOTKEY) {
                return Ok(false);
            }
            let (key, modifiers) = if msg.message == WM_HOTKEY {
                (
                    (msg.lParam.0 as u32) >> 16,
                    HOT_KEY_MODIFIERS(msg.lParam.0 as u32 & 0xffff),
                )
            } else {
                if matches!(code, 0x10..=0x12 | 0x5b | 0x5c) || msg.lParam.0 & (1 << 30) != 0 {
                    return Ok(true);
                }
                let mut flags = HOT_KEY_MODIFIERS(0);
                for (key, flag) in [
                    (VK_CONTROL, MOD_CONTROL),
                    (VK_MENU, MOD_ALT),
                    (VK_SHIFT, MOD_SHIFT),
                    (VK_LWIN, MOD_WIN),
                    (VK_RWIN, MOD_WIN),
                ] {
                    if unsafe { GetKeyState(i32::from(key.0)) } < 0 {
                        flags |= flag;
                    }
                }
                (code, flags)
            };
            self.recording.set(None);
            self.refresh()?;
            if key == u32::from(VK_ESCAPE.0) {
                return Ok(true);
            }
            if key == u32::from(VK_TAB.0)
                || (key == u32::from(VK_F4.0) && modifiers.contains(MOD_ALT))
            {
                return Ok(false);
            }
            let value = if key == u32::from(VK_BACK.0) || key == u32::from(VK_DELETE.0) {
                String::new()
            } else {
                let Some(name) = hotkey_name(key, modifiers) else {
                    self.feedback
                        .replace(Some("请按 F1–F24 或用修饰键搭配字母、数字。".into()));
                    self.refresh()?;
                    return Ok(true);
                };
                name
            };
            if index == HOTKEY_COUNT {
                if let Some((id, global)) = self.binding.take() {
                    self.finish_binding(id, global, value)?;
                }
            } else {
                self.send(Request::Hotkey(index, value))?;
            }
            return Ok(true);
        }
        if msg.message == WM_KEYDOWN
            && !self.choice_controls.borrow().is_empty()
            && unsafe { IsChild(self.hwnd, msg.hwnd).as_bool() }
            && self.choice_key(msg.hwnd, VIRTUAL_KEY(code as u16))?
        {
            return Ok(true);
        }
        if down
            && code == u32::from(VK_RETURN.0)
            && unsafe { IsChild(self.hwnd, msg.hwnd).as_bool() }
        {
            let id = unsafe { GetDlgCtrlID(msg.hwnd) } as usize;
            if is_input(id) {
                return Ok(true);
            }
            if EDITS.contains(&id) {
                if id != SEARCH {
                    self.commit(id)?;
                }
            } else if msg.lParam.0 & (1 << 30) == 0 {
                self.command(id, 0)?;
            }
            return Ok(true);
        }
        Ok(false)
    }

    fn check_update(&self, task: UpdateTask) -> Result<()> {
        if self.update_pending.borrow().is_some() {
            return Ok(());
        }
        self.update.replace(if !matches!(task, UpdateTask::Check) {
            updates::Status::Downloading(0)
        } else {
            updates::Status::Idle
        });
        let (tx, rx) = channel();
        let window = self.hwnd.0 as usize;
        let worker = std::thread::Builder::new()
            .name("st-update-check".into())
            .spawn(move || {
                let notify = |result| {
                    if tx.send(result).is_ok() {
                        unsafe {
                            let _ = PostMessageW(
                                Some(HWND(window as _)),
                                WM_UPDATE_READY,
                                WPARAM(0),
                                LPARAM(0),
                            );
                        }
                    }
                };
                let result = match task {
                    UpdateTask::Check => updates::check(),
                    UpdateTask::Download(tag, package) => updates::download(&tag, package, &notify),
                    // A restarted process never trusts a download URL or tag from the command line.
                    UpdateTask::Resume => match updates::check() {
                        updates::Status::Available {
                            tag,
                            package: Some(package),
                        } => {
                            notify(updates::Status::Downloading(0));
                            updates::download(&tag, package, &notify)
                        }
                        other => other,
                    },
                };
                notify(result);
            });
        if worker.is_ok() {
            self.update_pending.replace(Some(rx));
        } else {
            self.update
                .replace(updates::Status::Failed("无法开始检查，请稍后重试"));
        }
        self.refresh()
    }

    fn update_ready(&self) -> Result<()> {
        let Some(Ok(status)) = self
            .update_pending
            .borrow()
            .as_ref()
            .map(Receiver::try_recv)
        else {
            return Ok(());
        };
        if !matches!(status, updates::Status::Downloading(_)) {
            self.update_pending.take();
        }
        if let updates::Status::Failed(reason) | updates::Status::Unavailable(reason) = &status
            && matches!(*self.update.borrow(), updates::Status::Downloading(_))
            && (self.page.get() != Page::About
                || self.changelog.get().is_some()
                || !unsafe { IsWindowVisible(self.hwnd).as_bool() })
        {
            let _ = self.send(Request::UpdateNotice(reason));
        }
        self.update.replace(status);
        if self.page.get() == Page::About {
            self.refresh()?
        }
        Ok(())
    }

    fn open_web_page(&self, url: &str) {
        if !self.shell_open(url.as_ref()) {
            #[cfg(not(test))]
            crate::popup::dialog::info(
                self.hwnd,
                "打开链接",
                &format!("无法打开默认浏览器，请手动访问以下地址。\r\n\r\n{url}"),
            );
        }
    }

    #[cfg(test)]
    fn shell_open(&self, target: &std::ffi::OsStr) -> bool {
        tests::OPENED_TARGET.set(Some(target.to_string_lossy().into_owned()));
        true
    }

    #[cfg(not(test))]
    fn shell_open(&self, target: &std::ffi::OsStr) -> bool {
        use windows::Win32::UI::Shell::ShellExecuteW;
        let wide = windows::core::HSTRING::from(target);
        unsafe {
            let opened = ShellExecuteW(
                Some(self.hwnd),
                w!("open"),
                &wide,
                PCWSTR::null(),
                PCWSTR::null(),
                SW_SHOWNORMAL,
            );
            opened.0 as isize > 32
        }
    }

    fn can_import(&self) -> bool {
        self.update_category() == Some(Category::Extension)
            && !self.plugin_busy()
            && self.update_progress.get().is_none()
    }

    fn extensions_menu(&self) -> Vec<Item> {
        vec![
            Item::new(MENU_IMPORT, "\u{e710}", "导入本地扩展…").enabled(self.can_import()),
            Item::new(MENU_GUIDE, "\u{e943}", "扩展开发文档"),
            Item::new(MENU_FOLDER, "\u{e8da}", "打开扩展目录")
                .enabled(self.plugin_access_error.is_none()),
        ]
    }

    fn extensions_choice(&self, choice: usize) -> Result<()> {
        if self.page.get() != Page::Extensions || crate::plugins::development() {
            return Ok(());
        }
        match choice {
            MENU_IMPORT if self.can_import() => return self.send(Request::ImportLocal),
            MENU_GUIDE => self.open_web_page(GUIDE_URL),
            MENU_FOLDER if self.plugin_access_error.is_none() => {
                let dir = crate::plugins::Manager::directory()?;
                crate::plugins::as_normal_user(|| Ok(std::fs::create_dir_all(&dir)?))?;
                if !self.shell_open(dir.as_os_str()) {
                    return Err(Error::new(
                        E_FAIL,
                        format!("无法打开扩展目录 {}", dir.display()),
                    ));
                }
            }
            _ => (),
        }
        Ok(())
    }

    fn plugin_choice(&self, p: crate::plugins::Row, choice: usize, dev: bool) -> Result<()> {
        use crate::plugins::Command;
        let request = match choice {
            1 if p.tool.enabled
                && p.local.as_ref().is_none_or(|input| input.file)
                && p.profile.category == Category::Extension
                && p.profile.capability != crate::plugins::Capability::Interactive =>
            {
                Request::PluginImage(p.id)
            }
            5 if p.tool.enabled && crate::plugins::image_tools(p.profile.capability).is_some() => {
                Request::ExtractImage(p.id)
            }
            6 | 7 if p.installed => return self.record_binding(&p, choice == 7),
            8 if p.tool.enabled
                && p.profile.capability == crate::plugins::Capability::Translate =>
            {
                Request::Translator(p.id)
            }
            9..=11 if p.installed && p.profile.image_output => {
                if choice == 9
                    && !self.settings.borrow().automatic.contains(&p.id)
                    && !crate::popup::dialog::confirm(
                        self.hwnd,
                        "开启自动处理？",
                        &format!(
                            "复制、保存或贴图前，ST 会将截图交给「{}」处理。扩展可能联网。只对可信扩展开启。",
                            p.name
                        ),
                        "开启",
                        true,
                    )
                {
                    return Ok(());
                }
                Request::Automatic(
                    p.id,
                    match choice {
                        10 => -1,
                        11 => 1,
                        _ => 0,
                    },
                )
            }
            2 if !dev && p.update => Request::Plugin(Command::Download(p.id)),
            3 if !dev && p.rollback => Request::Plugin(Command::Rollback(p.id)),
            4 if !dev && p.installed => {
                return self.show_plugin_prompt(PluginPrompt::Remove(Box::new(p)));
            }
            _ => return Ok(()),
        };
        self.send(request)
    }

    fn command(&self, id: usize, notification: u32) -> Result<()> {
        if self.drag.get().is_some() {
            self.stop_drag();
            self.refresh()?;
        }
        if self.prompt.borrow().is_some() {
            return match (id, notification) {
                (PREVIOUS | NEXT, 0) => {
                    if let Some(PluginPrompt::Updates(list, page)) =
                        self.prompt.borrow_mut().as_mut()
                    {
                        *page = if id == NEXT {
                            (*page + 1).min((list.len() - 1) / UPDATES_PER_PAGE)
                        } else {
                            page.saturating_sub(1)
                        };
                    }
                    self.refresh()
                }
                (PROMPT_ACCEPT, 0) => self.finish_plugin_prompt(true),
                (PROMPT_CANCEL | PROMPT_CLOSE | 2, 0) => self.finish_plugin_prompt(false),
                _ => Ok(()),
            };
        }
        if is_input(id) {
            return self.input_changed(id, notification);
        }
        if EDITS.contains(&id) {
            if id == SEARCH && notification == EN_CHANGE {
                self.plugin_page.set(0);
                return self.refresh();
            }
            if id != SEARCH && notification == EN_KILLFOCUS {
                return self.commit(id);
            }
            if id == DIRECTORY && notification == EN_CHANGE {
                unsafe {
                    let _ = InvalidateRect(Some(self.control(id)), None, false);
                }
            }
            return Ok(());
        }
        if notification != 0 {
            return Ok(());
        }
        self.recording.set(None);
        if let Some(&page) = PAGES.get(id.wrapping_sub(NAV)) {
            self.feedback.take();
            self.discard_editor()?;
            return self.navigate(page);
        }
        if self.changelog.get().is_some() {
            return match id {
                BACK | 2 => self.show_changelog(false),
                _ => Ok(()),
            };
        }
        if self.editor.borrow().is_some() {
            return self.editor_command(id);
        }
        if (GRIP..GRIP + PER_PAGE).contains(&id) {
            return self.order_menu(id);
        }
        if (CONFIGURE..CONFIGURE + PER_PAGE).contains(&id) {
            if self.plugin_access_error.is_none()
                && let Some(Some(row)) = self.plugin_rows.borrow().get(id - CONFIGURE)
                && row.installed
                && !self.plugin_busy()
                && row.profile.category == Category::Extension
                && row.configurable
            {
                return self.send(Request::PluginSettings(row.id.clone()));
            }
            return Ok(());
        }
        if (TAB..TAB + TABS.len()).contains(&id) {
            self.plugin_page.set(0);
            self.filter.set((id - TAB) as i32);
            return self.refresh();
        }
        if let Some(&format) = Format::ALL.get(id.wrapping_sub(FORMAT)) {
            return self.send(Request::Format(format));
        }
        if let Some(&appearance) = Appearance::ALL.get(id.wrapping_sub(APPEARANCE)) {
            return self.send(Request::Appearance(appearance));
        }
        if (RECORD..DEFAULT_KEY).contains(&id) {
            self.feedback.take();
            self.recording.set(Some(id - RECORD));
            return self.refresh();
        }
        if (DEFAULT_KEY..CLEAR_KEY + HOTKEY_COUNT).contains(&id) {
            let i = (id - DEFAULT_KEY) % HOTKEY_COUNT;
            let value = if id >= CLEAR_KEY {
                String::new()
            } else {
                let defaults = Settings::default();
                match i {
                    0 => defaults.capture_hotkey,
                    1 => defaults.pin_hotkey,
                    crate::HISTORY_INDEX => defaults.history_hotkey,
                    crate::SELECTION_INDEX => defaults.selection_hotkey,
                    _ => unreachable!(),
                }
            };
            return self.send(Request::Hotkey(i, value));
        }
        use crate::plugins::Command;
        let request = match id {
            EXTENSION_KEYS if self.page.get() == Page::Keys => return self.pick_binding(),
            EXTENSIONS_MORE => {
                if self.page.get() != Page::Extensions || crate::plugins::development() {
                    return Ok(());
                }
                let choice = menu::below(
                    self.hwnd,
                    self.control(id),
                    self.theme.get().light,
                    self.extensions_menu(),
                )?;
                return self.extensions_choice(choice);
            }
            REFRESH_CATALOG => {
                if self.can_refresh_catalog() {
                    self.send(Request::RefreshCatalog)?;
                    self.catalog_checking.set(true);
                    self.catalog_fresh.set(false);
                    return self.refresh();
                }
                return Ok(());
            }
            AUTO_UPDATE | UPDATE_ALL => {
                let Some(category) = self.update_category() else {
                    return Ok(());
                };
                if id == AUTO_UPDATE {
                    Request::AutoUpdate(category)
                } else if !self.plugin_busy()
                    && self.catalog_fresh.get()
                    && self.update_count(category) > 0
                {
                    Request::UpdateAll(category)
                } else {
                    return Ok(());
                }
            }
            CHECK_APP | DOWNLOAD_APP if !crate::channel::STABLE => return Ok(()),
            AUTO_START if crate::channel::DEV => return Ok(()),
            RESTART_ADMIN | ALWAYS_ADMIN if crate::plugins::development() => {
                return Ok(());
            }
            n if (OCR_ENGINE..OCR_ENGINE + ENGINES_PER_PAGE).contains(&n) => {
                let rows = self.plugin_rows.borrow();
                let Some(Some(p)) = rows.get(n - OCR_ENGINE) else {
                    return Ok(());
                };
                if self.page.get() != Page::Ocr
                    || self.plugin_access_error.is_some()
                    || !p.installed
                    || self.plugin_row_busy(&p.id)
                {
                    return Ok(());
                }
                Request::Engine(OcrEngine::plugin(&p.id))
            }
            OCR_SETTINGS if self.page.get() == Page::Extensions => {
                self.feedback.take();
                return self.navigate(Page::Ocr);
            }
            OCR_WINDOWS => Request::Engine(OcrEngine::Windows),
            OCR_FALLBACK if self.active_engine(&self.settings.borrow()) => Request::Fallback,
            OCR_FALLBACK => return Ok(()),
            2 => return self.close(),
            PREVIOUS | NEXT => {
                let page = self.plugin_page.get();
                self.plugin_page.set(if id == NEXT {
                    page + 1
                } else {
                    page.saturating_sub(1)
                });
                return self.refresh();
            }
            RELOAD_LOCAL
                if !crate::plugins::development()
                    || self.plugin_access_error.is_some()
                    || self.plugin_busy() =>
            {
                return Ok(());
            }
            AUTO_START if self.startup.get().is_none() => return Ok(()),
            RELOAD_LOCAL => Request::Plugin(Command::ReloadLocal),
            CHECK_APP if matches!(*self.update.borrow(), updates::Status::Ready(_)) => {
                return Ok(());
            }
            CHECK_APP => return self.check_update(UpdateTask::Check),
            CHANGELOG if self.page.get() == Page::About => return self.show_changelog(true),
            REPOSITORY => {
                self.open_web_page(updates::REPOSITORY);
                return Ok(());
            }
            DOWNLOAD_APP => {
                if self.update_pending.borrow().is_some() {
                    return Ok(());
                }
                let status = self.update.borrow();
                if status.in_app_update() {
                    if self.elevated {
                        return self.send(Request::RestartForUpdate);
                    }
                    if let updates::Status::Available {
                        tag,
                        package: Some(package),
                    } = &*status
                    {
                        let task = UpdateTask::Download(tag.clone(), package.clone());
                        drop(status);
                        return self.check_update(task);
                    }
                }
                let action = status.action();
                drop(status);
                if let Some((_, url)) = action {
                    self.open_web_page(&url)
                }
                return Ok(());
            }
            n if (PLUGIN..PLUGIN + 3 * PER_PAGE).contains(&n) => {
                if self.plugin_access_error.is_some() {
                    return Ok(());
                }
                let Some(Some(p)) = self.plugin_rows.borrow().get((n - PLUGIN) / 3).cloned() else {
                    return Ok(());
                };
                // Only the plugin worker is exclusive. Pinning and toggling
                // other installed extensions are local settings changes.
                if (self.plugin_busy() && (n - PLUGIN).is_multiple_of(3))
                    || self.plugin_row_busy(&p.id)
                {
                    return Ok(());
                }
                match (n - PLUGIN) % 3 {
                    0 if !p.installed && !crate::plugins::development() => {
                        Request::Plugin(Command::Download(p.id))
                    }
                    0 if p.installed => {
                        let dev = crate::plugins::development();
                        if dev && (!p.tool.enabled || p.profile.category == Category::Ocr) {
                            return Ok(());
                        }
                        let choice = menu::below(
                            self.hwnd,
                            self.control(n),
                            self.theme.get().light,
                            self.managed_menu(&p, dev),
                        )?;
                        return self.plugin_choice(p, choice, dev);
                    }
                    1 if p.installed
                        && p.tool.enabled
                        && p.profile.category == Category::Extension =>
                    {
                        Request::PluginToggle(p.id, true)
                    }
                    2 if p.installed && p.profile.category == Category::Extension => {
                        Request::PluginToggle(p.id, false)
                    }
                    _ => return Ok(()),
                }
            }
            BROWSE => {
                let Some(path) = folder(self.hwnd, &control_text(self.control(DIRECTORY)))? else {
                    return Ok(());
                };
                Request::Directory(path)
            }
            RESTORE => Request::Restore,
            AUTO_START => Request::AutoStart(self.startup.get() != Some(startup::Status::On)),
            RESTART_ADMIN => Request::RestartAdmin,
            ALWAYS_ADMIN => Request::AlwaysAdmin,
            CLIPBOARD => Request::Toggle(4),
            HISTORY => Request::History,
            CLEAR_HISTORY | DEFAULTS => {
                let confirmed = if id == DEFAULTS {
                    let message = if crate::channel::DEV {
                        "开发版设置将恢复为默认值。正式版设置和开机启动不受影响。"
                    } else {
                        "所有设置和内置扩展开关将恢复为默认值。开机启动和始终以管理员身份运行也会关闭。"
                    };
                    crate::popup::dialog::confirm(
                        self.hwnd,
                        "恢复默认设置？",
                        message,
                        "恢复默认",
                        true,
                    )
                } else {
                    crate::popup::dialog::clear_history(self.hwnd)
                };
                if !confirmed {
                    return Ok(());
                }
                if id == DEFAULTS {
                    Request::Defaults
                } else {
                    Request::ClearHistory
                }
            }
            RESET => {
                self.plugin_page.set(0);
                self.filter.set(0);
                unsafe {
                    SetWindowTextW(self.control(SEARCH), w!(""))?;
                }
                return self.refresh();
            }
            TOGGLE..RESET => {
                let pin = id >= PIN;
                let key = id - if pin { PIN } else { TOGGLE };
                if self.page.get() != Page::Extensions
                    || !self
                        .items
                        .borrow()
                        .iter()
                        .any(|e| e.id == key && e.installed && (!pin || e.active && e.pinnable))
                {
                    return Ok(());
                }
                if pin {
                    Request::Pin(key)
                } else {
                    Request::Toggle(key)
                }
            }
            _ => return Ok(()),
        };
        self.send(request)
    }
    fn close(&self) -> Result<()> {
        if self.prompt.borrow().is_some() {
            return self.finish_plugin_prompt(false);
        }
        for id in [DIRECTORY, LIMIT, DAYS, CAPACITY] {
            self.commit(id)?;
        }
        self.discard_editor()?;
        self.send(Request::Close)
    }

    fn blit(&self, dc: HDC, area: RECT, child: Option<HWND>) {
        if let Some(surface) = self.surface.borrow().as_ref() {
            let mut pt = [POINT {
                x: area.left,
                y: area.top,
            }];
            unsafe {
                if let Some(child) = child {
                    MapWindowPoints(Some(child), Some(self.hwnd), &mut pt);
                }
                let _ = BitBlt(
                    dc,
                    area.left,
                    area.top,
                    area.right - area.left,
                    area.bottom - area.top,
                    Some(surface.dc),
                    pt[0].x,
                    pt[0].y,
                    SRCCOPY,
                );
            }
        }
    }
}

use crate::popup::control_text;

unsafe extern "system" fn hint_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    unsafe {
        if msg == WM_PAINT
            && GetWindowTextLengthW(hwnd) == 0
            && let Ok(parent) = GetParent(hwnd)
            && let Some(state) = (GetWindowLongPtrW(parent, GWLP_USERDATA) as *const State).as_ref()
        {
            let mut paint = PAINTSTRUCT::default();
            let dc = BeginPaint(hwnd, &mut paint);
            state.blit(dc, paint.rcPaint, Some(hwnd));
            let _ = EndPaint(hwnd, &paint);
            return LRESULT(0);
        }
        DefSubclassProc(hwnd, msg, wp, lp)
    }
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        if menu::handle_message(msg, wp, lp) {
            return LRESULT(1);
        }
        let Some(state) = (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const State).as_ref() else {
            return DefWindowProcW(hwnd, msg, wp, lp);
        };
        let result = match msg {
            WM_MOUSEWHEEL if state.changelog.get().is_some() => {
                state.scroll_notes(-((wp.0 >> 16) as i16 as f32) * 72. / WHEEL_DELTA as f32)
            }
            WM_LBUTTONDOWN | WM_MOUSEMOVE | WM_LBUTTONUP if state.changelog.get().is_some() => {
                state.changelog_pointer(msg, lp)
            }
            WM_CAPTURECHANGED | WM_CANCELMODE if state.changelog.get().is_some() => {
                state.stop_changelog_drag();
                Ok(())
            }
            WM_GRIP => state.start_drag(wp.0, lp),
            WM_MOUSEMOVE | WM_LBUTTONUP if state.drag.get().is_some() => {
                state.move_drag(lp, msg == WM_LBUTTONUP)
            }
            WM_CAPTURECHANGED | WM_CANCELMODE | WM_RBUTTONDOWN if state.drag.get().is_some() => {
                state.stop_drag();
                state.refresh()
            }
            WM_CTLCOLOREDIT => {
                let dc = HDC(wp.0 as _);
                let theme = state.theme.get();
                return LRESULT(crate::popup::control_color(dc, theme.text, theme.bg));
            }
            WM_SETCURSOR
                if lp.0 as u32 & 0xffff == HTCLIENT
                    && state
                        .controls
                        .iter()
                        .chain(state.choice_controls.borrow().iter())
                        .any(|(id, child)| child.0 as usize == wp.0 && !is_edit(*id)) =>
            {
                if let Ok(cursor) = LoadCursorW(None, IDC_HAND) {
                    SetCursor(Some(cursor));
                    return LRESULT(1);
                }
                return DefWindowProcW(hwnd, msg, wp, lp);
            }
            WM_ACTIVATE if wp.0 & 0xffff == 0 => {
                state.tips.borrow_mut().clear(hwnd);
                state.stop_changelog_drag();
                let dragging = state.stop_drag();
                if state.recording.take().is_some() || dragging {
                    state.refresh()
                } else {
                    Ok(())
                }
            }
            WM_TIMER if wp.0 == reorder::SLIDE_TIMER => state.slide_tick(std::time::Instant::now()),
            WM_TIMER if wp.0 == tips::TIP_TIMER => {
                state.tips.borrow_mut().timer(state);
                Ok(())
            }
            WM_COMMAND => state.command(wp.0 & 0xffff, (wp.0 >> 16) as u32),
            WM_UPDATE_READY => state.update_ready(),
            WM_TIMER if wp.0 == EDITOR_TIMER => {
                let _ = KillTimer(Some(hwnd), EDITOR_TIMER);
                if state.editor_load.get() == EditorLoad::Waiting {
                    state.editor_load.set(EditorLoad::Slow);
                    state.refresh()
                } else {
                    Ok(())
                }
            }
            WM_CLOSE => state.close(),
            WM_DPICHANGED => {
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
                state.resize()
            }
            WM_DRAWITEM if lp.0 != 0 => {
                let item = &*(lp.0 as *const DRAWITEMSTRUCT);
                state.blit(item.hDC, item.rcItem, Some(item.hwndItem));
                if state.drag.get().is_none()
                    && item.itemState.0 & (ODS_FOCUS.0 | ODS_NOFOCUSRECT.0) == ODS_FOCUS.0
                    && let Some(canvas) = state.canvas.borrow().as_ref()
                {
                    canvas.focus_ring(item.hDC, item.rcItem);
                }
                return LRESULT(1);
            }
            WM_PAINT => {
                let mut paint = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &mut paint);
                state.blit(dc, paint.rcPaint, None);
                let _ = EndPaint(hwnd, &paint);
                Ok(())
            }
            _ => return DefWindowProcW(hwnd, msg, wp, lp),
        };
        if let Err(error) = result {
            crate::report_error(Some(hwnd), "设置操作失败", &error);
        }
        LRESULT(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;

    use crate::pin::export_preview;

    fn plugin_panel() -> Result<Window> {
        let instance = unsafe { HINSTANCE(GetModuleHandleW(None)?.0) };
        static REGISTER: std::sync::OnceLock<Result<()>> = std::sync::OnceLock::new();
        REGISTER
            .get_or_init(|| Window::register(instance))
            .clone()?;
        let panel = Window::new_with_role(instance, HWND::default(), false, None)?;
        panel.0.page.set(Page::Extensions);
        Ok(panel)
    }

    fn catalog_rows() -> Vec<crate::plugins::Row> {
        [
            (
                "st.paddleocr",
                "PaddleOCR",
                "离线识别横排中文和英文，无需安装系统语言包",
            ),
            ("st.qrcode", "二维码识别", "在本机读取截图中的二维码"),
            (
                "st.textpick",
                "截图取词",
                "F6 在截图上拖选复制文字，本机识别",
            ),
            (
                "st.translate",
                "AI 翻译",
                "截图翻译、划词翻译和输入框原位替换",
            ),
        ]
        .into_iter()
        .map(|(id, name, description)| crate::plugins::Row {
            local: None,
            profile: crate::plugins::Profile::fixture(id),
            id: id.into(),
            name: name.into(),
            description: description.into(),
            version: semver::Version::new(0, 1, 0),
            installed: false,
            configurable: false,
            update: false,
            rollback: false,
            tool: Default::default(),
        })
        .collect()
    }

    #[test]
    fn update_completion_needs_no_second_click_and_preserves_errors() -> Result<()> {
        let panel = plugin_panel()?;
        let state = &panel.0;
        let (tx, rx) = channel();
        state.update_pending.replace(Some(rx));
        tx.send(updates::Status::Downloading(75)).unwrap();
        state.update_ready()?;
        assert!(panel.updating_app() && !panel.ready_to_install());
        tx.send(updates::Status::Ready("正在准备重启")).unwrap();
        state.update_ready()?;
        assert!(panel.ready_to_install() && panel.busy_for_setup());
        assert!(panel.wait_to_install("等待识别完成"));
        assert!(!panel.wait_to_install("等待识别完成"));
        state.command(CHECK_APP, 0)?;
        assert!(panel.ready_to_install() && state.update_pending.borrow().is_none());
        panel.update_failed();
        assert!(!panel.busy_for_setup() && !panel.updating_app());
        let (tx, rx) = channel();
        state.update_pending.replace(Some(rx));
        state.update.replace(updates::Status::Downloading(95));
        tx.send(updates::Status::Failed("校验失败")).unwrap();
        state.update_ready()?;
        assert_eq!(
            panel.next_request(),
            Some(Request::UpdateNotice("校验失败"))
        );
        assert!(!panel.ready_to_install());
        Ok(())
    }

    #[test]
    fn render_plugin_menu_states() -> Result<()> {
        let mut plugin = catalog_rows().remove(1);
        plugin.tool.enabled = true;
        plugin.installed = true;
        plugin.update = true;
        plugin.rollback = true;
        menu::preview_states(|| plugin_menu(&plugin, false))
    }

    #[test]
    #[ignore = "opens native settings menus and captures the Windows desktop"]
    fn capture_hotkey_freezes_settings_menus() -> Result<()> {
        use crate::tray_tests::{capture_menu, menu_host};
        unsafe {
            let host = menu_host()?;
            let panel = plugin_panel()?;
            let mut rows = catalog_rows();
            for p in &mut rows {
                p.installed = true;
            }
            panel.sync_with_plugins(&Settings::default(), None, rows, "")?;
            panel.show(Page::Extensions)?;
            let index = panel
                .0
                .plugin_rows
                .borrow()
                .iter()
                .position(|p| p.as_ref().is_some_and(|r| r.id == "st.textpick"))
                .unwrap();
            let more = panel.0.control(PLUGIN + 3 * index);
            let search = panel.0.control(SEARCH);
            for button in [more, search] {
                let mut rect = RECT::default();
                GetWindowRect(button, &mut rect)?;
                let scene = capture_menu(host, || {
                    // The hidden host owns the global shortcut. Both the menu
                    // and its button belong to a different window on this thread.
                    if button == more {
                        SendMessageW(more, BM_CLICK, None, None);
                    } else {
                        let pos = LPARAM(((rect.bottom << 16) | (rect.left & 0xffff)) as isize);
                        SendMessageW(
                            search,
                            WM_CONTEXTMENU,
                            Some(WPARAM(search.0 as usize)),
                            Some(pos),
                        );
                    }
                })?;
                assert!(panel.next_request().is_none());
                let point = POINT {
                    x: (if button == more {
                        rect.right - 12
                    } else {
                        rect.left + 12
                    }) - scene.frame.bounds.left,
                    y: rect.bottom + 12 - scene.frame.bounds.top,
                };
                let layers = scene.regions.layers_at(point);
                assert!(
                    layers
                        .iter()
                        .any(|r| r.kind == crate::regions::RegionKind::Window
                            && ((if button == more {
                                r.bounds.right
                            } else {
                                r.bounds.left
                            }) - point.x)
                                .abs()
                                < 30
                            && (r.bounds.top - point.y).abs() < 30),
                    "{point:?} {layers:?}"
                );
            }
            DestroyWindow(host)?;
        }
        Ok(())
    }

    #[test]
    fn engine_descriptions_wrap_without_covering_controls() -> Result<()> {
        let panel = plugin_panel()?;
        let state = &panel.0;
        state.page.set(Page::Ocr);
        let mut engine = catalog_rows().remove(0);
        engine.installed = true;
        let mut next = engine.clone();
        next.id = "st.engine".into();
        next.name = "示例引擎".into();
        next.description.clear();
        let mut rows = vec![engine, next];
        let bounds = |id| -> Result<RECT> {
            let mut rect = RECT::default();
            unsafe {
                GetWindowRect(state.control(id), &mut rect)?;
            }
            Ok(rect)
        };
        let settings = Settings::default();
        panel.sync_with_plugins(&settings, None, rows.clone(), "")?;
        let initial = bounds(OCR_ENGINE + 1)?;
        rows[0].description="在本机识别横排中文和英文，不需要额外下载系统语言包。可用于从截图、扫描的文档或照片中提取文字，并将识别结果复制到其他应用。".into();
        panel.sync_with_plugins(&settings, None, rows.clone(), "")?;
        let wrapped = bounds(OCR_ENGINE + 1)?;
        assert!(wrapped.top > initial.top && wrapped.bottom < bounds(OCR_FALLBACK)?.top);
        if let Some(dir) = std::env::var_os("ST_SETTINGS_PREVIEW") {
            export_preview(
                state.surface.borrow().as_ref().unwrap(),
                std::path::PathBuf::from(dir)
                    .join("ocr-wrap.png")
                    .into_os_string(),
            );
        }
        rows[0].description.clear();
        panel.sync_with_plugins(&settings, None, rows, "")?;
        assert!(bounds(OCR_ENGINE + 1)?.top < initial.top);
        Ok(())
    }

    #[test]
    fn three_ocr_tiers_fit_and_keep_downloads_in_order() -> Result<()> {
        use crate::plugins::{PADDLE, PADDLE_MEDIUM, PADDLE_TINY};
        let panel = plugin_panel()?;
        let state = &panel.0;
        state.page.set(Page::Ocr);
        panel.set_update_state(false, true, None);
        let template = catalog_rows().remove(0);
        let mut rows: Vec<_> = [
            (
                PADDLE_MEDIUM,
                "PaddleOCR 高精度版",
                "适合密集文字和复杂图片，识别耗时较长",
            ),
            (
                PADDLE,
                "PaddleOCR 标准版（推荐）",
                "兼顾速度和准确率，适合日常截图，支持 50 种语言",
            ),
            (
                PADDLE_TINY,
                "PaddleOCR 极速版",
                "适合短句和快速取词，占用内存较少",
            ),
        ]
        .into_iter()
        .map(|(id, name, description)| crate::plugins::Row {
            id: id.into(),
            name: name.into(),
            description: description.into(),
            installed: id == PADDLE,
            version: semver::Version::new(0, 3, 0),
            ..template.clone()
        })
        .collect();
        let mut s = Settings::default();
        for appearance in [Appearance::Light, Appearance::Dark] {
            s.appearance = appearance;
            panel.sync_with_plugins(&s, None, rows.clone(), "")?;
            assert!(
                state
                    .plugin_rows
                    .borrow()
                    .iter()
                    .flatten()
                    .map(|r| r.id.as_str())
                    .eq([PADDLE_TINY, PADDLE, PADDLE_MEDIUM])
            );
            assert_eq!(
                control_text(state.control(OCR_ENGINE + 1)),
                "PaddleOCR 标准版（推荐），已选中"
            );
            if let Some(dir) = std::env::var_os("ST_SETTINGS_PREVIEW") {
                let file = if appearance.light() {
                    "ocr-tiers.png"
                } else {
                    "ocr-tiers-dark.png"
                };
                export_preview(
                    state.surface.borrow().as_ref().unwrap(),
                    std::path::PathBuf::from(dir).join(file).into_os_string(),
                );
            }
        }
        for (index, id) in [(0, PADDLE_TINY), (2, PADDLE_MEDIUM)] {
            state.command(PLUGIN + 3 * index, 0)?;
            assert_eq!(
                panel.next_request(),
                Some(Request::Plugin(crate::plugins::Command::Download(
                    id.into()
                )))
            );
        }
        for row in &mut rows {
            row.installed = true;
        }
        panel.sync_with_plugins(&s, None, rows, "")?;
        for (index, id) in [PADDLE_TINY, PADDLE, PADDLE_MEDIUM].into_iter().enumerate() {
            state.command(OCR_ENGINE + index, 0)?;
            panel.next_request().unwrap().update(&mut s)?;
            assert_eq!(s.ocr_engine.id(), Some(id));
        }
        Ok(())
    }

    #[test]
    fn ocr_page_routes_downloads_and_selects_new_engines() -> Result<()> {
        let panel = plugin_panel()?;
        let state = &panel.0;
        let mut settings = Settings::default();
        let mut rows = catalog_rows();
        panel.sync_with_plugins(&settings, None, rows.clone(), "")?;
        assert_eq!(state.engines.borrow().len(), 1);
        state.command(OCR_SETTINGS, 0)?;
        assert!(state.page.get() == Page::Ocr);
        assert_eq!(panel.next_request(), Some(Request::RefreshCatalog));
        assert_eq!(control_text(state.control(PLUGIN)), "PaddleOCR，下载安装");
        state.command(PLUGIN, 0)?;
        assert_eq!(
            panel.next_request(),
            Some(Request::Plugin(crate::plugins::Command::Download(
                crate::plugins::PADDLE.into()
            )))
        );
        if let Some(dir) = std::env::var_os("ST_SETTINGS_PREVIEW") {
            export_preview(
                state.surface.borrow().as_ref().unwrap(),
                std::path::PathBuf::from(dir)
                    .join("ocr-download.png")
                    .into_os_string(),
            );
        }
        rows[0].installed = true;
        rows[0].update = true;
        panel.sync_with_plugins(
            &settings,
            None,
            rows.clone(),
            "无法连接插件目录，请检查网络或代理后重试",
        )?;
        if let Some(dir) = std::env::var_os("ST_SETTINGS_PREVIEW") {
            export_preview(
                state.surface.borrow().as_ref().unwrap(),
                std::path::PathBuf::from(dir)
                    .join("ocr-offline.png")
                    .into_os_string(),
            );
        }
        let mut win = RECT::default();
        let mut plugin = RECT::default();
        let mut more = RECT::default();
        unsafe {
            GetWindowRect(state.control(OCR_WINDOWS), &mut win)?;
            GetWindowRect(state.control(OCR_ENGINE), &mut plugin)?;
            GetWindowRect(state.control(PLUGIN), &mut more)?;
        }
        assert_eq!((win.left, win.right), (plugin.left, plugin.right));
        assert!(
            more.right <= plugin.left && more.top >= plugin.top && more.bottom <= plugin.bottom
        );
        if let Some(dir) = std::env::var_os("ST_SETTINGS_PREVIEW") {
            let dark = Settings {
                appearance: Appearance::Dark,
                ..settings.clone()
            };
            panel.sync_with_plugins(&dark, None, rows.clone(), "")?;
            export_preview(
                state.surface.borrow().as_ref().unwrap(),
                std::path::PathBuf::from(dir)
                    .join("ocr-installed-dark.png")
                    .into_os_string(),
            );
        }
        for i in 1..=ENGINES_PER_PAGE {
            let mut engine = rows[0].clone();
            engine.id = format!("st.engine-{i}");
            engine.name = format!("Engine {i}");
            engine.tool.enabled = false;
            rows.push(engine);
        }
        panel.sync_with_plugins(&settings, None, rows.clone(), "")?;
        state.command(NEXT, 0)?;
        state.command(OCR_ENGINE, 0)?;
        panel.next_request().unwrap().update(&mut settings)?;
        let last = format!("st.engine-{ENGINES_PER_PAGE}");
        assert_eq!(settings.ocr_engine.id(), Some(last.as_str()));
        assert!(settings.plugins[&last].enabled);
        state.navigate(Page::Extensions)?;
        assert_eq!(panel.next_request(), Some(Request::RefreshCatalog));
        assert_eq!(state.plugin_page.get(), 0);
        assert_eq!(state.plugin_rows.borrow().iter().flatten().count(), 3);
        Ok(())
    }

    #[test]
    fn drag_toolbar_extensions_and_keep_order_across_updates() -> Result<()> {
        let panel = plugin_panel()?;
        let state = &panel.0;
        let mut settings = Settings::default();
        let mut rows = catalog_rows();
        for row in &mut rows {
            row.installed = true;
            row.configurable = matches!(row.id.as_str(), "st.translate" | "st.textpick");
        }
        let preview = |name: &str| {
            if let Some(dir) = std::env::var_os("ST_SETTINGS_PREVIEW") {
                export_preview(
                    state.surface.borrow().as_ref().unwrap(),
                    std::path::PathBuf::from(dir).join(name).into_os_string(),
                );
            }
        };
        panel.sync_with_plugins(&settings, None, rows.clone(), "")?;
        let visible =
            |id| unsafe { GetWindowLongW(state.control(id), GWL_STYLE) as u32 & WS_VISIBLE.0 != 0 };
        let start = |i| unsafe {
            let handle = state.control(GRIP + i);
            let mut rect = RECT::default();
            GetClientRect(handle, &mut rect).unwrap();
            let center = LPARAM(((rect.bottom as isize / 2) << 16) | (rect.right as isize / 2));
            SendMessageW(handle, WM_LBUTTONDOWN, None, Some(center));
            assert_eq!(GetCapture(), panel.hwnd());
        };
        let mouse = |message, y: usize| unsafe {
            let mut rect = RECT::default();
            GetClientRect(panel.hwnd(), &mut rect).unwrap();
            let px = |v: usize| (v as isize * rect.right as isize) / WIDTH as isize;
            let lp = LPARAM(px(224) | px(y) << 16);
            SendMessageW(panel.hwnd(), message, None, Some(lp));
        };
        let finish_slide =
            || state.slide_tick(std::time::Instant::now() + std::time::Duration::from_millis(200));
        assert!(visible(GRIP + 3) && !visible(GRIP + 4));
        assert!(control_text(state.control(GRIP)).starts_with("截图取词"));
        assert!(control_text(state.control(GRIP + 1)).starts_with("文字识别"));
        preview("extensions-default.png");
        start(2);
        mouse(WM_MOUSEMOVE, 282);
        assert_eq!(state.drag.get().unwrap().offset, None);
        mouse(WM_MOUSEMOVE, 190);
        let pixels = || crate::pin::surface_pixels(state.surface.borrow().as_ref().unwrap());
        let first = pixels();
        mouse(WM_MOUSEMOVE, 175);
        assert!(first != pixels());
        finish_slide()?;
        preview("extensions-drag.png");
        mouse(WM_LBUTTONUP, 175);
        assert!(state.drag.get().is_some_and(|d| d.released));
        assert_ne!(unsafe { GetCapture() }, panel.hwnd());
        panel.next_request().unwrap().update(&mut settings)?;
        assert_eq!(
            settings.toolbar_order,
            ["st.translate", "st.textpick", "ocr", "st.qrcode"]
        );
        panel.sync_with_plugins(&settings, None, rows.clone(), "")?;
        finish_slide()?;
        assert!(state.drag.get().is_none());
        assert!(control_text(state.control(GRIP + 1)).starts_with("截图取词"));
        assert!(control_text(state.control(GRIP + 2)).starts_with("文字识别"));
        preview("extensions-dropped.png");
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("settings.toml");
        settings.write_path(&path)?;
        settings = Settings::read_path(&path)?;
        rows[3].version.patch += 1;
        settings.appearance = Appearance::Dark;
        panel.sync_with_plugins(&settings, None, rows.clone(), "")?;
        assert!(control_text(state.control(GRIP)).starts_with("AI 翻译"));
        preview("extensions-custom-dark.png");
        state.command(CONFIGURE, 0)?;
        assert_eq!(
            panel.next_request(),
            Some(Request::PluginSettings("st.translate".into()))
        );
        let before = pixels();
        start(0);
        mouse(WM_MOUSEMOVE, 341);
        mouse(WM_MOUSEMOVE, 225);
        mouse(WM_MOUSEMOVE, 283);
        finish_slide()?;
        preview("extensions-drag-dark.png");
        assert!(panel.handle_key(&MSG {
            hwnd: panel.hwnd(),
            message: WM_KEYDOWN,
            wParam: WPARAM(VK_ESCAPE.0 as usize),
            ..Default::default()
        }));
        assert!(state.drag.get().is_none() && panel.next_request().is_none());
        preview("extensions-cancel-dark.png");
        assert!(before == pixels());
        start(0);
        mouse(WM_LBUTTONUP, 399);
        assert!(panel.next_request().is_none());
        start(1);
        rows[1].tool.enabled = false;
        panel.sync_with_plugins(&settings, None, rows.clone(), "")?;
        assert!(state.drag.get().is_none());
        assert!(!visible(GRIP + 3));
        start(0);
        mouse(WM_LBUTTONUP, 283);
        panel.next_request().unwrap().update(&mut settings)?;
        assert_eq!(
            settings.toolbar_order,
            ["st.textpick", "ocr", "st.translate", "st.qrcode"]
        );
        unsafe {
            SetWindowTextW(state.control(SEARCH), w!("st."))?;
        }
        assert!(!visible(GRIP));
        state.command(RESET, 0)?;
        assert!(panel.next_request().is_none());
        Ok(())
    }

    #[test]
    fn extension_actions_pack_against_the_switch() -> Result<()> {
        let panel = plugin_panel()?;
        let state = &panel.0;
        let mut rows = catalog_rows();
        rows[0].installed = true;
        rows[1].installed = true;
        rows[1].version = semver::Version::new(1, 0, 0);
        panel.sync_with_plugins(&Settings::default(), None, rows.clone(), "")?;
        let index = |id: &str| {
            state
                .plugin_rows
                .borrow()
                .iter()
                .position(|row| row.as_ref().is_some_and(|row| row.id == id))
                .unwrap()
        };
        let center = |id| -> Result<i32> {
            let mut rect = RECT::default();
            unsafe {
                let hwnd = state.control(id);
                assert_ne!(GetWindowLongW(hwnd, GWL_STYLE) as u32 & WS_VISIBLE.0, 0);
                GetWindowRect(hwnd, &mut rect)?;
            }
            Ok((rect.left + rect.right) / 2)
        };
        let right = center(PLUGIN + 3 * index("st.qrcode"))?;
        if let Some(dir) = std::env::var_os("ST_SETTINGS_PREVIEW") {
            export_preview(
                state.surface.borrow().as_ref().unwrap(),
                std::path::PathBuf::from(dir)
                    .join("extension-actions.png")
                    .into_os_string(),
            );
        }
        // Filtering also moves the rows to different native control IDs.
        unsafe {
            SetWindowTextW(state.control(SEARCH), w!("st."))?;
        }
        assert!(
            state
                .plugin_rows
                .borrow()
                .iter()
                .flatten()
                .all(|r| r.id != "st.paddleocr")
        );
        let qr = index("st.qrcode");
        assert_eq!(center(PLUGIN + 3 * qr)?, right);
        let download = PLUGIN + 3 * index("st.textpick");
        assert!((center(download)? - center(PLUGIN + 3 * qr + 2)?).abs() <= 1);
        assert_eq!(control_text(state.control(download)), "截图取词，下载安装");
        state.key(&MSG {
            hwnd: state.control(download),
            message: WM_MOUSEMOVE,
            ..Default::default()
        })?;
        assert_eq!(state.hovered.get(), Some(download));
        assert!(state.key(&MSG {
            hwnd: state.control(download),
            message: WM_KEYDOWN,
            wParam: WPARAM(VK_RETURN.0 as usize),
            ..Default::default()
        })?);
        assert_eq!(
            panel.next_request(),
            Some(Request::Plugin(crate::plugins::Command::Download(
                "st.textpick".into()
            )))
        );
        let middle = center(PLUGIN + 3 * qr + 1)?;
        assert!(middle < right);
        for row in &mut rows[2..] {
            row.installed = true;
            row.configurable = true;
        }
        rows[3].tool.enabled = false;
        panel.sync_with_plugins(&Settings::default(), None, rows, "")?;
        let pick = index("st.textpick");
        assert_eq!(center(PLUGIN + 3 * pick + 1)?, middle);
        assert!(((middle - center(CONFIGURE + pick)?) - (right - middle)).abs() <= 1);
        assert_eq!(center(CONFIGURE + index("st.translate"))?, middle);
        Ok(())
    }

    #[test]
    fn legacy_packages_offer_update_without_exposing_run_controls() -> Result<()> {
        let panel = plugin_panel()?;
        let state = &panel.0;
        let mut rows = catalog_rows();
        rows[1].version = semver::Version::new(1, 0, 1);
        rows[0].update = true;
        rows[1].update = true;
        for row in &mut rows[2..] {
            row.installed = true;
        }
        panel.set_update_state(false, true, None);
        let visible =
            |id| unsafe { GetWindowLongW(state.control(id), GWL_STYLE) as u32 & WS_VISIBLE.0 != 0 };
        for (page, idx, image) in [
            (Page::Extensions, 1, "legacy-extension.png"),
            (Page::Ocr, 0, "legacy-ocr.png"),
        ] {
            state.page.set(page);
            let row = &rows[idx];
            let message = format!("{}版本过旧，请更新后使用", row.name);
            panel.sync_with_plugins(&Settings::default(), None, rows.clone(), &message)?;
            assert_eq!(state.update_count(row.profile.category), 1);
            let index = state
                .plugin_rows
                .borrow()
                .iter()
                .position(|p| p.as_ref().is_some_and(|p| p.id == row.id))
                .unwrap();
            let id = PLUGIN + 3 * index;
            assert!(visible(id) && visible(UPDATE_ALL));
            assert_eq!(
                control_text(state.control(id)),
                format!("更新 {}", row.name)
            );
            assert!(!visible(id + 1) && !visible(id + 2));
            assert!(!visible(OCR_ENGINE + index));
            if let Some(dir) = std::env::var_os("ST_SETTINGS_PREVIEW") {
                export_preview(
                    state.surface.borrow().as_ref().unwrap(),
                    std::path::PathBuf::from(dir).join(image).into_os_string(),
                );
            }
            state.command(id, 0)?;
            assert_eq!(
                panel.next_request(),
                Some(Request::Plugin(crate::plugins::Command::Download(
                    row.id.clone()
                )))
            );
        }
        Ok(())
    }

    #[test]
    fn extensions_more_menu_badge_and_guide() -> Result<()> {
        let panel = plugin_panel()?;
        let state = &panel.0;
        assert!(!(OCR_ENGINE..OCR_ENGINE + ENGINES_PER_PAGE).contains(&EXTENSIONS_MORE));
        let mut rows = catalog_rows();
        let mut local = rows[1].clone();
        local.profile = crate::plugins::Profile::fixture("example.image-to-text");
        local.local = Some(crate::plugins::imports::Inputs {
            icon: None,
            screenshot: true,
            file: true,
        });
        local.id = format!("example.image-to-text@{}", "a".repeat(64));
        local.name = "图片尺寸".into();
        local.description = "显示所选图片的宽度和高度".into();
        local.version = semver::Version::new(1, 0, 0);
        local.installed = true;
        local.tool.enabled = false;
        rows.push(local.clone());
        for appearance in [Appearance::Light, Appearance::Dark] {
            panel.set_update_state(false, true, None);
            let settings = Settings {
                appearance,
                ..Default::default()
            };
            panel.sync_with_plugins(&settings, None, rows.clone(), "")?;
            assert_eq!(
                control_text(state.control(EXTENSIONS_MORE)),
                "扩展管理，更多操作"
            );
            let menu = menu::Menu::new(state.extensions_menu(), 1., state.theme.get().light)?;
            unsafe {
                let m = menu.handle();
                assert_eq!(GetMenuItemCount(Some(m)), 3);
                for (i, id) in [MENU_IMPORT, MENU_GUIDE, MENU_FOLDER]
                    .into_iter()
                    .enumerate()
                {
                    assert_eq!(GetMenuItemID(m, i as i32), id as u32);
                    assert_eq!(GetMenuState(m, id as u32, MF_BYCOMMAND) & MF_DISABLED.0, 0);
                }
                let mut refresh = RECT::default();
                let mut more = RECT::default();
                GetWindowRect(state.control(REFRESH_CATALOG), &mut refresh)?;
                GetWindowRect(state.control(EXTENSIONS_MORE), &mut more)?;
                assert!(refresh.right < more.left);
            }
            state.extensions_choice(0)?;
            assert!(panel.next_request().is_none());
            state.extensions_choice(MENU_IMPORT)?;
            assert_eq!(panel.next_request(), Some(Request::ImportLocal));
            state.extensions_choice(MENU_GUIDE)?;
            assert_eq!(OPENED_TARGET.take().as_deref(), Some(GUIDE_URL));
            if let Some(root) = std::env::var_os("ST_SETTINGS_PREVIEW") {
                export_preview(
                    state.surface.borrow().as_ref().unwrap(),
                    std::path::PathBuf::from(root)
                        .join(if appearance == Appearance::Light {
                            "local.png"
                        } else {
                            "local-dark.png"
                        })
                        .into_os_string(),
                );
            }
        }
        menu::preview_states(|| state.extensions_menu())?;
        panel.show_imported("example.image-to-text");
        state.refresh()?;
        assert_eq!(state.plugin_rows.borrow().len(), 1);
        state.command(PLUGIN + 2, 0)?;
        assert_eq!(
            panel.next_request(),
            Some(Request::PluginToggle(local.id.clone(), false))
        );
        panel.set_plugin_activity(Some(&PluginActivity::Background));
        let busy = menu::Menu::new(state.extensions_menu(), 1., true)?;
        unsafe {
            let disabled = |id| GetMenuState(busy.handle(), id, MF_BYCOMMAND) & MF_DISABLED.0;
            assert_ne!(disabled(MENU_IMPORT as u32), 0);
            assert_eq!(disabled(MENU_GUIDE as u32), 0);
            assert_eq!(disabled(MENU_FOLDER as u32), 0);
        }
        state.extensions_choice(MENU_IMPORT)?;
        assert!(panel.next_request().is_none());
        panel.set_plugin_activity(None);
        state.page.set(Page::Ocr);
        state.command(EXTENSIONS_MORE, 0)?;
        state.extensions_choice(MENU_IMPORT)?;
        state.extensions_choice(MENU_GUIDE)?;
        assert!(OPENED_TARGET.take().is_none());
        assert!(panel.next_request().is_none());
        Ok(())
    }

    #[test]
    #[ignore = "run in a separate test process with an isolated installation directory"]
    fn extensions_more_opens_current_directory() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("本地 扩展");
        crate::data::preview_install(root.clone());
        let panel = plugin_panel()?;
        let dir = root.join("Data").join("plugins");
        for _ in 0..2 {
            panel.0.extensions_choice(MENU_FOLDER)?;
            assert!(dir.is_dir());
            assert_eq!(OPENED_TARGET.take().unwrap(), dir.to_string_lossy());
        }
        Ok(())
    }

    #[test]
    fn manual_catalog_refresh_is_available_on_both_pages_and_coalesces_clicks() -> Result<()> {
        let panel = plugin_panel()?;
        let state = &panel.0;
        for page in [Page::Extensions, Page::Ocr] {
            state.page.set(page);
            for fresh in [false, true] {
                panel.set_update_state(false, fresh, None);
                let status = if fresh {
                    ""
                } else {
                    "无法连接插件目录，请检查网络或代理后重试"
                };
                panel.sync_with_plugins(&Settings::default(), None, catalog_rows(), status)?;
                let name = if fresh {
                    "刷新插件目录"
                } else {
                    "重新检查"
                };
                assert_eq!(control_text(state.control(REFRESH_CATALOG)), name);
                if page == Page::Extensions
                    && let Some(dir) = std::env::var_os("ST_SETTINGS_PREVIEW")
                {
                    let file = if fresh {
                        "catalog-fresh.png"
                    } else {
                        "catalog-failed.png"
                    };
                    export_preview(
                        state.surface.borrow().as_ref().unwrap(),
                        std::path::PathBuf::from(dir).join(file).into_os_string(),
                    );
                }
                state.command(REFRESH_CATALOG, 0)?;
                state.command(REFRESH_CATALOG, 0)?;
                assert_eq!(panel.next_request(), Some(Request::RefreshCatalog));
                assert!(panel.next_request().is_none());
                assert!(state.catalog_checking.get() && !state.catalog_fresh.get());
            }
            panel.set_update_state(false, true, None);
            panel.set_plugin_activity(Some(&PluginActivity::Row("st.qrcode".into(), "更新中…")));
            state.command(REFRESH_CATALOG, 0)?;
            assert!(panel.next_request().is_none());
            panel.set_plugin_activity(None);
        }
        Ok(())
    }

    #[test]
    fn batch_update_controls_are_scoped_to_the_page_and_confirm_once() -> Result<()> {
        let panel = plugin_panel()?;
        let state = &panel.0;
        let mut rows = catalog_rows();
        for row in &mut rows {
            row.installed = true;
            row.update = true;
        }
        rows[3].tool.enabled = false;
        let mut s = Settings::default();
        let preview = |name: &str| {
            if let Some(dir) = std::env::var_os("ST_SETTINGS_PREVIEW") {
                export_preview(
                    state.surface.borrow().as_ref().unwrap(),
                    std::path::PathBuf::from(dir).join(name).into_os_string(),
                );
            }
        };
        panel.set_update_state(true, false, None);
        panel.sync_with_plugins(&s, None, rows.clone(), "")?;
        state.command(UPDATE_ALL, 0)?;
        assert!(panel.next_request().is_none());
        panel.set_update_state(false, true, None);
        state.refresh()?;
        preview("updates.png");
        assert_eq!(state.update_count(Category::Extension), 3);
        assert_eq!(state.update_count(Category::Ocr), 1);
        state.command(AUTO_UPDATE, 0)?;
        panel.next_request().unwrap().update(&mut s)?;
        assert!(s.plugin_updates.enabled(Category::Extension));
        assert!(!s.plugin_updates.enabled(Category::Ocr));
        panel.sync_with_plugins(&s, None, rows.clone(), "")?;
        state.command(UPDATE_ALL, 0)?;
        assert_eq!(
            panel.next_request(),
            Some(Request::UpdateAll(Category::Extension))
        );
        let list: Vec<_> = rows[1..]
            .iter()
            .map(|p| DownloadPrompt {
                id: p.id.clone(),
                name: p.name.clone(),
                profile: p.profile,
                description: p.description.clone(),
                version: semver::Version::new(0, 2, 0),
                current: Some(p.version.clone()),
                size: 344535,
                sha256: "a".repeat(64),
            })
            .collect();
        panel.confirm_updates(list.clone())?;
        preview("confirm.png");
        state.command(PROMPT_CANCEL, 0)?;
        assert!(panel.next_request().is_none());
        panel.confirm_updates(list.clone())?;
        state.command(PROMPT_ACCEPT, 0)?;
        assert_eq!(
            panel.next_request(),
            Some(Request::UpdatesConfirmed(list.clone()))
        );
        panel.confirm_updates(list.iter().cycle().take(9).cloned().collect())?;
        state.command(NEXT, 0)?;
        assert!(matches!(
            *state.prompt.borrow(),
            Some(PluginPrompt::Updates(_, 1))
        ));
        state.command(PROMPT_CANCEL, 0)?;
        panel.set_update_state(false, true, Some((Category::Extension, 2, 3)));
        panel.set_plugin_activity(Some(&PluginActivity::Row(rows[2].id.clone(), "更新中…")));
        panel.sync_with_plugins(&s, None, rows.clone(), "2/3　正在下载 截图取词 v0.2.0")?;
        preview("progress.png");
        state.command(UPDATE_ALL, 0)?;
        assert!(panel.next_request().is_none());
        panel.set_plugin_activity(None);
        panel.set_update_state(false, true, None);
        state.page.set(Page::Ocr);
        s.appearance = Appearance::Dark;
        panel.sync_with_plugins(&s, None, rows, "")?;
        preview("engines.png");
        state.command(UPDATE_ALL, 0)?;
        assert_eq!(
            panel.next_request(),
            Some(Request::UpdateAll(Category::Ocr))
        );
        state.command(AUTO_UPDATE, 0)?;
        panel.next_request().unwrap().update(&mut s)?;
        assert!(s.plugin_updates.enabled(Category::Ocr));
        assert!(s.plugin_updates.enabled(Category::Extension));
        Ok(())
    }

    #[test]
    fn download_progress_follows_only_the_active_plugin() -> Result<()> {
        let panel = plugin_panel()?;
        let state = &panel.0;
        let mut rows = catalog_rows();
        rows[0].installed = true;
        rows[1].version = semver::Version::new(1, 0, 0);
        rows[0] = rows[2].clone();
        rows[0].id = "st.demo".into();
        rows[0].name = "本地扩展".into();
        rows[0].installed = true;
        let activity = PluginActivity::Row("st.qrcode".into(), "下载中…");
        panel.set_plugin_activity(Some(&activity));
        panel.sync_with_plugins(
            &Settings::default(),
            None,
            rows.clone(),
            "正在下载并校验 二维码识别 v1.0.0…",
        )?;
        let visible =
            |id| unsafe { GetWindowLongW(state.control(id), GWL_STYLE) as u32 & WS_VISIBLE.0 != 0 };
        let check = || {
            let dc = state.surface.borrow().as_ref().unwrap().dc;
            let mut client = RECT::default();
            unsafe { GetClientRect(panel.hwnd(), &mut client).unwrap() };
            let px = |dip: i32| (dip as f32 * client.right as f32 / WIDTH as f32).round() as i32;
            let theme = state.theme.get();
            for (index, row) in state.plugin_rows.borrow().iter().enumerate() {
                if let Some(row) = row
                    && !row.installed
                {
                    let color = if row.id == "st.qrcode" {
                        theme.tint
                    } else {
                        theme.bg
                    };
                    assert_eq!(
                        unsafe { GetPixel(dc, px(713), px(167 + 58 * index as i32)) },
                        crate::popup::color(color),
                        "{}",
                        row.id
                    );
                    assert!(!visible(PLUGIN + 3 * index));
                }
            }
        };
        check();
        if let Some(dir) = std::env::var_os("ST_SETTINGS_PREVIEW") {
            export_preview(
                state.surface.borrow().as_ref().unwrap(),
                std::path::PathBuf::from(dir)
                    .join("plugin-downloading.png")
                    .into_os_string(),
            );
        }
        let demo = state
            .plugin_rows
            .borrow()
            .iter()
            .position(|row| row.as_ref().is_some_and(|r| r.id == "st.demo"))
            .unwrap();
        let toggle = PLUGIN + 3 * demo + 2;
        assert!(visible(toggle));
        state.command(toggle, 0)?;
        assert_eq!(
            panel.next_request(),
            Some(Request::PluginToggle("st.demo".into(), false))
        );
        state.command(TAB + 3, 0)?;
        check();
        state.command(PLUGIN + 3, 0)?;
        assert!(panel.next_request().is_none());
        unsafe {
            SetWindowTextW(state.control(SEARCH), w!("翻译"))?;
        }
        assert_eq!(state.plugin_rows.borrow().len(), 1);
        check();
        unsafe {
            SetWindowTextW(state.control(SEARCH), w!("二维码"))?;
        }
        check();
        panel.set_plugin_activity(None);
        panel.sync_with_plugins(&Settings::default(), None, rows.clone(), "下载失败")?;
        assert!(visible(PLUGIN));
        state.command(PLUGIN, 0)?;
        assert_eq!(
            panel.next_request(),
            Some(Request::Plugin(crate::plugins::Command::Download(
                "st.qrcode".into()
            )))
        );
        rows[1].installed = true;
        state.command(TAB, 0)?;
        panel.set_plugin_activity(Some(&PluginActivity::Row("st.qrcode".into(), "更新中…")));
        panel.sync_with_plugins(
            &Settings::default(),
            None,
            rows.clone(),
            "正在更新二维码识别…",
        )?;
        assert!(!visible(PLUGIN + 2));
        state.command(PLUGIN + 2, 0)?;
        assert!(panel.next_request().is_none());
        panel.set_plugin_activity(None);
        panel.sync_with_plugins(&Settings::default(), None, rows, "更新完成")?;
        assert!(visible(PLUGIN + 2));
        Ok(())
    }

    #[test]
    fn plugin_removal_requires_explicit_confirmation_of_the_same_version() -> Result<()> {
        let panel = plugin_panel()?;
        let state = &panel.0;
        for (index, page, appearance, backup, file) in [
            (0, Page::Ocr, Appearance::Light, true, "remove-engine"),
            (
                1,
                Page::Extensions,
                Appearance::Dark,
                false,
                "remove-extension",
            ),
        ] {
            let mut rows = catalog_rows();
            rows[index].installed = true;
            rows[index].rollback = backup;
            let plugin = rows[index].clone();
            let settings = Settings {
                appearance,
                ..Default::default()
            };
            state.page.set(page);
            panel.sync_with_plugins(&settings, None, rows.clone(), "")?;
            let open = || state.plugin_choice(plugin.clone(), 4, false);
            open()?;
            assert!(panel.busy_for_setup());
            assert_eq!(
                control_text(state.control(PROMPT_ACCEPT)),
                format!("卸载 {} v{}", plugin.name, plugin.version)
            );
            state.command(NAV, 0)?;
            assert!(state.page.get() == page && panel.next_request().is_none());
            if let Some(dir) = std::env::var_os("ST_SETTINGS_PREVIEW") {
                export_preview(
                    state.surface.borrow().as_ref().unwrap(),
                    std::path::PathBuf::from(dir)
                        .join(format!("{file}.png"))
                        .into_os_string(),
                );
            }
            assert!(state.key(&MSG {
                hwnd: state.control(PROMPT_ACCEPT),
                message: WM_KEYDOWN,
                wParam: WPARAM(VK_ESCAPE.0 as usize),
                ..Default::default()
            })?);
            assert!(!panel.busy_for_setup());
            for id in [PROMPT_CLOSE, PROMPT_CANCEL] {
                open()?;
                state.command(id, 0)?;
                assert!(state.prompt.borrow().is_none());
            }
            open()?;
            state.close()?;
            assert!(panel.next_request().is_none());
            open()?;
            let mut changed = rows.clone();
            changed[index].version.patch += 1;
            panel.sync_with_plugins(&settings, None, changed, "")?;
            state.command(PROMPT_ACCEPT, 0)?;
            assert!(panel.next_request().is_none());
            panel.sync_with_plugins(&settings, None, rows, "")?;
            open()?;
            state.command(PROMPT_ACCEPT, 0)?;
            state.command(PROMPT_ACCEPT, 0)?;
            assert_eq!(
                panel.next_request(),
                Some(Request::Plugin(crate::plugins::Command::Remove(
                    plugin.id.clone()
                )))
            );
            assert!(panel.next_request().is_none());
        }
        Ok(())
    }

    #[test]
    fn plugin_confirmation_only_dispatches_an_explicit_accept() -> Result<()> {
        let panel = plugin_panel()?;
        let state = &panel.0;
        let rows = catalog_rows();
        let visible =
            |id| unsafe { GetWindowLongW(state.control(id), GWL_STYLE) as u32 & WS_VISIBLE.0 != 0 };
        let key = |id, vk: VIRTUAL_KEY| {
            state.key(&MSG {
                hwnd: state.control(id),
                message: WM_KEYDOWN,
                wParam: WPARAM(vk.0 as usize),
                ..Default::default()
            })
        };
        for (index, appearance, update, file) in [
            (3, Appearance::Light, false, "install"),
            (0, Appearance::Dark, false, "paddle"),
            (1, Appearance::Light, true, "update"),
            (2, Appearance::Dark, true, "long"),
        ] {
            let settings = Settings {
                appearance,
                ..Default::default()
            };
            let mut items = rows.clone();
            let row = &mut items[index];
            row.installed = update;
            row.update = update;
            state.page.set(if index == 0 {
                Page::Ocr
            } else {
                Page::Extensions
            });
            let mut prompt = DownloadPrompt {
                profile: row.profile,
                id: row.id.clone(),
                name: row.name.clone(),
                description: row.description.clone(),
                version: if update {
                    semver::Version::new(1, 0, 0)
                } else {
                    row.version.clone()
                },
                current: update.then(|| row.version.clone()),
                size: if index == 0 { 25228716 } else { 327727 },
                sha256: "0".repeat(64),
            };
            if file == "long" {
                prompt.description = "这是一段很长的简介".repeat(10);
            }
            panel.sync_with_plugins(
                &settings,
                None,
                items,
                if index == 0 {
                    ""
                } else {
                    "目录已刷新，共 4 个兼容插件"
                },
            )?;
            panel.confirm_download(prompt)?;
            assert!(visible(PROMPT_CANCEL) && visible(PROMPT_ACCEPT) && visible(PROMPT_CLOSE));
            assert!(!visible(SEARCH) && !visible(NAV));
            unsafe {
                for (from, to) in [
                    (PROMPT_CANCEL, PROMPT_ACCEPT),
                    (PROMPT_ACCEPT, PROMPT_CLOSE),
                    (PROMPT_CLOSE, PROMPT_CANCEL),
                ] {
                    assert_eq!(
                        GetNextDlgTabItem(panel.hwnd(), Some(state.control(from)), false)?,
                        state.control(to)
                    );
                }
            }
            state.command(NAV, 0)?;
            assert!(panel.showing_plugins());
            assert!(panel.next_request().is_none());
            if let Some(dir) = std::env::var_os("ST_SETTINGS_PREVIEW") {
                export_preview(
                    state.surface.borrow().as_ref().unwrap(),
                    std::path::PathBuf::from(dir)
                        .join(format!("plugin-{file}.png"))
                        .into_os_string(),
                );
            }
            match file {
                "install" => assert!(key(PROMPT_CANCEL, VK_RETURN)?),
                "paddle" => assert!(key(PROMPT_ACCEPT, VK_ESCAPE)?),
                "update" => {
                    assert!(key(PROMPT_ACCEPT, VK_RETURN)?);
                    let Some(Request::DownloadConfirmed(download)) = panel.next_request() else {
                        panic!()
                    };
                    assert_eq!(download.id, "st.qrcode");
                    assert_eq!(download.version, semver::Version::new(1, 0, 0));
                }
                _ => state.command(PROMPT_CLOSE, 0)?,
            }
            assert_eq!(visible(SEARCH), index != 0);
            assert!(!visible(PROMPT_ACCEPT));
            assert!(panel.next_request().is_none());
        }
        Ok(())
    }

    thread_local! {
        pub(super) static OPENED_TARGET: Cell<Option<String>> = const { Cell::new(None) };
    }

    #[cfg(st_channel = "dev")]
    #[test]
    #[ignore = "requires a Windows desktop and ST_DEV_TEST_CONFIG"]
    fn local_plugin_controls() -> Result<()> {
        let Ok(path) = std::env::var("ST_DEV_TEST_CONFIG") else {
            return Ok(());
        };
        crate::plugins::configure(&["st".into(), "--dev-plugins".into(), path])?;
        let manager = crate::plugins::Manager::load()?;
        let s = Settings::default();
        unsafe {
            let instance = HINSTANCE(GetModuleHandleW(None)?.0);
            Window::register(instance)?;
            let panel =
                Window::new_with_role(instance, HWND::default(), false, manager.access_error())?;
            let visible =
                |id| GetWindowLongW(panel.0.control(id), GWL_STYLE) as u32 & WS_VISIBLE.0 != 0;
            panel.sync_with_plugins(&s, None, manager.rows(&s), "")?;
            assert!(!visible(AUTO_START) && !visible(RESTART_ADMIN) && !visible(ALWAYS_ADMIN));
            panel.0.navigate(Page::Extensions)?;
            assert!(panel.next_request().is_none());
            assert!(visible(RELOAD_LOCAL) && visible(PLUGIN));
            assert!(control_text(panel.0.control(PLUGIN)).ends_with("更多操作"));
            assert!(panel.0.tips.borrow().registered() >= 2);
            panel.0.key(&MSG {
                hwnd: panel.0.control(PLUGIN),
                message: WM_MOUSEMOVE,
                ..Default::default()
            })?;
            assert_eq!(panel.0.hovered.get(), Some(PLUGIN));
            panel.0.key(&MSG {
                hwnd: panel.0.control(PLUGIN),
                message: windows::Win32::UI::Controls::WM_MOUSELEAVE,
                ..Default::default()
            })?;
            assert_eq!(panel.0.hovered.get(), None);
            if let Some(dir) = std::env::var_os("ST_SETTINGS_PREVIEW") {
                export_preview(
                    panel.0.surface.borrow().as_ref().unwrap(),
                    std::path::PathBuf::from(dir)
                        .join("plugins-dev.png")
                        .into_os_string(),
                );
            }
            if let Some(dir) = std::env::var_os("ST_SETTINGS_PREVIEW") {
                let dark = Settings {
                    appearance: Appearance::Dark,
                    ..Default::default()
                };
                panel.sync_with_plugins(&dark, None, manager.rows(&s), "")?;
                export_preview(
                    panel.0.surface.borrow().as_ref().unwrap(),
                    std::path::PathBuf::from(dir)
                        .join("plugins-dev-dark.png")
                        .into_os_string(),
                );
                panel.sync_with_plugins(&s, None, manager.rows(&s), "")?;
            }
            assert!(visible(OCR_SETTINGS));
            panel.0.command(OCR_SETTINGS, 0)?;
            assert!(!visible(TOGGLE) && !visible(PIN));
            assert!(visible(OCR_ENGINE) && visible(OCR_WINDOWS) && visible(OCR_FALLBACK));
            panel.0.command(OCR_WINDOWS, 0)?;
            assert_eq!(
                panel.next_request(),
                Some(Request::Engine(OcrEngine::Windows))
            );
            panel.0.command(OCR_FALLBACK, 0)?;
            assert_eq!(panel.next_request(), Some(Request::Fallback));
            panel.0.navigate(Page::Extensions)?;
            let extensions = panel.0.plugin_rows.borrow().clone();
            for (i, row) in extensions.iter().enumerate() {
                let Some(row) = row else { continue };
                let button = PLUGIN + i * 3;
                assert_eq!(visible(CONFIGURE + i), row.configurable);
                if row.profile.capability == crate::plugins::Capability::Interactive {
                    assert!(visible(button));
                    assert!(!panel.0.managed_menu(row, true).is_empty());
                    panel.0.plugin_choice(row.clone(), 1, true)?;
                    assert!(panel.next_request().is_none());
                    continue;
                }
                assert!(visible(button));
                assert_eq!(
                    control_text(panel.0.control(button)),
                    format!("{}，更多操作", row.name)
                );
                let popup = menu::Menu::new(plugin_menu(row, true), 1., true)?;
                let menu = popup.handle();
                assert_eq!(
                    GetMenuItemCount(Some(menu)),
                    if row.id == crate::plugins::WATERMARK {
                        2
                    } else {
                        1
                    }
                );
                let mut label = [0; 32];
                let len = GetMenuStringW(menu, 0, Some(&mut label), MF_BYPOSITION);
                assert_eq!(
                    String::from_utf16_lossy(&label[..len as usize]),
                    "从图片运行…"
                );
                let choice = GetMenuItemID(menu, 0);
                panel.0.plugin_choice(row.clone(), choice as usize, true)?;
                assert_eq!(
                    panel.next_request(),
                    Some(Request::PluginImage(row.id.clone()))
                );
            }
            if let Some(i) = extensions.iter().position(|r| {
                r.as_ref()
                    .is_some_and(|r| r.id == "st.textpick" && r.configurable)
            }) {
                panel.0.command(CONFIGURE + i, 0)?;
                assert_eq!(
                    panel.next_request(),
                    Some(Request::PluginSettings("st.textpick".into()))
                );
                let preview = |name: &str| {
                    if let Some(dir) = std::env::var_os("ST_SETTINGS_PREVIEW") {
                        export_preview(
                            panel.0.surface.borrow().as_ref().unwrap(),
                            std::path::PathBuf::from(dir).join(name).into_os_string(),
                        );
                    }
                };
                preview("editor-before.png");
                panel.begin_editor_load();
                panel.0.refresh()?;
                preview("editor-waiting.png");
                assert_eq!(panel.0.editor_load.get(), EditorLoad::Waiting);
                SendMessageW(panel.hwnd(), WM_TIMER, Some(WPARAM(EDITOR_TIMER)), None);
                assert_eq!(panel.0.editor_load.get(), EditorLoad::Slow);
                preview("editor-slow.png");
                assert!(
                    visible(CONFIGURE + i) && visible(PLUGIN) && visible(RELOAD_LOCAL),
                    "读取配置时不应隐藏扩展列表的操作按钮"
                );
                panel.0.command(CONFIGURE + i, 0)?;
                assert!(panel.next_request().is_none());
                let crate::plugins::Outcome::Editor(editor) = manager.open_editor("st.textpick")?
                else {
                    panic!()
                };
                assert_eq!(editor.values["multi_pick"], "false");
                assert_eq!(editor.values["auto_copy"], "false");
                assert_eq!(editor.values["separator"], "换行");
                assert_eq!(editor.values["underline"], "true");
                assert_eq!(editor.values["notify"], "true");
                assert!(!editor.values.contains_key("ocr_engine"));
                panel.edit_plugin(editor)?;
                assert_eq!(panel.0.editor_load.get(), EditorLoad::Idle);
                assert!(!panel.0.plugin_busy());
                assert!(visible(SAVE) && !visible(TEST));
                if let Some(dir) = std::env::var_os("ST_SETTINGS_PREVIEW") {
                    export_preview(
                        panel.0.surface.borrow().as_ref().unwrap(),
                        std::path::PathBuf::from(dir)
                            .join("textpick-settings.png")
                            .into_os_string(),
                    );
                }
                panel.0.command(FIELD, 0)?;
                panel.0.command(FIELD + 1, 0)?;
                panel.0.command(SAVE, 0)?;
                let saved = configuration::load("st.textpick")?.unwrap();
                assert_eq!(saved["auto_copy"], "true");
                assert_eq!(saved["multi_pick"], "true");
                let crate::plugins::Outcome::Editor(reopened) =
                    manager.open_editor("st.textpick")?
                else {
                    panic!()
                };
                assert_eq!(reopened.values["multi_pick"], "true");
                assert_eq!(reopened.values["auto_copy"], "true");
            }
            if let Some(i) = extensions
                .iter()
                .position(|r| r.as_ref().is_some_and(|r| r.id == "st.translate"))
            {
                panel.0.command(CONFIGURE + i, 0)?;
                assert_eq!(
                    panel.next_request(),
                    Some(Request::PluginSettings("st.translate".into()))
                );
                panel.begin_editor_load();
                let crate::plugins::Outcome::Editor(editor) =
                    manager.open_editor("st.translate")?
                else {
                    panic!()
                };
                panel.edit_plugin(editor)?;
                SendMessageW(panel.hwnd(), WM_TIMER, Some(WPARAM(EDITOR_TIMER)), None);
                assert_eq!(panel.0.editor_load.get(), EditorLoad::Idle);
                assert!(visible(INPUT) && visible(TEST) && visible(SAVE) && !visible(PLUGIN));
                if let Some(dir) = std::env::var_os("ST_SETTINGS_PREVIEW") {
                    export_preview(
                        panel.0.surface.borrow().as_ref().unwrap(),
                        std::path::PathBuf::from(dir)
                            .join("translate-settings.png")
                            .into_os_string(),
                    );
                }
                if let Some(dir) = std::env::var_os("ST_SETTINGS_PREVIEW") {
                    let dark = Settings {
                        appearance: Appearance::Dark,
                        ..Default::default()
                    };
                    panel.sync_with_plugins(&dark, None, manager.rows(&s), "")?;
                    export_preview(
                        panel.0.surface.borrow().as_ref().unwrap(),
                        std::path::PathBuf::from(dir)
                            .join("translate-settings-dark.png")
                            .into_os_string(),
                    );
                    panel.sync_with_plugins(&s, None, manager.rows(&s), "")?;
                }
                let topmost =
                    || GetWindowLongW(panel.hwnd(), GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0 != 0;
                panel.raise_for_capture()?;
                assert!(topmost());
                panel.0.command(SAVE, 0)?;
                assert!(topmost());
                assert!(panel.0.editor.borrow().as_ref().unwrap().failed);
                SetWindowTextW(panel.0.control(INPUT), w!("http://127.0.0.1:8080/v1"))?;
                SetWindowTextW(panel.0.control(INPUT + 1), w!("synthetic-key"))?;
                SendMessageW(
                    panel.0.control(INPUT + 1),
                    EM_SETMODIFY,
                    Some(WPARAM(1)),
                    None,
                );
                assert!(panel.plugin_values(ConfigAction::Fetch(2)).is_some());
                SetWindowTextW(panel.0.control(INPUT + 2), w!("example-model"))?;
                panel.0.command(FIELD + 6, 0)?;
                panel.0.command(SAVE, 0)?;
                assert!(!topmost());
                assert!(!visible(INPUT) && visible(PLUGIN));
                assert!(control_text(panel.0.control(INPUT + 1)).is_empty());
                let values = configuration::load("st.translate")?.unwrap();
                assert_eq!(values["input_target"], "英语");
                assert_eq!(values["auto_replace"], "false");
                assert_eq!(values["model"], "example-model");
                let crate::plugins::Outcome::Editor(editor) =
                    manager.open_editor("st.translate")?
                else {
                    panic!()
                };
                panel.edit_plugin(editor)?;
                panel.raise_for_capture()?;
                assert!(topmost());
                SetWindowTextW(panel.0.control(INPUT), w!("https://example.com/v1"))?;
                assert!(panel.plugin_values(ConfigAction::Test).is_none());
                panel.0.command(CANCEL, 0)?;
                assert!(!topmost());
                assert_eq!(
                    configuration::load("st.translate")?.unwrap()["base_url"],
                    "http://127.0.0.1:8080/v1"
                );
            }
            if manager.outputs_image("st.watermark") {
                let crate::plugins::Outcome::Editor(editor) =
                    manager.open_editor("st.watermark")?
                else {
                    panic!()
                };
                panel.edit_plugin(editor)?;
                assert!(visible(INPUT) && visible(SAVE) && !visible(TEST));
                assert_eq!(control_text(panel.0.control(INPUT)), "仅供预览");
                let preview = |name: &str| -> Result<()> {
                    if let Some(dir) = std::env::var_os("ST_SETTINGS_PREVIEW") {
                        let surface = panel.0.surface.borrow();
                        let surface = surface.as_ref().unwrap();
                        export_preview(
                            surface,
                            std::path::PathBuf::from(dir)
                                .join(format!("watermark-{name}.png"))
                                .into_os_string(),
                        );
                    }
                    Ok(())
                };
                let choose = |field, option| panel.0.command(choice_id(field, option), 0);
                let selected = |field, option| {
                    control_text(panel.0.control(choice_id(field, option))).ends_with("已选中")
                };
                assert!(selected(2, 5) && visible(FIELD + 1));
                assert!(visible(INPUT + 5) && visible(FIELD + 5));
                assert_eq!(control_text(panel.0.control(INPUT + 5)), "自动");
                preview("settings")?;
                choose(2, 4)?;
                assert!(!visible(choice_id(3, 0)));
                preview("center-settings")?;
                let arrow = |from, key: VIRTUAL_KEY, to| -> Result<()> {
                    assert!(panel.0.key(&MSG {
                        hwnd: panel.0.control(choice_id(2, from)),
                        message: WM_KEYDOWN,
                        wParam: WPARAM(key.0 as usize),
                        ..Default::default()
                    })?);
                    assert!(selected(2, to));
                    Ok(())
                };
                arrow(4, VK_UP, 1)?;
                arrow(1, VK_LEFT, 0)?;
                arrow(0, VK_LEFT, 2)?;
                arrow(2, VK_DOWN, 5)?;
                arrow(5, VK_LEFT, 4)?;
                let mut before = RECT::default();
                GetWindowRect(panel.0.control(choice_id(2, 7)), &mut before)?;
                choose(2, 7)?;
                let mut after = RECT::default();
                GetWindowRect(panel.0.control(choice_id(2, 7)), &mut after)?;
                assert_eq!(before, after);
                assert!(visible(choice_id(3, 0)));
                choose(3, 2)?;
                panel.0.command(FIELD + 1, 0)?;
                assert!(visible(choice_id(2, 4)) && visible(choice_id(3, 0)) && visible(INPUT + 5));
                assert!(!visible(choice_id(6, 0)) && !visible(choice_id(7, 0)));
                preview("hidden")?;
                panel.0.command(FIELD + 1, 0)?;
                assert!(visible(choice_id(6, 0)) && visible(choice_id(7, 0)));
                assert!(selected(3, 2));
                if std::env::var_os("ST_SETTINGS_PREVIEW").is_some() {
                    let dark = Settings {
                        appearance: Appearance::Dark,
                        ..Default::default()
                    };
                    panel.sync_with_plugins(&dark, None, manager.rows(&s), "")?;
                    preview("tile-dark")?;
                    panel.sync_with_plugins(&s, None, manager.rows(&s), "")?;
                }
                SetWindowTextW(panel.0.control(INPUT), w!("内部资料"))?;
                for invalid in [w!(""), w!("300")] {
                    SetWindowTextW(panel.0.control(INPUT + 5), invalid)?;
                    panel.0.command(SAVE, 0)?;
                    assert!(panel.0.editor.borrow().as_ref().unwrap().failed);
                }
                SetWindowTextW(panel.0.control(INPUT + 5), w!("35"))?;
                assert!(panel.0.key(&MSG {
                    hwnd: panel.0.control(choice_id(4, 0)),
                    message: WM_KEYDOWN,
                    wParam: WPARAM(VK_RIGHT.0 as usize),
                    ..Default::default()
                })?);
                assert!(selected(4, 1));
                choose(6, 4)?;
                choose(7, 1)?;
                panel.0.command(SAVE, 0)?;
                assert!(panel.0.choice_controls.borrow().is_empty());
                let values = configuration::load("st.watermark")?.unwrap();
                for (key, value) in [
                    ("text", "内部资料"),
                    ("position", "平铺"),
                    ("spacing", "宽松"),
                    ("angle", "水平"),
                    ("size", "35"),
                    ("color", "蓝色"),
                    ("opacity", "25%"),
                    ("hidden", "false"),
                ] {
                    assert_eq!(values[key], value);
                }
                let crate::plugins::Outcome::Editor(editor) =
                    manager.open_editor("st.watermark")?
                else {
                    panic!()
                };
                panel.edit_plugin(editor)?;
                assert!(selected(2, 7) && selected(3, 2));
                choose(3, 0)?;
                panel.0.command(CANCEL, 0)?;
                assert!(panel.0.choice_controls.borrow().is_empty());
                assert_eq!(configuration::load("st.watermark")?.unwrap(), values);
            }
            panel.0.command(RELOAD_LOCAL, 0)?;
            assert_eq!(
                panel.next_request(),
                Some(Request::Plugin(crate::plugins::Command::ReloadLocal))
            );
        }
        Ok(())
    }

    fn check_navigation_focus(panel: &Window) -> Result<()> {
        let hwnd = panel.hwnd();
        let general = panel.0.control(NAV);
        let keys = panel.0.control(NAV + 1);
        // Paint the native child too. The panel's backing surface alone
        // doesn't include the overlay drawn by WM_DRAWITEM.
        let check = |button: HWND, name: &str, visible: bool| -> Result<()> {
            unsafe {
                assert_eq!(GetFocus(), button, "{name}");
                let mut rect = RECT::default();
                GetClientRect(button, &mut rect)?;
                let surface = Surface::new(SIZE {
                    cx: rect.right,
                    cy: rect.bottom,
                })?;
                SendMessageW(
                    button,
                    WM_PRINTCLIENT,
                    Some(WPARAM(surface.dc.0 as usize)),
                    Some(LPARAM(PRF_CLIENT as isize)),
                );
                if let Some(dir) = std::env::var_os("ST_SETTINGS_PREVIEW") {
                    export_preview(
                        &surface,
                        std::path::PathBuf::from(dir)
                            .join(format!("{name}.png"))
                            .into_os_string(),
                    );
                }
                let ring = (0..rect.bottom / 4).any(|y| {
                    GetPixel(surface.dc, rect.right / 2, y) == crate::popup::color(paint::FOCUS)
                });
                assert_eq!(ring, visible, "{name}");
            }
            Ok(())
        };
        panel.show(Page::General)?;
        check(general, "initial", false)?;
        let tab = MSG {
            hwnd: general,
            message: WM_KEYDOWN,
            wParam: WPARAM(VK_TAB.0 as usize),
            ..Default::default()
        };
        assert!(!panel.handle_key(&tab));
        unsafe {
            assert!(IsDialogMessageW(hwnd, &tab).as_bool());
        }
        check(keys, "keyboard", true)?;
        unsafe {
            let previous = GetNextDlgTabItem(hwnd, Some(keys), true)?;
            let _ = SetFocus(Some(previous));
        }
        check(general, "backward", true)?;
        let mut pointer = MSG {
            hwnd: general,
            message: WM_MOUSEMOVE,
            pt: tab.pt,
            ..Default::default()
        };
        assert!(!panel.handle_key(&pointer));
        check(general, "stationary", true)?;
        pointer.pt.x += 5;
        assert!(!panel.handle_key(&pointer));
        check(general, "hover", false)?;
        assert!(!panel.handle_key(&tab));
        assert!(!panel.handle_key(&MSG {
            hwnd: general,
            message: WM_LBUTTONDOWN,
            ..Default::default()
        }));
        check(general, "mouse", false)?;
        assert!(!panel.handle_key(&tab));
        panel.show(Page::General)?;
        check(general, "reopened", false)?;
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
        Ok(())
    }

    #[test]
    fn extension_keys_record_transfer_cancel_and_release() -> Result<()> {
        let panel = plugin_panel()?;
        let mut s = Settings::default();
        let mut row = catalog_rows().remove(2);
        row.installed = true;
        row.tool.enabled = true;
        panel.0.page.set(Page::Keys);
        panel.sync_with_plugins(&s, None, vec![row.clone()], "")?;
        assert!(
            unsafe { GetWindowLongW(panel.0.control(EXTENSION_KEYS), GWL_STYLE) } as u32
                & WS_VISIBLE.0
                != 0
        );
        for (global, vk) in [
            (false, VK_F10),
            (true, VK_F11),
            (true, VK_ESCAPE),
            (false, VK_DELETE),
        ] {
            panel.0.record_binding(&row, global)?;
            assert!(panel.0.key(&MSG {
                message: WM_HOTKEY,
                lParam: LPARAM((vk.0 as isize) << 16),
                ..Default::default()
            })?);
            if vk == VK_ESCAPE {
                assert!(panel.next_request().is_none());
                continue;
            }
            panel.next_request().unwrap().update(&mut s)?;
            panel.sync_with_plugins(&s, None, vec![row.clone()], "")?;
        }
        assert_eq!(s.binding(&row.id).capture, "");
        assert_eq!(s.binding(&row.id).global, "F11");
        let mut keys = crate::extension_keys::Global::default();
        let hwnd = panel.hwnd();
        let chord = super::super::parse_hotkey("Ctrl+Shift+Alt+F23")?.unwrap();
        let occupied = super::super::parse_hotkey("Ctrl+Shift+Alt+F24")?.unwrap();
        unsafe {
            RegisterHotKey(Some(hwnd), 900, occupied.modifiers, occupied.key)?;
        }
        keys.sync(hwnd, &[(row.id.clone(), chord)], true)?;
        assert!(
            keys.sync(hwnd, &[("second".into(), occupied)], true)
                .is_err()
        );
        assert_eq!(keys.resolve(0x3000), Some(row.id));
        keys.sync(hwnd, &[("second".into(), chord)], true)?;
        assert_eq!(keys.resolve(0x3000).as_deref(), Some("second"));
        keys.clear(hwnd);
        unsafe {
            UnregisterHotKey(Some(hwnd), 900)?;
            RegisterHotKey(Some(hwnd), 901, chord.modifiers, chord.key)?;
            UnregisterHotKey(Some(hwnd), 901)?;
        }
        Ok(())
    }

    #[test]
    fn automatic_order_moves_and_removes_without_duplicates() -> Result<()> {
        let mut s = Settings::default();
        for (id, step) in [("one", 0), ("two", 0), ("two", -1), ("two", -1)] {
            Request::Automatic(id.into(), step).update(&mut s)?;
        }
        assert_eq!(s.automatic, ["two", "one"]);
        Request::Automatic("two".into(), 1).update(&mut s)?;
        assert_eq!(s.automatic, ["one", "two"]);
        s.replace_extension("one", None);
        assert_eq!(s.automatic, ["two"]);
        Ok(())
    }

    #[test]
    fn history_shortcut_records_clears_and_resets_independently() -> Result<()> {
        let panel = plugin_panel()?;
        panel.0.page.set(Page::Keys);
        let mut options = Settings::default();
        panel.sync(&options, None)?;
        if let Some(dir) = std::env::var_os("ST_SETTINGS_PREVIEW") {
            export_preview(
                panel.0.surface.borrow().as_ref().unwrap(),
                std::path::PathBuf::from(dir)
                    .join("hotkeys.png")
                    .into_os_string(),
            );
        }
        for (id, expected) in [
            (RECORD, "F10"),
            (CLEAR_KEY, ""),
            (DEFAULT_KEY, crate::channel::ID.history),
        ] {
            let control = panel.0.control(id + crate::HISTORY_INDEX);
            unsafe {
                assert_ne!(GetWindowLongW(control, GWL_STYLE) as u32 & WS_VISIBLE.0, 0);
                SendMessageW(control, BM_CLICK, None, None);
            }
            if id == RECORD {
                assert!(panel.handle_key(&MSG {
                    message: WM_HOTKEY,
                    lParam: LPARAM((VK_F10.0 as isize) << 16),
                    ..Default::default()
                }));
            }
            panel.next_request().unwrap().update(&mut options)?;
            assert_eq!(options.history_hotkey, expected);
            assert_eq!(options.selection_hotkey, "Ctrl+Alt+T");
            panel.sync(&options, None)?;
        }
        Ok(())
    }

    #[test]
    fn invalid_or_conflicting_edits_are_rejected() {
        let s = Settings::default();
        for change in [
            Request::Limit(LIMIT, "501".into()),
            Request::Limit(DAYS, "0".into()),
            Request::Limit(CAPACITY, "18000".into()),
            Request::Limit(DAYS, "".into()),
            Request::Hotkey(1, s.capture_hotkey.clone()),
            Request::Hotkey(0, "A".into()),
            Request::Hotkey(2, s.pin_hotkey.clone()),
            Request::Hotkey(2, s.selection_hotkey.clone()),
            Request::Hotkey(3, s.pin_hotkey.clone()),
        ] {
            assert!(change.update(&mut s.clone()).is_err())
        }
        let mut s = s;
        s.clipboard_history = true;
        assert!(
            Request::Hotkey(0, crate::channel::ID.clipboard.into())
                .update(&mut s)
                .is_err()
        );
        assert_eq!(
            hotkey_name(65, MOD_SHIFT | MOD_CONTROL).as_deref(),
            Some("Ctrl+Shift+A")
        );
        assert_eq!(hotkey_name(65, HOT_KEY_MODIFIERS(0)), None);
    }

    #[test]
    fn successive_changes_preserve_other_settings() -> Result<()> {
        let mut s = Settings::default();
        Request::Hotkey(2, "Alt+F9".into()).update(&mut s)?;
        assert_eq!(s.history_hotkey, "Alt+F9");
        assert_eq!(s.selection_hotkey, "Ctrl+Alt+T");
        Request::Limit(LIMIT, "100".into()).update(&mut s)?;
        Request::Directory("D:\\截图".into()).update(&mut s)?;
        Request::Format(Format::Jpeg).update(&mut s)?;
        Request::Pin(0).update(&mut s)?;
        Request::Restore.update(&mut s)?;
        Request::AlwaysAdmin.update(&mut s)?;
        Request::Appearance(Appearance::Dark).update(&mut s)?;
        assert!(s.run_as_admin);
        assert!(!s.appearance.light());
        Request::Toggle(4).update(&mut s)?;
        assert_eq!(s.format, Format::Jpeg);
        assert_eq!(s.history_limit, 100);
        assert_eq!(s.save_directory, "D:\\截图");
        assert!(!s.restore_pins && s.clipboard_history && !s.extensions.ocr.pinned);
        Request::Defaults.update(&mut s)?;
        assert_eq!(s, Settings::default());
        Ok(())
    }

    #[test]
    #[ignore = "requires a Windows desktop"]
    fn render_settings_and_test_controls() -> Result<()> {
        if let Some(dir) = std::env::var_os("ST_PREVIEW_INSTALL_DIR") {
            crate::data::preview_install(dir.into());
        }
        unsafe {
            let instance = HINSTANCE(GetModuleHandleW(None)?.0);
            Window::register(instance)?;
            let panel = Window::new_with_role(instance, HWND::default(), false, None)?;
            let hwnd = panel.hwnd();
            let mut settings = Settings::default();
            let control = |id| panel.0.control(id);
            let visible = |id| GetWindowLongW(control(id), GWL_STYLE) as u32 & WS_VISIBLE.0 != 0;
            let click = |id| {
                assert!(visible(id), "control {id}");
                SendMessageW(control(id), BM_CLICK, None, None);
            };
            panel.sync(&settings, Some((0, 0)))?;
            check_navigation_focus(&panel)?;
            assert!(panel.0.theme.get().light);
            for (choice, light, suffix) in [
                (Appearance::System, icon::light_apps(), "-system"),
                (Appearance::Dark, false, "-dark"),
                (Appearance::Light, true, ""),
            ] {
                click(NAV);
                click(APPEARANCE + choice as usize);
                let request = panel.next_request().unwrap();
                assert_eq!(request, Request::Appearance(choice));
                request.update(&mut settings)?;
                panel.sync(&settings, Some((0, 0)))?;
                // Keep previews independent of the test executable's path.
                panel.0.startup.set(Some(startup::Status::Off));
                let theme = Theme::new(light);
                assert_eq!(panel.0.theme.get().light, light);
                let dc = panel.0.surface.borrow().as_ref().unwrap().dc;
                assert_eq!(GetPixel(dc, 3, 3), crate::popup::color(theme.bg));
                let saved = SaveDC(dc);
                SendMessageW(
                    hwnd,
                    WM_CTLCOLOREDIT,
                    Some(WPARAM(dc.0 as usize)),
                    Some(LPARAM(control(DIRECTORY).0 as isize)),
                );
                assert_eq!(GetTextColor(dc), crate::popup::color(theme.text));
                assert_eq!(GetBkColor(dc), crate::popup::color(theme.bg));
                let _ = RestoreDC(dc, saved);
                let preview = |name: &str| {
                    if let Some(dir) = std::env::var_os("ST_SETTINGS_PREVIEW") {
                        let path =
                            std::path::PathBuf::from(dir).join(format!("{name}{suffix}.png"));
                        export_preview(
                            panel.0.surface.borrow().as_ref().unwrap(),
                            path.into_os_string(),
                        );
                    }
                };
                for (i, name) in [
                    "settings",
                    "hotkeys",
                    "history",
                    "extensions",
                    "ocr",
                    "about",
                ]
                .iter()
                .enumerate()
                {
                    click(NAV + i);
                    assert_eq!(panel.0.page.get() as usize, i);
                    if i == Page::Extensions as usize || i == Page::Ocr as usize {
                        assert_eq!(panel.next_request(), Some(Request::RefreshCatalog));
                    }
                    assert!(panel.next_request().is_none());
                    preview(name);
                }
                let key = |key: VIRTUAL_KEY| {
                    assert!(panel.handle_key(&MSG {
                        hwnd: control(BACK),
                        message: WM_KEYDOWN,
                        wParam: WPARAM(key.0 as usize),
                        ..Default::default()
                    }));
                };
                click(CHANGELOG);
                assert!(panel.0.page.get() == Page::About);
                assert!(visible(BACK));
                for id in [CHANGELOG, REPOSITORY, CHECK_APP, DOWNLOAD_APP] {
                    assert!(!visible(id));
                }
                let scroll = || panel.0.changelog.get().unwrap();
                assert!(scroll().limit > 0.);
                assert_eq!(scroll().offset, 0.);
                preview("changelog");
                SendMessageW(
                    control(BACK),
                    WM_MOUSEWHEEL,
                    Some(WPARAM((-120i16 as u16 as usize) << 16)),
                    None,
                );
                assert!(scroll().offset > 0.);
                key(VK_END);
                key(VK_DOWN);
                assert_eq!(scroll().offset, scroll().limit);
                preview("changelog-bottom");
                key(VK_PRIOR);
                assert!(scroll().offset < scroll().limit);
                key(VK_HOME);
                assert_eq!(scroll().offset, 0.);
                let mut rect = RECT::default();
                GetClientRect(hwnd, &mut rect)?;
                let px = |v: f32| (v * rect.right as f32 / WIDTH as f32).round() as isize;
                let pointer = |message, y| {
                    let coords = LPARAM((px(y) << 16) | px(changelog::TRACK));
                    SendMessageW(hwnd, message, None, Some(coords));
                };
                pointer(WM_LBUTTONDOWN, changelog::TOP + 8.);
                assert_eq!(GetCapture(), hwnd);
                pointer(WM_MOUSEMOVE, changelog::TOP + changelog::HEIGHT);
                assert_eq!(scroll().offset, scroll().limit);
                pointer(WM_LBUTTONUP, changelog::TOP + changelog::HEIGHT);
                assert_ne!(GetCapture(), hwnd);
                key(VK_ESCAPE);
                assert!(visible(CHANGELOG) && !visible(BACK));
                click(CHANGELOG);
                key(VK_NEXT);
                click(BACK);
                assert!(visible(REPOSITORY) && !visible(BACK));
                click(CHANGELOG);
                assert_eq!(scroll().offset, 0.);
                click(NAV);
                click(NAV + Page::About as usize);
                assert!(panel.0.changelog.get().is_none());
                assert!(visible(CHANGELOG));
            }
            assert_eq!(
                control_text(control(REPOSITORY)),
                "在 GitHub 上查看 ST 源码"
            );
            assert_eq!(control_text(control(CHANGELOG)), "更新日志");
            click(REPOSITORY);
            assert_eq!(
                OPENED_TARGET.take().as_deref(),
                Some("https://github.com/wannong719-ui/st")
            );
            assert_eq!(visible(CHECK_APP), crate::channel::STABLE);
            assert!(!visible(DOWNLOAD_APP));
            if crate::channel::STABLE {
                let preview = |name: &str| {
                    if let Some(dir) = std::env::var_os("ST_SETTINGS_PREVIEW") {
                        export_preview(
                            panel.0.surface.borrow().as_ref().unwrap(),
                            std::path::PathBuf::from(dir)
                                .join(format!("about-{name}.png"))
                                .into_os_string(),
                        );
                    }
                };
                // Exercise the same completion message as the network worker without requiring GitHub.
                for (name, status, action) in [
                    ("unpublished", updates::Status::Unpublished, None),
                    (
                        "signed",
                        updates::Status::Available {
                            tag: "v1.0.0".into(),
                            package: Some(updates::Package::detached(4567)),
                        },
                        Some("立即更新"),
                    ),
                    (
                        "ready",
                        updates::Status::Ready("更新已就绪，正在准备重启"),
                        None,
                    ),
                    (
                        "available",
                        updates::Status::Available {
                            tag: "v0.2.0".into(),
                            package: None,
                        },
                        Some("查看版本"),
                    ),
                    (
                        "no-asset",
                        updates::Status::Available {
                            tag: "v0.2.0".into(),
                            package: None,
                        },
                        Some("查看版本"),
                    ),
                    (
                        "restricted",
                        updates::Status::Unavailable("更新请求被拒绝，请稍后重试"),
                        Some("浏览器下载"),
                    ),
                    (
                        "failed",
                        updates::Status::Failed("无法连接更新服务器，请检查网络后重试"),
                        None,
                    ),
                ] {
                    let (tx, rx) = channel();
                    panel.0.update_pending.replace(Some(rx));
                    assert!(panel.busy_for_setup());
                    panel.0.refresh()?;
                    assert!(!visible(CHECK_APP) && !visible(DOWNLOAD_APP));
                    if name == "ready" {
                        tx.send(updates::Status::Downloading(48)).unwrap();
                        SendMessageW(hwnd, WM_UPDATE_READY, None, None);
                        assert!(!visible(CHECK_APP) && !visible(DOWNLOAD_APP));
                        preview("progress");
                    }
                    if name == "signed" {
                        click(CHANGELOG);
                    }
                    tx.send(status).unwrap();
                    SendMessageW(hwnd, WM_UPDATE_READY, None, None);
                    if name == "signed" {
                        assert!(!visible(CHECK_APP) && !visible(DOWNLOAD_APP));
                        click(BACK);
                    }
                    assert_eq!(panel.busy_for_setup(), name == "ready");
                    assert_eq!(visible(CHECK_APP), name != "ready");
                    assert_eq!(visible(DOWNLOAD_APP), action.is_some());
                    if let Some(label) = action {
                        assert_eq!(control_text(control(DOWNLOAD_APP)), label)
                    }
                    preview(name);
                    if name == "restricted" {
                        click(DOWNLOAD_APP);
                        assert_eq!(
                            OPENED_TARGET.take().as_deref(),
                            Some("https://github.com/wannong719-ui/st/releases/latest")
                        );
                    }
                    if name == "ready" {
                        assert!(panel.ready_to_install());
                        assert!(panel.next_request().is_none());
                    }
                }
                assert_eq!(control_text(control(CHECK_APP)), "重试");
                if std::env::var_os("ST_TEST_GITHUB").is_some() {
                    click(CHECK_APP);
                    let start = std::time::Instant::now();
                    while panel.0.update_pending.borrow().is_some() {
                        assert!(start.elapsed() < std::time::Duration::from_secs(45));
                        let mut msg = MSG::default();
                        if PeekMessageW(
                            &mut msg,
                            Some(hwnd),
                            WM_UPDATE_READY,
                            WM_UPDATE_READY,
                            PM_REMOVE,
                        )
                        .as_bool()
                        {
                            DispatchMessageW(&msg);
                        } else {
                            std::thread::sleep(std::time::Duration::from_millis(10));
                        }
                    }
                    println!("GitHub check: {}", panel.0.update.borrow().message());
                    assert!(!matches!(
                        *panel.0.update.borrow(),
                        updates::Status::Failed(_)
                            | updates::Status::Unavailable(_)
                            | updates::Status::Idle
                    ));
                    preview("live");
                }
            } else {
                panel.0.command(CHECK_APP, 0)?;
                panel.0.command(DOWNLOAD_APP, 0)?;
                assert!(panel.0.update_pending.borrow().is_none());
            }
            click(NAV);
            assert!(
                visible(DIRECTORY)
                    && !visible(SEARCH)
                    && !visible(REPOSITORY)
                    && !visible(CHANGELOG)
            );
            click(RESTART_ADMIN);
            assert_eq!(panel.next_request(), Some(Request::RestartAdmin));
            click(ALWAYS_ADMIN);
            assert_eq!(panel.next_request(), Some(Request::AlwaysAdmin));
            if crate::channel::DEV {
                assert!(!visible(AUTO_START));
            } else {
                click(AUTO_START);
                assert_eq!(
                    panel.next_request(),
                    Some(Request::AutoStart(
                        panel.0.startup.get() != Some(startup::Status::On)
                    ))
                );
            }
            assert!(!visible(FORMAT + 2));
            click(FORMAT);
            assert_eq!(panel.next_request(), Some(Request::Format(Format::Png)));
            click(FORMAT + 1);
            assert_eq!(panel.next_request(), Some(Request::Format(Format::Jpeg)));
            click(NAV + 1);
            click(CLEAR_KEY + 2);
            assert_eq!(
                panel.next_request(),
                Some(Request::Hotkey(2, String::new()))
            );
            click(DEFAULT_KEY + 2);
            assert_eq!(
                panel.next_request(),
                Some(Request::Hotkey(2, crate::channel::ID.history.into()))
            );
            click(DEFAULT_KEY + 3);
            assert_eq!(
                panel.next_request(),
                Some(Request::Hotkey(3, "Ctrl+Alt+T".into()))
            );
            click(RECORD + 2);
            assert!(panel.handle_key(&MSG {
                message: WM_HOTKEY,
                lParam: LPARAM((VK_F10.0 as isize) << 16),
                ..Default::default()
            }));
            assert_eq!(panel.next_request(), Some(Request::Hotkey(2, "F10".into())));
            click(RECORD + 1);
            let key = |vk: VIRTUAL_KEY| MSG {
                message: WM_KEYDOWN,
                hwnd: control(RECORD + 1),
                wParam: WPARAM(vk.0 as usize),
                ..Default::default()
            };
            assert!(panel.handle_key(&key(VK_ESCAPE)));
            assert!(panel.next_request().is_none());
            click(RECORD + 1);
            assert!(panel.handle_key(&MSG {
                message: WM_HOTKEY,
                lParam: LPARAM((b'A' as isize) << 16),
                ..Default::default()
            }));
            assert!(panel.0.feedback.borrow().is_some());
            assert!(panel.next_request().is_none());
            click(RECORD + 1);
            assert!(panel.handle_key(&MSG {
                message: WM_HOTKEY,
                lParam: LPARAM((VK_F8.0 as isize) << 16),
                ..Default::default()
            }));
            assert_eq!(panel.next_request(), Some(Request::Hotkey(1, "F8".into())));
            click(NAV + 2);
            assert!(visible(DAYS) && !visible(CLEAR_HISTORY));
            click(HISTORY);
            panel.next_request().unwrap().update(&mut settings)?;
            panel.sync(&settings, Some((1, 124)))?;
            assert!(!visible(DAYS) && visible(CLEAR_HISTORY));
            click(CLIPBOARD);
            assert_eq!(panel.next_request(), Some(Request::Toggle(4)));
            click(NAV + 3);
            assert!(visible(PIN) && visible(TOGGLE + 4) && visible(OCR_SETTINGS));
            assert_eq!(panel.next_request(), Some(Request::RefreshCatalog));
            assert!(GetDlgItem(Some(hwnd), RELOAD_LOCAL as i32).is_err());
            click(NAV + 3);
            panel.0.refresh()?;
            panel.0.command(RELOAD_LOCAL, 0)?;
            assert!(panel.next_request().is_none());
            click(TAB + 3);
            assert!(!visible(TOGGLE) && !visible(TOGGLE + 4));
            assert!(GetDlgItem(Some(hwnd), (TOGGLE + 6) as i32).is_err());
            SetWindowTextW(control(SEARCH), w!("OCR"))?;
            click(RESET);
            SetWindowTextW(control(SEARCH), w!("Alt + V"))?;
            assert!(visible(TOGGLE + 4) && !visible(TOGGLE));
            click(TOGGLE + 4);
            assert_eq!(panel.next_request(), Some(Request::Toggle(4)));
            SetWindowTextW(control(SEARCH), w!("OCR"))?;
            assert!(visible(PIN) && visible(OCR_SETTINGS));
            click(PIN);
            assert_eq!(panel.next_request(), Some(Request::Pin(0)));
            click(TOGGLE);
            panel.next_request().unwrap().update(&mut settings)?;
            assert!(!settings.extensions.ocr.enabled);
            settings.history_enabled = true;
            panel.sync(&settings, None)?;
            assert!(visible(TOGGLE) && !visible(PIN) && visible(OCR_SETTINGS));
            click(OCR_SETTINGS);
            assert_eq!(panel.next_request(), Some(Request::RefreshCatalog));
            assert!(!visible(TOGGLE) && !visible(PIN) && !visible(OCR_SETTINGS));
            assert!(visible(OCR_WINDOWS));
            panel.0.command(TOGGLE, 0)?;
            assert!(panel.next_request().is_none());
            let row = crate::plugins::Row {
                local: None,
                profile: crate::plugins::Profile::fixture("st.qrcode"),
                id: "st.qrcode".into(),
                configurable: false,
                name: "二维码识别".into(),
                description: "在本机读取截图中的二维码".into(),
                version: semver::Version::new(1, 0, 0),
                installed: true,
                update: false,
                rollback: false,
                tool: Default::default(),
            };
            // A catalog entry alone must never appear as an installed engine.
            click(NAV + Page::Ocr as usize);
            let mut paddle = catalog_rows().remove(0);
            let mut ocr = settings.clone();
            ocr.extensions.ocr.enabled = true;
            ocr.ocr_engine = OcrEngine::PaddleOcr;
            let check_windows = || {
                assert!(visible(OCR_WINDOWS));
                assert_eq!(control_text(control(OCR_WINDOWS)), "Windows OCR，已选中");
                assert!(!visible(OCR_FALLBACK));
            };
            panel.sync_with_plugins(&ocr, None, vec![paddle.clone()], "")?;
            assert!(!visible(OCR_ENGINE));
            check_windows();
            panel.0.command(OCR_ENGINE, 0)?;
            panel.0.command(OCR_FALLBACK, 0)?;
            assert!(panel.next_request().is_none());
            paddle.installed = true;
            paddle.update = true;
            panel.sync_with_plugins(&ocr, None, vec![paddle.clone()], "")?;
            assert!(visible(OCR_ENGINE) && visible(OCR_FALLBACK));
            assert_eq!(control_text(control(OCR_ENGINE)), "PaddleOCR，已选中");
            if let Some(dir) = std::env::var_os("ST_SETTINGS_PREVIEW") {
                export_preview(
                    panel.0.surface.borrow().as_ref().unwrap(),
                    std::path::PathBuf::from(dir)
                        .join("ocr-installed.png")
                        .into_os_string(),
                );
            }
            click(OCR_WINDOWS);
            panel.next_request().unwrap().update(&mut ocr)?;
            panel.sync_with_plugins(&ocr, None, vec![paddle.clone()], "")?;
            assert!(visible(OCR_ENGINE));
            check_windows();
            click(OCR_ENGINE);
            panel.next_request().unwrap().update(&mut ocr)?;
            paddle.tool.enabled = false;
            panel.sync_with_plugins(&ocr, None, vec![paddle], "")?;
            assert!(visible(OCR_ENGINE));
            check_windows();
            panel.sync(&ocr, None)?;
            assert!(!visible(OCR_ENGINE));
            check_windows();
            assert_eq!(ocr.ocr_engine, OcrEngine::PaddleOcr);
            click(NAV + Page::Extensions as usize);
            assert_eq!(panel.next_request(), Some(Request::RefreshCatalog));
            SetWindowTextW(control(SEARCH), w!(""))?;
            // Fill the first page before testing the next page.
            {
                let mut plugins = vec![row.clone()];
                for (id, name, description) in [
                    (
                        "st.paddleocr",
                        "PaddleOCR",
                        "离线识别横排中文和英文，无需安装系统语言包",
                    ),
                    ("st.textpick", "截图取词", "在截图中选取文字"),
                    ("st.translate", "AI 翻译", "翻译截图或选中的文字"),
                ] {
                    plugins.push(crate::plugins::Row {
                        profile: crate::plugins::Profile::fixture(id),
                        id: id.into(),
                        name: name.into(),
                        description: description.into(),
                        version: semver::Version::new(0, 1, 0),
                        configurable: id != crate::plugins::PADDLE,
                        installed: id == crate::plugins::PADDLE,
                        ..row.clone()
                    });
                }
                panel.sync_with_plugins(&settings, None, plugins.clone(), "")?;
                assert!(!visible(NEXT) && !visible(PREVIOUS));
                click(PLUGIN + 3 * 4);
                assert_eq!(
                    panel.next_request(),
                    Some(Request::Plugin(crate::plugins::Command::Download(
                        "st.textpick".into()
                    )))
                );
                let mut extended = plugins.clone();
                extended.push(crate::plugins::Row {
                    id: "st.a".into(),
                    installed: false,
                    ..row.clone()
                });
                extended.push(crate::plugins::Row {
                    id: "st.demo".into(),
                    name: "示例插件".into(),
                    installed: false,
                    ..row.clone()
                });
                panel.sync_with_plugins(&settings, None, extended, "")?;
                click(NEXT);
                click(PLUGIN);
                assert_eq!(
                    panel.next_request(),
                    Some(Request::Plugin(crate::plugins::Command::Download(
                        "st.demo".into()
                    )))
                );
                plugins[2].installed = true;
                plugins[3].installed = true;
                panel.sync_with_plugins(
                    &settings,
                    None,
                    plugins,
                    "目录已刷新，共 4 个兼容插件，0 个可更新",
                )?;
                assert!(!visible(PREVIOUS) && !visible(NEXT));
                click(TAB + 3);
                assert!(visible(RESET) && !visible(PLUGIN));
                click(RESET);
                assert!(visible(TOGGLE) && visible(TOGGLE + 4));
                assert_eq!(
                    panel.0.plugin_rows.borrow()[0].as_ref().unwrap().id,
                    "st.textpick"
                );
                if let Some(dir) = std::env::var_os("ST_SETTINGS_PREVIEW") {
                    export_preview(
                        panel.0.surface.borrow().as_ref().unwrap(),
                        std::path::PathBuf::from(dir)
                            .join("extensions-sorted.png")
                            .into_os_string(),
                    );
                }
            }
            panel.sync_with_plugins(
                &settings,
                None,
                vec![row.clone()],
                "已安装 二维码识别 v1.0.0",
            )?;
            if let Some(dir) = std::env::var_os("ST_SETTINGS_PREVIEW") {
                export_preview(
                    panel.0.surface.borrow().as_ref().unwrap(),
                    std::path::PathBuf::from(dir)
                        .join("plugins.png")
                        .into_os_string(),
                );
            }
            SetWindowTextW(control(SEARCH), w!("qr"))?;
            let mut update = row.clone();
            update.update = true;
            update.rollback = true;
            let popup = menu::Menu::new(plugin_menu(&update, false), 1., true)?;
            let menu = popup.handle();
            assert_eq!(GetMenuItemCount(Some(menu)), 5);
            assert_eq!(GetMenuItemID(menu, 0), 1);
            assert_eq!(GetMenuItemID(menu, 4), 4);
            update.tool.pinned = false;
            update.description = "从截图或本地图片中识别二维码，支持将识别到的内容复制到剪贴板，也可以直接打开识别到的链接。".into();
            panel.sync_with_plugins(&settings, None, vec![update.clone()], "")?;
            // Auto-update, pin, more actions, and the truncated description.
            assert_eq!(panel.0.tips.borrow().registered(), 4);
            assert!(control_text(control(PLUGIN + 1)).ends_with("，固定到截图工具栏"));
            panel.0.key(&MSG {
                hwnd: control(PLUGIN),
                message: WM_MOUSEMOVE,
                ..Default::default()
            })?;
            if let Some(dir) = std::env::var_os("ST_SETTINGS_PREVIEW") {
                export_preview(
                    panel.0.surface.borrow().as_ref().unwrap(),
                    std::path::PathBuf::from(dir)
                        .join("plugins-update.png")
                        .into_os_string(),
                );
            }
            update.tool.enabled = false;
            let popup = menu::Menu::new(plugin_menu(&update, false), 1., true)?;
            let menu = popup.handle();
            assert_eq!(GetMenuItemCount(Some(menu)), 4);
            assert_eq!(GetMenuItemID(menu, 0), 2);
            panel.sync_with_plugins(&settings, None, vec![update], "")?;
            assert!(visible(PLUGIN) && !visible(PLUGIN + 1));
            panel.sync_with_plugins(&settings, None, vec![row.clone()], "")?;
            assert_eq!(panel.0.tips.borrow().registered(), 3);
            click(PLUGIN + 1);
            assert_eq!(
                panel.next_request(),
                Some(Request::PluginToggle(row.id.clone(), true))
            );
            click(PLUGIN + 2);
            assert_eq!(
                panel.next_request(),
                Some(Request::PluginToggle(row.id.clone(), false))
            );
            panel.sync_with_plugins(
                &settings,
                None,
                vec![crate::plugins::Row {
                    installed: false,
                    ..row
                }],
                "",
            )?;
            click(PLUGIN);
            assert_eq!(
                panel.next_request(),
                Some(Request::Plugin(crate::plugins::Command::Download(
                    "st.qrcode".into()
                )))
            );
            click(NAV + 2);
            SetWindowTextW(control(DAYS), w!("90"))?;
            SendMessageW(control(DAYS), EM_SETMODIFY, Some(WPARAM(1)), None);
            SendMessageW(hwnd, WM_CLOSE, None, None);
            assert_eq!(
                panel.next_request(),
                Some(Request::Limit(DAYS, "90".into()))
            );
            assert_eq!(panel.next_request(), Some(Request::Close));
            drop(panel);
            assert!(!IsWindow(Some(hwnd)).as_bool());
            let mut reopened = Window::new_with_role(instance, HWND::default(), true, None)?;
            settings.run_as_admin = true;
            reopened.sync(&settings, None)?;
            if crate::channel::STABLE {
                reopened.show(Page::About)?;
                reopened.0.update.replace(updates::Status::Available {
                    tag: "v1.0.0".into(),
                    package: Some(updates::Package::detached(4567)),
                });
                reopened.0.refresh()?;
                assert_eq!(control_text(reopened.0.control(DOWNLOAD_APP)), "立即更新");
                reopened.0.command(DOWNLOAD_APP, 0)?;
                assert_eq!(reopened.next_request(), Some(Request::RestartForUpdate));
                assert!(OPENED_TARGET.take().is_none());
                reopened.resume_update()?;
                assert!(matches!(
                    *reopened.0.update.borrow(),
                    updates::Status::Failed(_)
                ));
                reopened.show(Page::General)?;
            }
            assert_eq!(
                control_text(reopened.0.control(RESTART_ADMIN)),
                "以普通用户身份重启"
            );
            SendMessageW(reopened.0.control(RESTART_ADMIN), BM_CLICK, None, None);
            assert_eq!(reopened.next_request(), Some(Request::RestartAdmin));
            reopened.0.startup.set(None);
            reopened.0.refresh()?;
            reopened.0.command(AUTO_START, 0)?;
            assert!(reopened.next_request().is_none());
            reopened.0.startup.set(Some(startup::Status::On));
            reopened.0.refresh()?;
            if let Some(dir) = std::env::var_os("ST_SETTINGS_PREVIEW") {
                export_preview(
                    reopened.0.surface.borrow().as_ref().unwrap(),
                    std::path::PathBuf::from(dir)
                        .join("settings-admin.png")
                        .into_os_string(),
                );
            }
            SendMessageW(reopened.0.control(AUTO_START), BM_CLICK, None, None);
            assert_eq!(
                reopened.next_request(),
                (!crate::channel::DEV).then_some(Request::AutoStart(false))
            );
            reopened.show(Page::Extensions)?;
            assert_eq!(reopened.next_request(), Some(Request::RefreshCatalog));
            reopened.show(Page::Extensions)?;
            assert!(reopened.next_request().is_none());
            if let Some(dir) = std::env::var_os("ST_SETTINGS_PREVIEW") {
                export_preview(
                    reopened.0.surface.borrow().as_ref().unwrap(),
                    std::path::PathBuf::from(dir)
                        .join("extensions-admin.png")
                        .into_os_string(),
                );
            }
            reopened.0.plugin_access_error = Some("无法获取普通用户权限");
            reopened.0.navigate(Page::General)?;
            reopened.0.navigate(Page::Extensions)?;
            assert!(reopened.next_request().is_none());
        }
        Ok(())
    }
}
