#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod admin;
mod annotation;
mod capture;
mod channel;
mod clipboard;
mod clipboard_history;
mod data;
mod extension_keys;
mod extensions;
mod history;
mod icon;
mod image_jobs;
mod magnifier;
mod network;
mod ocr;
mod output;
mod overlay;
mod pin;
mod plugin_updates;
mod plugins;
mod popup;
mod protection;
mod regions;
mod selection;
mod settings;
mod signature;
mod startup;
mod toolbar;
mod tray;
mod updates;

use capture::Frame;
use overlay::{
    COPY_SELECTION, OCR_SELECTION, Overlay, PIN_SELECTION, SAVE_SELECTION, THROUGH_CANVAS,
    WM_SNIP_DONE,
};
use regions::RegionSnapshot;
use settings::PluginActivity;
use std::{
    cell::RefCell,
    collections::VecDeque,
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::JoinHandle,
};
use windows::{
    Win32::{
        Foundation::{E_FAIL, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        System::{
            Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize},
            DataExchange::{AddClipboardFormatListener, RemoveClipboardFormatListener},
            LibraryLoader::GetModuleHandleW,
        },
        UI::{HiDpi::*, Input::KeyboardAndMouse::*, Shell::*, WindowsAndMessaging::*},
    },
    core::{Error, PCWSTR, Result, w},
};

const HOST_CLASS: PCWSTR = channel::ID.host;
const WM_TRAY: u32 = WM_APP + 1;
const WM_CAPTURE_READY: u32 = WM_APP + 2;
const WM_CAPTURE_TIMEOUT: u32 = WM_APP + 28;
const HOTKEY_SNIP: i32 = 1;
const HOTKEY_PIN: i32 = 2;
const HOTKEY_CLIPBOARD: i32 = 3;
const HOTKEY_SELECTION: i32 = 5;
const HOTKEY_HISTORY: i32 = 6;
const GLOBAL_KEYS: [i32; settings::HOTKEY_COUNT] =
    [HOTKEY_SNIP, HOTKEY_PIN, HOTKEY_HISTORY, HOTKEY_SELECTION];
const HISTORY_INDEX: usize = 2;
const SELECTION_INDEX: usize = 3;
const MENU_SNIP: usize = 1;
const MENU_EXIT: usize = 2;
const MENU_PIN: usize = 3;
const MENU_OPEN_IMAGE: usize = 4;
const MENU_RESTORE_PINS: usize = 5;
const MENU_FULLSCREEN: usize = 6;
const MENU_DESKTOP: usize = 7;
const MENU_SETTINGS: usize = 8;
const MENU_HISTORY: usize = 9;
const MENU_PREVIOUS: usize = 10;
const MENU_REVEAL_PINS: usize = 11;
const MENU_OCR_IMAGE: usize = 12;
const MENU_CLIPBOARD: usize = 13;
const MENU_WHITEBOARD: usize = 15;
const MENU_DESKTOP_CANVAS: usize = 16;
const MENU_IMAGE_CANVAS: usize = 17;
const MENU_EXTENSIONS: usize = 18;
const MENU_STOP: usize = 19;
const MENU_CANCEL: usize = 20;
const PIN_BACKUP_TIMER: usize = 1;
const WM_SHOW_SETTINGS: u32 = WM_APP + 9;
const WM_START_MODE: u32 = WM_APP + 10;
const START_MODES: [&str; 6] = [
    "--snip",
    "--fullscreen",
    "--desktop",
    "--pin",
    "--extensions",
    "--settings",
];
const WM_OCR_READY: u32 = WM_APP + 11;
const WM_PLUGIN_READY: u32 = WM_APP + 24;
const WM_HISTORY_READY: u32 = WM_APP + 27;
// WM_CLOSE remains compatible with older ST releases. This marker lets newer
// hosts decline setup requests while a capture or edit is in progress.
const SETUP_CLOSE: usize = 0x5354;

#[derive(Clone, Copy, PartialEq, Eq)]
enum CaptureMode {
    Region,
    CurrentMonitor,
    Desktop,
    Previous,
}

enum HostEvent {
    StartCapture,
    PastePin,
    PinHotkey,
    TranslateSelection,
    ExtensionHotkey(i32),
    CaptureMode(CaptureMode),
    ShowSettings,
    ShowExtensions,
    SettingsRequest(isize),
    BackupPins,
    HistoryReady,
    SaveImage(HWND, Arc<Frame>),
    PinOcr(isize),
    OcrReady,
    PluginReady,
    CheckPluginUpdates,
    ClipboardChanged,
    ShowClipboard,
    ShowHistory,
    History {
        window: isize,
        action: history::Action,
        id: Option<String>,
    },
    ClipboardCommand {
        action: usize,
        window: isize,
    },
    TranslateOcr(ocr::TranslationRequest),
    ConfigurePlugin(String),
    ExtractImage(String, Arc<Frame>),
    RetryImage(ocr::PluginWindow, String, Arc<Frame>, u32),
    RetryTranslation(ocr::PluginWindow, Arc<Frame>),
    TrayMenu,
    CaptureReady,
    CaptureTimeout(usize),
    SnipDone {
        action: usize,
        window: isize,
    },
    RefreshTray {
        restore: bool,
    },
    ExitForSetup,
    Quit,
}

// Native menus dispatch WM_HOTKEY inside a nested loop, while App cannot
// drain HOST_EVENTS. Freeze the desktop before dismissing the menu.
enum MenuCapture {
    Inactive,
    Armed,
    Started(std::io::Result<capture::watch::Job>),
}

impl MenuCapture {
    fn started() -> bool {
        MENU_CAPTURE.with_borrow(|state| matches!(state, Self::Started(_)))
    }

    fn take_task() -> Option<std::io::Result<capture::watch::Job>> {
        match MENU_CAPTURE.replace(Self::Inactive) {
            Self::Started(task) => Some(task),
            _ => None,
        }
    }
}

fn in_native_menu() -> bool {
    use windows::Win32::System::Threading::GetCurrentThreadId;
    let mut gui = GUITHREADINFO {
        cbSize: size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    // Never dismiss another application's menu. It stays visible for the
    // regular asynchronous screenshot path.
    unsafe {
        GetGUIThreadInfo(GetCurrentThreadId(), &mut gui).is_ok()
            && gui.flags.0 & (GUI_INMENUMODE.0 | GUI_POPUPMENUMODE.0 | GUI_SYSTEMMENUMODE.0) != 0
    }
}

thread_local! {
    static HOST_EVENTS: RefCell<VecDeque<HostEvent>> = const { RefCell::new(VecDeque::new()) };
    static MENU_CAPTURE: RefCell<MenuCapture> = const { RefCell::new(MenuCapture::Inactive) };
}

fn main() {
    if std::env::args_os()
        .nth(1)
        .is_some_and(|s| s == plugins::setup::FLAG)
    {
        if plugins::setup::run().is_err() {
            std::process::exit(1);
        }
        return;
    }
    // A one-shot desktop worker must never enter the tray or auto-elevation path.
    if std::env::args_os()
        .nth(1)
        .is_some_and(|s| s == plugins::worker::FLAG)
    {
        if let Err(err) = plugins::worker::serve(std::env::args_os().skip(2)) {
            eprintln!("插件进程启动失败: {err}");
            std::process::exit(1);
        }
        return;
    }
    if let Err(error) = run() {
        if std::env::args_os()
            .nth(2)
            .is_some_and(|s| s == updates::UPDATED)
        {
            // The supervising instance must see the exit code before its
            // rollback timeout, even if nobody is there to dismiss a dialog.
            log_error("更新后启动失败", &error);
        } else {
            report_error(None, "ST 启动失败", &error);
        }
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)? };
    #[cfg(debug_assertions)]
    if std::env::args().any(|argument| argument == "--capture-check") {
        let start = std::time::Instant::now();
        let scene = match capture_scene(None, false, None) {
            Ok(scene) => scene,
            Err(error) => {
                eprintln!("Capture check failed: {error}");
                std::process::exit(1);
            }
        };
        let CaptureScene { frame, regions, .. } = scene;
        let (window_count, region_count) = regions.counts();
        println!(
            "Window snapshot: {window_count} windows, {region_count} inner regions ({} ms)",
            start.elapsed().as_millis()
        );
        println!(
            "Captured {} x {} ({} bytes)",
            frame.width,
            frame.height,
            frame.pixels.len()
        );
        let nonblack = frame
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|pixel| pixel[..3] != [0, 0, 0])
            .count();
        println!(
            "Non-black pixels: {} / {}",
            nonblack,
            frame.width as usize * frame.height as usize
        );
        let instance = unsafe { HINSTANCE(GetModuleHandleW(None)?.0) };
        if let Err(error) = Overlay::check_render(instance, frame, regions) {
            eprintln!("Direct2D render check failed: {error}");
            std::process::exit(1);
        }
        println!("Direct2D and DirectWrite render check passed");
        return Ok(());
    }

    let arguments: Vec<_> = std::env::args().collect();
    plugins::configure(&arguments)?;
    let startup = START_MODES
        .iter()
        .position(|flag| arguments.iter().any(|arg| arg == flag))
        .map_or(0, |i| i + 1);
    let restarting = arguments.iter().any(|arg| arg == admin::RESTART);
    let Some(_instance) = settings::SingleInstance::enter(restarting)? else {
        if plugins::development() {
            return Err(Error::new(
                E_FAIL,
                "请先从托盘退出已运行的 ST Dev，再启动本地插件开发模式",
            ));
        }
        if arguments.iter().any(|arg| arg == startup::FLAG) {
            return Ok(());
        }
        for _ in 0..20 {
            if let Ok(host) = unsafe { FindWindowW(HOST_CLASS, w!("ST")) } {
                unsafe {
                    let mut process = 0;
                    GetWindowThreadProcessId(host, Some(&mut process));
                    let _ = AllowSetForegroundWindow(process);
                    PostMessageW(
                        Some(host),
                        if startup == 0 {
                            WM_SHOW_SETTINGS
                        } else {
                            WM_START_MODE
                        },
                        WPARAM(startup),
                        LPARAM(0),
                    )?;
                }
                return Ok(());
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        return Err(Error::new(E_FAIL, "另一个 ST 实例正在启动，请稍后重试"));
    };
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
    }
    let _apartment = ComApartment;
    data::initialize()?;
    // Resume only an ordinary launch, before the user's optional UAC prompt.
    // Explicit capture actions and restart/rollback children keep their own mode.
    if startup == 0 && !restarting && channel::STABLE && !admin::elevated() {
        match updates::resume() {
            Ok(Some(update)) => {
                drop(_instance);
                return update.monitor();
            }
            Ok(None) => {}
            Err(error) => report_error(None, "继续安装更新失败", &error),
        }
    }
    let options = settings::Settings::load().unwrap_or_else(|error| {
        report_error(None, "读取设置失败，已使用默认设置", &error);
        settings::Settings::default()
    });
    if !plugins::development()
        && admin::should_request(options.run_as_admin, restarting, admin::elevated())
    {
        match admin::restart(HWND::default(), startup) {
            Ok(true) => return Ok(()),
            Ok(false) => {}
            Err(error) => report_error(None, "无法以管理员身份启动，将以普通权限运行", &error),
        }
    }
    let mut app = App::new(options)?;
    match startup {
        0 if channel::STABLE && admin::resuming_update(&arguments) => {
            app.show_settings(settings::Page::About);
            if let Some(window) = &app.settings_window {
                window.resume_update()?;
            }
        }
        0 if channel::STABLE && updates::cleanup(&arguments) => {
            app.show_settings(settings::Page::About)
        }
        0 if plugins::development() => app.show_settings(settings::Page::Extensions),
        1 => app.start_capture(),
        2 => app.start_capture_with(CaptureMode::CurrentMonitor),
        3 => app.start_capture_with(CaptureMode::Desktop),
        4 => app.pin_from_clipboard(),
        5 => app.show_settings(settings::Page::Extensions),
        6 => app.show_settings(settings::Page::General),
        _ => {}
    }
    app.run()?;
    let installed = app.installed.take();
    drop(app);
    drop(_instance);
    if let Some(update) = installed {
        update.monitor()?;
    }
    Ok(())
}

struct ComApartment;

impl Drop for ComApartment {
    fn drop(&mut self) {
        overlay::clear_factory();
        popup::rounded::clear_cache();
        unsafe {
            CoUninitialize();
        }
    }
}

struct App {
    instance: HINSTANCE,
    hwnd: HWND,
    tray: NOTIFYICONDATAW,
    hotkey_registered: [bool; settings::HOTKEY_COUNT],
    extension_keys: extension_keys::Global,
    armed: Option<String>,
    pending: Option<capture::watch::Job>,
    pending_ocr: Option<OcrJob>,
    plugins: plugins::Manager,
    pending_catalog: Option<Pending<plugins::Catalog>>,
    plugin_updates: plugin_updates::Updates,
    catalog_status: String,
    pending_plugin: Option<PluginJob>,
    cancelled_picks: Vec<JoinHandle<()>>,
    sessions: plugins::interactive::Sessions,
    auto_output: Option<(usize, Arc<Frame>)>,
    translation_queue: VecDeque<ocr::TranslationRequest>,
    picked_translation: ocr::PickedTranslation,
    plugin_window: Option<ocr::PluginWindow>,
    selection_progress: Option<selection::Progress>,
    installed: Option<updates::Installed>,
    plugin_status: String,
    overlay: Option<Overlay>,
    options: Rc<RefCell<settings::Settings>>,
    settings_window: Option<settings::Window>,

    images: image_jobs::Jobs,
    history: Option<history::History>,
    history_write: Option<Pending<history::History>>,
    pending_region: Option<(u64, RECT)>,
    history_queue: VecDeque<history::Write>,
    show_after_write: bool,
    history_window: Option<history::Window>,
    clipboard_history: Option<clipboard_history::History>,
    clipboard_write: Option<Pending<Option<clipboard_history::Prepared>>>,
    clipboard_window: Option<clipboard_history::Window>,
    notice: RefCell<Option<popup::hint::Bubble>>,
    pin_backup_ready: bool,
    pin_write: Option<Pending<()>>,
    pin_backup_dirty: bool,
}

// Each background task publishes exactly one result. Several tasks share
// WM_PLUGIN_READY, so an unrelated completion must never block the UI.
struct Pending<T> {
    result: Arc<Mutex<Option<Result<T>>>>,
    worker: JoinHandle<()>,
}

// Keep Windows thread creation independent of the task's result type.
#[inline(never)]
fn spawn_task(name: &str, work: Box<dyn FnOnce() + Send>) -> std::io::Result<JoinHandle<()>> {
    std::thread::Builder::new().name(name.into()).spawn(work)
}

impl<T: Send + 'static> Pending<T> {
    fn start(
        name: &str,
        notify: Option<(HWND, u32, isize)>,
        job: Box<dyn FnOnce() -> Result<T> + Send>,
    ) -> std::io::Result<Self> {
        let result = Arc::new(Mutex::new(None));
        let slot = Arc::downgrade(&result);
        let notify = notify.map(|(hwnd, msg, id)| (hwnd.0 as usize, msg, id));
        let worker = spawn_task(
            name,
            Box::new(move || {
                let output = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job))
                    .unwrap_or_else(|_| Err(Error::new(E_FAIL, "后台任务意外中止")));
                if let Some(slot) = slot.upgrade() {
                    *slot.lock().unwrap() = Some(output);
                    if let Some((host, msg, id)) = notify {
                        unsafe {
                            let hwnd = HWND(host as _);
                            if let Err(err) = PostMessageW(Some(hwnd), msg, WPARAM(0), LPARAM(id)) {
                                // A full message queue must not leave the capture busy forever.
                                // WM_TIMER is generated once the queue drains.
                                SetTimer(Some(hwnd), msg as usize, 50, None);
                                log_error("后台任务完成通知失败", &err);
                            }
                        }
                    }
                }
            }),
        )?;
        Ok(Self { result, worker })
    }

    fn take_result(&self) -> Option<Result<T>> {
        self.result.lock().unwrap().take()
    }

    fn finish(self) -> Result<T> {
        let _ = self.worker.join();
        self.result
            .lock()
            .unwrap()
            .take()
            .unwrap_or_else(|| Err(Error::new(E_FAIL, "后台任务意外中止")))
    }
}

struct OcrJob {
    task: Pending<String>,
    window: ocr::PluginWindow,
}

struct PluginJob {
    pick: Option<(usize, Arc<AtomicBool>)>,
    task: Pending<plugins::Outcome>,
    activity: PluginActivity,
    // A gear click belongs to an existing window. An unconfigured tool may
    // instead need to open settings from a capture or a global shortcut.
    editor_owner: Option<HWND>,
    comparison: Option<ocr::TranslationRequest>,
}

impl PluginJob {
    // Keep unrelated extensions and the currently visible scan running.
    fn retire_pick(
        slot: &mut Option<Self>,
        active: impl FnOnce(usize) -> bool,
    ) -> Option<JoinHandle<()>> {
        let (id, signal) = slot.as_ref()?.pick.as_ref()?;
        if active(*id) {
            return None;
        }
        signal.store(true, Ordering::Release);
        Some(slot.take()?.task.worker)
    }
}

struct CaptureScene {
    frame: Frame,
    regions: RegionSnapshot,
    fullscreen: bool,
    previous: Option<RECT>,
}

fn capture_scene(
    monitor: Option<POINT>,
    fullscreen: bool,
    previous: Option<RECT>,
) -> Result<CaptureScene> {
    let started = std::time::Instant::now();
    let desktop = capture::capture_desktop(monitor)?;
    slow_stage("截图采集", started);
    let started = std::time::Instant::now();
    capture::stage("窗口枚举")?;
    let regions = RegionSnapshot::collect(desktop.frame.bounds, &desktop.monitors);
    slow_stage("窗口枚举", started);
    Ok(CaptureScene {
        frame: desktop.frame,
        regions,
        fullscreen,
        previous,
    })
}

fn spawn_capture(
    hwnd: HWND,
    monitor: Option<POINT>,
    fullscreen: bool,
    previous: Option<RECT>,
) -> std::io::Result<capture::watch::Job> {
    capture::watch::Job::start(hwnd, move || capture_scene(monitor, fullscreen, previous))
}

impl App {
    fn new(options: settings::Settings) -> Result<Self> {
        popup::set_appearance(options.appearance);
        let plugins = plugins::Manager::load()?;
        unsafe {
            let instance = HINSTANCE(GetModuleHandleW(None)?.0);
            let icon = icon::application(instance)?;
            let class = WNDCLASSW {
                hIcon: icon,
                lpfnWndProc: Some(host_proc),
                hInstance: instance,
                lpszClassName: HOST_CLASS,
                ..Default::default()
            };
            if RegisterClassW(&class) == 0 {
                return Err(Error::from_thread());
            }
            Overlay::register(instance)?;
            pin::register(instance)?;
            ocr::register(instance)?;
            history::Window::register(instance)?;
            clipboard_history::Window::register(instance)?;
            settings::Window::register(instance)?;

            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                HOST_CLASS,
                w!("ST"),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(instance),
                None,
            )?;

            let mut tray = NOTIFYICONDATAW {
                cbSize: size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: hwnd,
                uID: 1,
                uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
                uCallbackMessage: WM_TRAY,
                hIcon: icon::tray(instance).unwrap_or(icon),
                ..Default::default()
            };
            if admin::elevated() {
                // Let a normal second launch activate the existing instance. These
                // two messages only select built-in actions, never paths or pointers.
                for message in [WM_SHOW_SETTINGS, WM_START_MODE] {
                    ChangeWindowMessageFilterEx(hwnd, message, MSGFLT_ALLOW, None)?;
                }
            }
            set_tray_tip(&mut tray, &options);
            if !Shell_NotifyIconW(NIM_ADD, &tray).as_bool() {
                let error = Error::from_thread();
                let _ = DestroyWindow(hwnd);
                return Err(error);
            }

            let hotkey_registered =
                register_startup_hotkeys(hwnd, active_keys(&options, &plugins)?);
            let history = match history::History::open().and_then(|mut history| {
                history.prune(&options)?;
                Ok(history)
            }) {
                Ok(history) => Some(history),
                Err(error) => {
                    eprintln!("History unavailable: {error}");
                    None
                }
            };
            if options.clipboard_history {
                if let Err(error) = AddClipboardFormatListener(hwnd) {
                    eprintln!("Cannot listen for clipboard changes: {error}");
                }
                register_clipboard_hotkey(hwnd);
            }
            let clipboard_history = options
                .clipboard_history
                .then(|| clipboard_history::History::open(&options))
                .and_then(|result| {
                    result
                        .inspect_err(|error| eprintln!("Clipboard history: {error}"))
                        .ok()
                });
            let mut extension_keys = extension_keys::Global::default();
            if let Err(err) = plugins
                .bindings(&options, true)
                .and_then(|keys| extension_keys.sync(hwnd, &keys, false))
            {
                report_error(Some(hwnd), "扩展快捷键注册失败", &err);
            }
            let options = Rc::new(RefCell::new(options));
            let pins_restored = pin::restore_all(instance, hwnd, options.clone());
            if let Err(error) = &pins_restored {
                eprintln!("Pin restore failed: {error}");
            }
            Ok(Self {
                instance,
                hwnd,
                tray,
                hotkey_registered,
                extension_keys,
                armed: None,
                pending: None,
                pending_ocr: None,
                plugins,
                pending_catalog: None,
                plugin_updates: Default::default(),
                catalog_status: String::new(),
                pending_plugin: None,
                cancelled_picks: Vec::new(),
                sessions: Default::default(),
                auto_output: None,
                translation_queue: VecDeque::new(),
                picked_translation: ocr::PickedTranslation::default(),
                plugin_window: None,
                selection_progress: None,
                installed: None,
                plugin_status: String::new(),
                overlay: None,
                options,
                settings_window: None,

                images: Default::default(),
                history,
                history_write: None,
                pending_region: None,
                history_queue: VecDeque::new(),
                show_after_write: false,
                history_window: None,
                clipboard_history,
                clipboard_write: None,
                clipboard_window: None,
                notice: RefCell::new(None),
                pin_backup_ready: pins_restored.is_ok(),
                pin_write: None,
                pin_backup_dirty: false,
            })
        }
    }

    fn run(&mut self) -> Result<()> {
        unsafe {
            let mut message = MSG::default();
            self.sync_menu_capture();
            self.schedule_plugin_updates();
            loop {
                match GetMessageW(&mut message, None, 0, 0).0 {
                    -1 => return Err(Error::from_thread()),
                    0 => return Ok(()),
                    _ => {}
                }
                let dialogs = [
                    self.settings_window.as_ref().map(settings::Window::hwnd),
                    self.clipboard_window
                        .as_ref()
                        .map(clipboard_history::Window::hwnd),
                ];
                if !self
                    .settings_window
                    .as_ref()
                    .is_some_and(|window| window.handle_key(&message))
                    && !self
                        .overlay
                        .as_ref()
                        .is_some_and(|o| o.capture_hotkey(&message))
                    && !dialogs
                        .into_iter()
                        .flatten()
                        .any(|window| IsDialogMessageW(window, &message).as_bool())
                {
                    if !self
                        .overlay
                        .as_ref()
                        .is_some_and(|overlay| overlay.prepare_shortcut(&mut message))
                    {
                        let _ = TranslateMessage(&message);
                    }
                    DispatchMessageW(&message);
                }

                loop {
                    // Both dispatch and host events can run modal menus. Adopt
                    // their worker before handling a queued WM_CAPTURE_READY.
                    self.sync_menu_capture();
                    self.cancel_closed_pick();
                    let Some(event) = HOST_EVENTS.with_borrow_mut(VecDeque::pop_front) else {
                        break;
                    };
                    match event {
                        HostEvent::StartCapture => self.start_capture(),
                        HostEvent::PastePin => self.pin_from_clipboard(),
                        HostEvent::PinHotkey => {
                            if let Some(overlay) = &self.overlay
                                && !overlay.is_canvas()
                            {
                                if self.auto_output.is_none() {
                                    overlay.pin_selection();
                                }
                            } else if self.pending.is_none() {
                                self.pin_from_clipboard();
                            }
                        }
                        HostEvent::ExtensionHotkey(slot) => self.extension_hotkey(slot),
                        HostEvent::TranslateSelection => self.translate_selection(),
                        HostEvent::CaptureMode(mode) => self.start_capture_with(mode),
                        HostEvent::ShowSettings => self.show_settings(settings::Page::General),
                        HostEvent::ShowExtensions => self.show_settings(settings::Page::Extensions),
                        HostEvent::SettingsRequest(id) => self.settings_request(id),
                        HostEvent::BackupPins => self.backup_pins(),
                        HostEvent::SaveImage(owner, image) => {
                            if let Err(err) =
                                self.save_image(owner, image_jobs::Request::external(image))
                            {
                                report_error(Some(self.hwnd), "无法保存图片", &err);
                            }
                        }
                        HostEvent::HistoryReady => {
                            self.image_ready();
                            self.clipboard_ready();
                            if let Some(result) =
                                self.pin_write.as_ref().and_then(Pending::take_result)
                            {
                                self.pin_write = None;
                                if let Err(err) = result {
                                    log_error("贴图备份失败", &err);
                                }
                                if std::mem::take(&mut self.pin_backup_dirty) {
                                    self.backup_pins();
                                }
                            }
                            if let Some(result) =
                                self.history_write.as_ref().and_then(Pending::take_result)
                            {
                                self.history_write = None;
                                self.history_written(result);
                                self.advance_history();
                                if self.history_write.is_none()
                                    && std::mem::take(&mut self.show_after_write)
                                {
                                    self.open_history();
                                }
                            }
                        }
                        HostEvent::PinOcr(id) => {
                            let hwnd = HWND(id as *mut _);
                            if let Some(frame) = pin::with_frame(hwnd, Arc::clone) {
                                self.start_ocr(frame);
                            }
                        }
                        HostEvent::OcrReady => self.ocr_ready(),
                        HostEvent::CheckPluginUpdates => self.check_plugin_updates(),
                        HostEvent::PluginReady => {
                            self.sessions.reap(|e| {
                                report_error(Some(self.hwnd), "屏幕采集失败", &e);
                            });
                            self.catalog_ready();
                            self.plugin_ready();
                        }
                        HostEvent::ClipboardChanged => self.clipboard_changed(),
                        HostEvent::ShowClipboard => self.show_clipboard(),
                        HostEvent::ShowHistory => self.open_history(),
                        HostEvent::History { window, action, id } => {
                            if let Err(error) = self.history_command(window, action, id.as_deref())
                            {
                                report_error(Some(self.hwnd), "截图历史操作失败", &error);
                            }
                        }
                        HostEvent::ClipboardCommand { action, window } => {
                            self.clipboard_command(action, window)
                        }
                        HostEvent::ExtractImage(id, frame) => self.extract_image(&id, frame),
                        HostEvent::ConfigurePlugin(id) => {
                            self.plugin_task(
                                PluginActivity::Background,
                                "正在读取插件设置…",
                                move |m| m.open_editor(&id),
                            );
                        }
                        HostEvent::RetryImage(window, id, source, index) => {
                            self.retry_image(window, id, source, index);
                        }
                        HostEvent::RetryTranslation(window, frame) => {
                            if let Err(error) = self.retry_translation(window, frame) {
                                report_error(Some(self.hwnd), "无法重新翻译", &error);
                            }
                        }
                        HostEvent::TranslateOcr(request) => {
                            self.translation_queue.retain(|r| r.current());
                            self.translation_queue.push_back(request);
                        }
                        HostEvent::TrayMenu => {
                            let action = self.tray_menu()?;
                            if action == MENU_EXIT && self.confirm_exit() {
                                return Ok(());
                            }
                        }
                        HostEvent::CaptureReady => self.capture_ready(),
                        HostEvent::CaptureTimeout(id) => {
                            if self
                                .pending
                                .as_ref()
                                .is_some_and(|p| (id == 0 || p.id() == id) && p.expired())
                            {
                                self.capture_ready();
                            }
                        }
                        HostEvent::SnipDone { action, window } => self.snip_done(action, window),
                        HostEvent::RefreshTray { restore } => {
                            if self.options.borrow().appearance == settings::Appearance::System {
                                self.sync_settings();
                                if let Some(window) = &self.clipboard_window {
                                    window.sync_theme();
                                }
                            }
                            let icon = icon::tray(self.instance).unwrap_or(self.tray.hIcon);
                            if restore || icon != self.tray.hIcon {
                                let mut tray = self.tray;
                                tray.hIcon = icon;
                                let action = if restore { NIM_ADD } else { NIM_MODIFY };
                                if Shell_NotifyIconW(action, &tray).as_bool() {
                                    self.tray = tray;
                                }
                            }
                        }
                        HostEvent::ExitForSetup => {
                            if self.capture_busy()
                                || self.images.saving()
                                || self.pending_ocr.is_some()
                                || self.pending_plugin.is_some()
                                || self
                                    .settings_window
                                    .as_ref()
                                    .is_some_and(settings::Window::busy_for_setup)
                            {
                                self.notify("请先完成当前任务或关闭编辑窗口，再继续安装或卸载。");
                            } else if pin::has_open_pins(self.hwnd)
                                && (!self.options.borrow().restore_pins
                                    || !self.pin_backup_ready
                                    || self.pin_write.is_some()
                                    || pin::snapshot(self.hwnd)
                                        .and_then(pin::Snapshot::save)
                                        .is_err())
                            {
                                self.notify("当前贴图无法自动恢复，请先保存或关闭贴图。");
                            } else {
                                if pin::has_open_pins(self.hwnd) {
                                    // The backup already succeeded. Skip the second write in Drop.
                                    self.pin_backup_ready = false;
                                }
                                return Ok(());
                            }
                        }
                        HostEvent::Quit => {
                            if self.confirm_exit() {
                                return Ok(());
                            }
                        }
                    }
                }
                self.advance_ocr_translation();
                self.advance_plugin_updates();
                if self.advance_app_update() {
                    return Ok(());
                }
            }
        }
    }

    fn sync_menu_capture(&mut self) {
        if let Some(task) = MenuCapture::take_task() {
            self.accept_capture(task);
        }
        if self.overlay.is_none() && self.pending.is_none() && !self.sessions.capturing() {
            MENU_CAPTURE.replace(MenuCapture::Armed);
        }
    }

    fn extension_hotkey(&mut self, slot: i32) {
        let Some(id) = self.extension_keys.resolve(slot) else {
            return;
        };
        if !self.plugins.can_bind(&self.options.borrow(), &id) || self.pending_plugin.is_some() {
            return;
        }
        if let Some(overlay) = &self.overlay {
            overlay.activate_extension(&id);
        } else if self.plugins.is(&id, plugins::Capability::Translate) {
            self.translate_with(id);
        } else if self.pending.is_none() && !self.sessions.capturing() {
            self.start_capture();
            if self.pending.is_some() {
                self.armed = Some(id);
            }
        }
    }
    fn start_capture(&mut self) {
        self.start_capture_with(CaptureMode::Region)
    }

    fn start_capture_with(&mut self, mode: CaptureMode) {
        if self.sessions.capturing() {
            self.notify("正在采集屏幕，请先在插件窗口或托盘中结束采集");
            return;
        }
        if let Some(overlay) = &self.overlay {
            if let Err(error) = overlay.focus() {
                report_error(Some(overlay.hwnd()), "无法恢复截图交互", &error);
            }
            return;
        }
        if self.pending.is_some() {
            return;
        }

        let previous = if mode == CaptureMode::Previous {
            let Some(previous) = self
                .history
                .as_ref()
                .and_then(|h| h.last_region(self.pending_region))
            else {
                self.notify("暂无可恢复的上次选区");
                return;
            };
            Some(previous)
        } else {
            None
        };
        let monitor = if mode == CaptureMode::CurrentMonitor {
            let mut cursor = POINT::default();
            if let Err(error) = unsafe { GetCursorPos(&mut cursor) } {
                report_error(Some(self.hwnd), "无法识别当前显示器", &error);
                return;
            }
            Some(cursor)
        } else {
            None
        };
        self.notice.take();
        let fullscreen = matches!(mode, CaptureMode::CurrentMonitor | CaptureMode::Desktop);
        self.accept_capture(spawn_capture(self.hwnd, monitor, fullscreen, previous));
    }

    fn accept_capture(&mut self, task: std::io::Result<capture::watch::Job>) {
        match task {
            Ok(pending) => self.pending = Some(pending),
            Err(error) => report_error(
                Some(self.hwnd),
                "无法启动截图任务",
                &Error::new(E_FAIL, error.to_string()),
            ),
        }
    }

    fn capture_ready(&mut self) {
        let Some(job) = self.pending.as_ref() else {
            return;
        };
        if job.expired() {
            self.pending.take();
            self.armed.take();
            self.notify("截图超时，请重新截图");
            return;
        }
        let Some(result) = job.task.take_result() else {
            return;
        };
        let watch = self.pending.take().unwrap().into_watch();
        let armed = self.armed.take();
        match result.and_then(|scene| {
            // The frozen desktop already includes the history panel.
            self.history_window = None;
            self.show_after_write = false;
            let started = std::time::Instant::now();
            let overlay = Overlay::show(
                self.instance,
                self.hwnd,
                scene.frame,
                scene.regions,
                scene.fullscreen,
                scene.previous,
                watch,
            );
            slow_stage("截图窗口创建", started);
            overlay
        }) {
            Ok(overlay) => {
                self.configure_overlay(&overlay);
                if let Some(id) = armed {
                    overlay.arm(id);
                }
                self.overlay = Some(overlay);
            }
            Err(error) => report_error(Some(self.hwnd), "截图失败", &error),
        }
    }

    fn cancel_closed_pick(&mut self) {
        if let Some(worker) = PluginJob::retire_pick(&mut self.pending_plugin, |id| {
            self.overlay
                .as_ref()
                .is_some_and(|overlay| overlay.scanning(id))
        }) {
            // Release the UI slot immediately. A detached Pending cannot publish
            // into the result slot of the next request.
            self.cancelled_picks.retain(|worker| !worker.is_finished());
            self.cancelled_picks.push(worker);
            self.plugin_status.clear();
            self.sync_settings();
        }
    }

    fn snip_done(&mut self, action: usize, window: isize) {
        let Some(overlay) = &self.overlay else { return };
        if overlay.hwnd().0 as isize != window {
            return;
        }
        if let Some((pending, _)) = &mut self.auto_output {
            if action == 0 {
                *pending = 0;
                self.overlay = None;
            }
            return;
        }
        if action == 0 {
            self.overlay = None;
            return;
        }
        if action == overlay::TRANSLATE_PICKED {
            let Some(text) = overlay.take_picked_translation() else {
                return;
            };
            let options = self.options.borrow();
            let Some(provider) = self.plugins.translator(&options) else {
                drop(options);
                self.notify("请在扩展管理中选择默认翻译扩展");
                return;
            };
            if let Err(error) = self.picked_translation.show(
                self.instance,
                self.hwnd,
                &text,
                options.appearance.light(),
                provider,
            ) {
                report_error(Some(self.hwnd), "无法翻译选中文字", &error);
            }
            return;
        }
        if action == overlay::TEXT_PICK {
            if self.pending_plugin.is_some() {
                self.notify("已有插件任务正在运行，请稍后再试");
                return;
            }
            let Some(provider) = overlay.take_plugin().filter(|id| {
                self.plugins.is(id, plugins::Capability::Textpick)
                    && self.plugins.enabled(id, &self.options.borrow())
            }) else {
                return;
            };
            let engine = self.plugins.recognition(&self.options.borrow());
            match overlay.start_text_pick(&provider, &engine) {
                Ok(None) => {}
                Ok(Some((id, frame))) => {
                    let signal = Arc::new(AtomicBool::new(false));
                    let stop = signal.clone();
                    self.plugin_task(
                        PluginActivity::Row(provider.clone(), "识别中…"),
                        "正在识别截图文字…",
                        move |manager| {
                            let check = || {
                                if stop.load(Ordering::Acquire) {
                                    Err(Error::new(E_FAIL, "已取消取词"))
                                } else {
                                    Ok(())
                                }
                            };
                            // Rapid retries must not decompress multiple large OCR packages at once.
                            static PICK: Mutex<()> = Mutex::new(());
                            let _guard = PICK.lock().unwrap_or_else(|e| e.into_inner());
                            Ok(plugins::Outcome::Layout(
                                id,
                                manager.pick_layout(&provider, frame, engine, Some(&check)),
                            ))
                        },
                    );
                    if let Some(job) = self.pending_plugin.as_mut() {
                        job.pick = Some((id, signal));
                    } else if let Some(overlay) = &self.overlay {
                        overlay.text_pick_ready(id, Err(Error::new(E_FAIL, "无法启动取词任务")));
                    }
                }
                Err(error) => report_error(Some(overlay.hwnd()), "无法启动截图取词", &error),
            }
            return;
        }
        if action == THROUGH_CANVAS {
            if let Err(error) = overlay.click_through(true) {
                report_error(Some(overlay.hwnd()), "无法启用鼠标穿透", &error);
            }
            return;
        }
        let plugin = (action == overlay::PLUGIN_SELECTION)
            .then(|| overlay.take_plugin())
            .flatten();
        if let Some(id) = plugin
            .as_deref()
            .filter(|id| self.plugins.is(id, plugins::Capability::Interactive))
        {
            let Some(bounds) = overlay.desktop_selection() else {
                return;
            };
            if self.sessions.capturing() {
                self.notify("正在采集屏幕，请先在插件窗口或托盘中结束采集");
                return;
            }
            if !self.plugins.enabled(id, &self.options.borrow()) {
                self.notify("请先在扩展管理中启用插件");
                return;
            }
            // Close the overlay before launching the plugin. Do not compose or encode the frame.
            self.overlay = None;
            let control = plugins::interactive::Control::default();
            let signal = control.clone();
            let manager = self.plugins.clone();
            let id = id.to_owned();
            let light = self.options.borrow().appearance.light();
            match self.plugin_worker(move || manager.interact(&id, bounds, signal, light)) {
                Ok(task) => self.sessions.add(control, task),
                Err(e) => report_error(Some(self.hwnd), "无法启动屏幕采集", &e.into()),
            }
            return;
        }
        let overlay = self.overlay.take().unwrap();
        let started = std::time::Instant::now();
        let result = overlay.image().and_then(|image| {
            slow_stage("选区合成", started);
            let Some(image) = image else {
                return Ok(false);
            };
            if matches!(action, COPY_SELECTION | SAVE_SELECTION | PIN_SELECTION)
                && let effects = self.plugins.automatic_actions(&self.options.borrow())?
                && !effects.is_empty()
            {
                if self.pending_plugin.is_some() {
                    return Err(Error::new(E_FAIL, "正在处理其他插件任务，请稍后再试"));
                }
                let original = image;
                let source = original.clone();
                let activity = PluginActivity::Row(effects[0].id.clone(), effects[0].activity);
                let task = self
                    .spawn_plugin_task(move |manager| {
                        let output = manager.apply_actions(&effects, &source)?;
                        Ok(plugins::Outcome::Image(String::new(), output, None))
                    })
                    .ok_or_else(|| Error::new(E_FAIL, "无法启动图片处理插件，已取消输出"))?;
                self.pending_plugin = Some(PluginJob {
                    pick: None,
                    task,
                    activity,
                    editor_owner: None,
                    comparison: None,
                });
                self.auto_output = Some((action, original));
                unsafe {
                    let _ = EnableWindow(overlay.hwnd(), false);
                }
                return Ok(false);
            }
            match action {
                COPY_SELECTION | SAVE_SELECTION | PIN_SELECTION => {
                    self.output_selection(overlay.hwnd(), action, image, None)
                }
                overlay::PLUGIN_SELECTION => {
                    let id =
                        plugin.ok_or_else(|| Error::new(E_FAIL, "找不到选中的插件，请重新截图"))?;
                    self.run_plugin(id, image)?;
                    Ok(false)
                }
                OCR_SELECTION => {
                    self.start_ocr(image);
                    Ok(false)
                }
                _ => Ok(false),
            }
        });
        match result {
            Ok(true) => {}
            Ok(false) => self.overlay = Some(overlay),
            Err(error) => {
                report_error(Some(overlay.hwnd()), "截图处理失败，请重试", &error);
                self.overlay = Some(overlay);
            }
        }
    }

    // Only a clean PNG can double as the history file. Automatic effects
    // always leave the original capture in history.
    fn output_selection(
        &mut self,
        owner: HWND,
        action: usize,
        image: Arc<Frame>,
        original: Option<Arc<Frame>>,
    ) -> Result<bool> {
        let source = match action {
            COPY_SELECTION => {
                let started = std::time::Instant::now();
                clipboard::copy_image(self.hwnd, &image)?;
                slow_stage("写入剪贴板", started);
                "复制"
            }
            SAVE_SELECTION => {
                let request = image_jobs::Request::capture(image, original, &self.options.borrow());
                return self.save_image(owner, request);
            }
            PIN_SELECTION => {
                pin::show(
                    self.instance,
                    self.hwnd,
                    image.clone(),
                    false,
                    self.options.clone(),
                )?;
                "贴图"
            }
            _ => return Ok(false),
        };
        let record =
            history::Record::capture(original.unwrap_or(image), source, &self.options.borrow());
        self.record_history(record);
        Ok(true)
    }

    fn finish_auto_output(
        &mut self,
        action: usize,
        original: Arc<Frame>,
        outcome: Result<plugins::Outcome>,
    ) {
        if action == 0 {
            return;
        }
        let Some(overlay) = self.overlay.take() else {
            return;
        };
        let owner = overlay.hwnd();
        unsafe {
            let _ = EnableWindow(owner, true);
        }
        let result = (|| -> Result<bool> {
            let plugins::Outcome::Image(_, image, _) = outcome? else {
                return Err(Error::new(E_FAIL, "未收到处理后的图片"));
            };
            self.output_selection(owner, action, Arc::new(image), Some(original))
        })();
        if !matches!(result, Ok(true)) {
            let _ = overlay.focus();
            if let Err(e) = result {
                report_error(Some(owner), "图片处理失败，未输出截图", &e);
            }
            self.overlay = Some(overlay);
        }
    }

    // Keep setup, updates and restart blocked until every preview exits.
    fn capture_busy(&self) -> bool {
        self.overlay.is_some() || self.pending.is_some() || !self.sessions.is_empty()
    }

    fn show_canvas(&mut self, transparent: bool, image: bool) {
        if self.capture_busy() {
            self.start_capture_with(CaptureMode::Region);
            return;
        }
        let result = (|| {
            let image = if image {
                let Some(image) = output::open_image(self.hwnd)? else {
                    return Ok(None);
                };
                Some(image)
            } else {
                None
            };
            Overlay::show_canvas(self.instance, self.hwnd, transparent, image).map(Some)
        })();
        match result {
            Ok(Some(canvas)) => {
                self.configure_overlay(&canvas);
                self.overlay = Some(canvas);
            }
            Ok(None) => {}
            Err(error) => report_error(Some(self.hwnd), "打开演示画布失败", &error),
        }
    }

    fn record_history(&mut self, record: Box<history::Record>) {
        if self.history.is_none() {
            return;
        }
        let region = record.region();
        let write = history::Write::Record(record);
        // A saturated history disk must never prevent a copy, save or pin.
        // Allow one unusually large multi-monitor capture to wait by itself.
        if !self.history_queue.is_empty()
            && (self.history_queue.len() >= 4
                || self
                    .history_queue
                    .iter()
                    .map(history::Write::bytes)
                    .sum::<usize>()
                    .saturating_add(write.bytes())
                    > 64 * 1024 * 1024)
        {
            self.notify("截图已处理，历史写入繁忙，本次未加入历史");
            return;
        }
        if self.pending_region.is_none_or(|prev| region.0 > prev.0) {
            self.pending_region = Some(region);
        }
        self.history_queue.push_back(write);
        self.advance_history();
    }

    fn delete_history(&mut self, id: Option<String>) {
        if self.history.is_some() {
            self.images.cancel_deleted(id.as_deref());
            history::Write::queue_delete(&mut self.history_queue, id, self.pending_region);
            self.advance_history();
        }
    }

    // Only the active job may commit an index. Resolve deletes by ID on
    // that job's snapshot, so a delayed click never deletes a different row.
    fn advance_history(&mut self) {
        while self.history_write.is_none() {
            let Some(write) = self.history_queue.pop_front() else {
                self.pending_region = None;
                break;
            };
            let history = self.history.clone().unwrap();
            match self.background_task(
                "st-history",
                WM_HISTORY_READY,
                Box::new(move || write.apply(history)),
            ) {
                Ok(task) => self.history_write = Some(task),
                Err(e) => self.history_written(Err(e.into())),
            }
        }
    }

    fn history_written(&mut self, result: Result<history::History>) {
        match result {
            Ok(history) => {
                if let Some(window) = &self.settings_window {
                    window.history_usage(history.usage());
                }
                if let Some(panel) = &self.history_window {
                    panel.refresh(&history);
                }
                self.history = Some(history);
            }
            Err(error) => {
                log_error("历史记录写入失败", &error);
                self.notify("无法更新截图历史");
            }
        }
    }

    // Only shutdown waits for disk I/O. There is no permanent writer thread.
    fn flush_history(&mut self) {
        if let Some(task) = self.history_write.take() {
            self.history_written(task.finish());
        }
        while let Some(write) = self.history_queue.pop_front() {
            let result = write.apply(self.history.clone().unwrap());
            self.history_written(result);
        }
    }

    fn open_history(&mut self) {
        if self.history_write.is_some() {
            self.show_after_write = true;
            return;
        }
        if let Err(error) = self.show_history() {
            report_error(Some(self.hwnd), "截图历史操作失败", &error);
        }
        if let (Some(window), Some(history)) = (&self.settings_window, &self.history) {
            window.history_usage(history.usage());
        }
    }

    fn show_history(&mut self) -> Result<()> {
        let Some(history) = &mut self.history else {
            self.notify("截图历史暂不可用");
            return Ok(());
        };
        let options = self.options.borrow();
        history.prune(&options)?;
        self.history_window = Some(history::Window::show(
            self.instance,
            self.hwnd,
            history,
            &options,
        )?);
        Ok(())
    }

    fn history_command(
        &mut self,
        window: isize,
        action: history::Action,
        id: Option<&str>,
    ) -> Result<()> {
        use history::Action;
        if !self
            .history_window
            .as_ref()
            .is_some_and(|w| w.hwnd().0 as isize == window)
        {
            return Ok(());
        }
        if action != Action::Delete {
            self.history_window = None;
        }
        if action == Action::Manage {
            self.show_settings(settings::Page::History);
            return Ok(());
        }
        let Some(history) = &mut self.history else {
            return Ok(());
        };
        if action == Action::Clear {
            if popup::dialog::clear_history(self.hwnd) {
                self.delete_history(None);
            }
            return Ok(());
        }
        // Resolve the snapshot by ID so a stale click cannot act on a new row.
        let Some(index) = id.and_then(|id| history.index_of(id)) else {
            return Ok(());
        };
        if action == Action::Delete {
            self.delete_history(id.map(str::to_owned));
            return Ok(());
        }
        let source = history.clone();
        self.load_image(source, index, id.unwrap().to_owned(), action)
    }

    fn show_clipboard(&mut self) {
        if !self.options.borrow().clipboard_history {
            return;
        }
        if let Some(window) = &self.clipboard_window {
            window.focus();
            return;
        }
        let result = (|| {
            let options = self.options.borrow();
            if self.clipboard_history.is_none() {
                self.clipboard_history = Some(clipboard_history::History::open(&options)?);
            }
            let history = self.clipboard_history.as_mut().unwrap();
            history.prune(&options)?;
            self.clipboard_window = Some(clipboard_history::Window::show(
                self.instance,
                self.hwnd,
                history,
            )?);
            if let Some(window) = &self.clipboard_window {
                window.set_ocr(options.extensions.ocr.enabled);
            }
            Ok(())
        })();
        if let Err(error) = result {
            report_error(Some(self.hwnd), "打开剪贴板历史失败", &error);
        }
    }

    fn clipboard_changed(&mut self) {
        if self.clipboard_write.is_some() || !self.options.borrow().clipboard_history {
            return;
        }
        let Some(snapshot) = self
            .clipboard_history
            .as_mut()
            .and_then(|history| history.next_capture(clipboard::sequence()))
        else {
            return;
        };
        let options = self.options.borrow().clone();
        match self.background_task(
            "st-clipboard",
            WM_HISTORY_READY,
            Box::new(move || snapshot.capture(&options)),
        ) {
            Ok(task) => self.clipboard_write = Some(task),
            Err(e) => eprintln!("Clipboard history worker failed: {e}"),
        }
    }

    fn clipboard_ready(&mut self) {
        let Some(result) = self.clipboard_write.as_ref().and_then(Pending::take_result) else {
            return;
        };
        self.clipboard_write = None;
        if let Some(history) = self.clipboard_history.as_mut() {
            let result = result.and_then(|item| match item {
                Some(record) => history.publish(record, &self.options.borrow()),
                None => Ok(false),
            });
            match result {
                Ok(true) => {
                    if let Some(window) = &mut self.clipboard_window {
                        let _ = window.refresh(history);
                    }
                }
                Err(e) => eprintln!("Clipboard history capture failed: {e}"),
                _ => {}
            }
        }
        // One reader at a time. Coalesce changes that arrived during encoding.
        self.clipboard_changed();
    }

    fn clipboard_command(&mut self, action: usize, id: isize) {
        use clipboard_history::{CLEAR, CLOSE, COPY, DELETE, OCR, PIN, SEARCH};
        let Some(window) = &mut self.clipboard_window else {
            return;
        };
        let hwnd = window.hwnd();
        if hwnd.0 as isize != id {
            return;
        }
        if action == CLOSE {
            self.clipboard_window = None;
            return;
        }
        let Some(history) = &mut self.clipboard_history else {
            return;
        };
        if action == clipboard_history::SELECT {
            window.update_actions(history);
            return;
        }
        if action == clipboard_history::LOADED {
            let _ = window.loaded(history);
            return;
        }
        let result = (|| {
            if action == CLEAR {
                if popup::dialog::confirm(
                    hwnd,
                    "清空剪贴板历史？",
                    "所有剪贴板历史记录都将被删除，此操作无法撤销。",
                    "清空",
                    true,
                ) {
                    self.clipboard_write = None;
                    history.clear(clipboard::sequence())?;
                }
            } else if let Some(index) = window.selected() {
                match action {
                    DELETE => history.delete(index)?,
                    COPY => history.get(index)?.copy(hwnd)?,
                    PIN | OCR => return history.get(index)?.image().map(Some),
                    _ => {}
                }
            }
            if matches!(action, SEARCH | DELETE | CLEAR) {
                window.refresh(history)?;
            }
            Ok(None)
        })();
        match result {
            Ok(Some(frame)) if action == PIN => self.pin_image(frame),
            Ok(Some(frame)) => self.start_ocr(frame),
            Ok(None) => {}
            Err(error) => report_error(Some(hwnd), "剪贴板历史操作失败", &error),
        }
    }

    fn pin_from_clipboard(&self) {
        match pin::paste(self.instance, self.hwnd, self.options.clone()) {
            Ok(true) => self.raise_overlay(),
            Ok(false) => self.notify("剪贴板中没有可贴出的图片"),
            Err(error) => report_error(Some(self.hwnd), "贴图失败", &error),
        }
    }

    fn start_ocr(&mut self, frame: impl Into<Arc<Frame>>) {
        if !self.options.borrow().extensions.ocr.enabled {
            return;
        }
        if self.pending_ocr.is_some() {
            self.notify("正在识别文字");
            return;
        }
        let manager = self.plugins.clone();
        let engine = manager.recognition(&self.options.borrow());
        let frame = frame.into();
        let window = {
            let view = ocr::View::recognition(
                self.options.borrow().appearance.light(),
                frame.clone(),
                manager.translator(&self.options.borrow()),
            );
            match ocr::PluginWindow::open(
                self.instance,
                self.hwnd,
                "文字识别",
                "正在本机识别文字…",
                view,
            ) {
                Ok(window) => window,
                Err(err) => {
                    report_error(Some(self.hwnd), "无法打开文字识别", &err);
                    return;
                }
            }
        };
        match self.background_task(
            "offline-ocr",
            WM_OCR_READY,
            Box::new(move || ocr::recognize_content(&frame, |frame| engine.text(&manager, frame))),
        ) {
            Ok(task) => self.pending_ocr = Some(OcrJob { task, window }),
            Err(error) => report_error(
                Some(self.hwnd),
                "无法启动文字识别",
                &Error::new(E_FAIL, error.to_string()),
            ),
        }
    }

    fn ocr_ready(&mut self) {
        let Some(result) = self
            .pending_ocr
            .as_ref()
            .and_then(|job| job.task.take_result())
        else {
            return;
        };
        let window = self.pending_ocr.take().unwrap().window;
        let display = match result {
            Ok(text) => window.text_result(&text),
            Err(err) => window.complete(&user_message(&err), false),
        };
        if let Err(err) = display {
            report_error(Some(self.hwnd), "无法显示识别结果", &err);
        }
    }

    fn backup_pins(&mut self) {
        if !self.pin_backup_ready || !self.options.borrow().restore_pins {
            return;
        }
        if self.pin_write.is_some() {
            // Take one fresh snapshot on completion instead of polling a slow disk.
            self.pin_backup_dirty = true;
            return;
        }
        let task = pin::snapshot(self.hwnd).and_then(|snapshot| {
            self.background_task(
                "st-pins",
                WM_HISTORY_READY,
                Box::new(move || snapshot.save()),
            )
            .map_err(Error::from)
        });
        match task {
            Ok(task) => self.pin_write = Some(task),
            Err(err) => log_error("贴图备份失败", &err),
        }
    }

    fn pin_image(&self, frame: Frame) {
        if let Err(error) = pin::show(self.instance, self.hwnd, frame, true, self.options.clone()) {
            report_error(Some(self.hwnd), "贴图失败", &error);
        } else {
            self.raise_overlay();
        }
    }

    fn raise_overlay(&self) {
        if let Some(overlay) = &self.overlay {
            unsafe {
                let _ = SetWindowPos(
                    overlay.hwnd(),
                    Some(HWND_TOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
        }
    }

    fn show_settings(&mut self, page: settings::Page) {
        if self.settings_window.is_none() {
            // At sign-in the tray host may start before the desktop is ready.
            if self.plugins.access_error().is_some()
                && let Ok(manager) = plugins::Manager::load()
            {
                self.update_plugins(manager);
            }
            match settings::Window::new(self.instance, self.hwnd, self.plugins.access_error()) {
                Ok(w) => self.settings_window = Some(w),
                Err(e) => return report_error(Some(self.hwnd), "打开设置失败", &e),
            }
        }
        self.sync_settings();
        if let Some(window) = &self.settings_window
            && let Err(e) = window.show(page)
        {
            report_error(Some(self.hwnd), "显示设置失败", &e);
        }
    }

    fn update_plugins(&mut self, manager: plugins::Manager) {
        let options = self.options.borrow();
        if self.plugins.can_translate(&options) != manager.can_translate(&options) {
            if self.hotkey_registered[SELECTION_INDEX] {
                unsafe {
                    let _ = UnregisterHotKey(Some(self.hwnd), HOTKEY_SELECTION);
                }
            }
            let mut keys = [None; settings::HOTKEY_COUNT];
            keys[SELECTION_INDEX] = active_keys(&options, &manager)
                .ok()
                .and_then(|k| k[SELECTION_INDEX]);
            self.hotkey_registered[SELECTION_INDEX] =
                register_startup_hotkeys(self.hwnd, keys)[SELECTION_INDEX];
        }
        self.plugins.update_installed(manager);
        let keys = self.plugins.bindings(&options, true);
        if let Err(err) = keys.and_then(|keys| self.extension_keys.sync(self.hwnd, &keys, false)) {
            self.plugin_status = err.message();
        }
        if let Some(overlay) = &self.overlay {
            self.configure_overlay(overlay)
        }
    }

    fn configure_overlay(&self, overlay: &Overlay) {
        let s = self.options.borrow();
        overlay.set_appearance(s.appearance);
        overlay.set_extensions(&s, self.plugins.shortcuts(&s));
    }

    fn advance_ocr_translation(&mut self) {
        if self.pending_plugin.is_some() {
            return;
        }
        while let Some(request) = self.translation_queue.pop_front() {
            if !request.current() {
                continue;
            }
            let Some(provider) = request
                .provider()
                .or_else(|| self.plugins.translator(&self.options.borrow()))
                .filter(|id| {
                    self.plugins.is(id, plugins::Capability::Translate)
                        && self.plugins.enabled(id, &self.options.borrow())
                })
            else {
                request.complete(Err(Error::new(
                    E_FAIL,
                    "请在扩展管理中启用翻译扩展并设为默认。",
                )));
                continue;
            };
            let manager = self.plugins.clone();
            let task = request.work(provider.clone()).and_then(|work| {
                self.plugin_worker(move || work(manager))
                    .map_err(Error::from)
            });
            match task {
                Ok(task) => {
                    self.pending_plugin = Some(PluginJob {
                        pick: None,
                        task,
                        activity: PluginActivity::Row(provider, "翻译中…"),
                        comparison: Some(request),
                        editor_owner: None,
                    });
                    self.plugin_status = "正在翻译识别文字…".into();
                    self.sync_settings();
                    return;
                }
                Err(error) => request.complete(Err(error)),
            }
        }
    }

    fn translate_selection(&mut self) {
        if !self.hotkey_registered[SELECTION_INDEX] {
            return;
        }
        let provider = self.plugins.translator(&self.options.borrow());
        if let Some(provider) = provider {
            self.translate_with(provider);
        }
    }

    fn translate_with(&mut self, provider: String) {
        if self.pending_plugin.is_some() {
            self.notify("已有插件任务正在运行");
            return;
        }
        match selection::Progress::start() {
            Ok((progress, request)) => {
                self.plugin_task(
                    PluginActivity::Row(provider.clone(), "翻译中…"),
                    "正在翻译选中文字…",
                    move |m| m.translate_selection(&provider, request),
                );
                if self.pending_plugin.is_some() {
                    self.selection_progress = Some(progress);
                }
            }
            Err(error) => self.notify(&user_message(&error)),
        }
    }

    fn extract_image(&mut self, id: &str, frame: Arc<Frame>) {
        let provider = id.to_owned();
        let Some(tools) = self.plugins.tools(id) else {
            return;
        };
        if let Err(e) = self.run_plugin_window(id, tools.progress, None, move |manager| {
            manager.extract_watermark(&provider, &frame)
        }) {
            report_error(Some(self.hwnd), "提取失败", &e);
        }
    }

    fn run_plugin(&mut self, id: String, frame: Arc<Frame>) -> Result<()> {
        if self.plugins.outputs_image(&id)
            && self.plugins.configurable(&id)
            && self.plugins.enabled(&id, &self.options.borrow())
            && let Some(editor) = self.plugins.preview_editor(&id)?
        {
            return ocr::edit_image(
                self.instance,
                self.hwnd,
                self.plugins.clone(),
                editor,
                frame,
                self.options.clone(),
            );
        }
        let progress = if self.plugins.is(&id, plugins::Capability::Translate) {
            "正在识别选区文字并翻译，请稍候…"
        } else {
            "正在处理图片，请稍候…"
        };
        let plugin_id = id.clone();
        let engine = self.plugins.recognition(&self.options.borrow());
        self.run_plugin_window(&plugin_id, progress, Some(frame.clone()), move |manager| {
            manager.run(&id, &frame, engine)
        })
    }

    fn retry_image(
        &mut self,
        window: ocr::PluginWindow,
        id: String,
        source: Arc<Frame>,
        index: u32,
    ) {
        let message = if self.pending_plugin.is_some() {
            "已有插件任务正在运行，请稍后重试。"
        } else if !self.plugins.outputs_image(&id)
            || !self.plugins.enabled(&id, &self.options.borrow())
        {
            "图片插件不可用，请检查扩展管理。"
        } else {
            let engine = self.plugins.recognition(&self.options.borrow());
            self.plugin_task(
                PluginActivity::Row(id.clone(), "处理中…"),
                "正在重新生成图片…",
                move |manager| manager.run_variant(&id, &source, engine, index),
            );
            if self.pending_plugin.is_some() {
                self.plugin_window = Some(window);
                return;
            }
            "无法启动图片插件，请稍后重试。"
        };
        if let Err(e) = window.complete(message, false) {
            report_error(Some(self.hwnd), "无法重新生成图片", &e);
        }
    }

    fn retry_translation(&mut self, window: ocr::PluginWindow, frame: Arc<Frame>) -> Result<()> {
        if self.pending_plugin.is_some() {
            return window.needs_setup(Some("已有插件任务正在运行，请稍后点击「重新翻译」。"));
        }
        let Some(provider) = window.translator().filter(|id| {
            self.plugins.is(id, plugins::Capability::Translate)
                && self.plugins.enabled(id, &self.options.borrow())
        }) else {
            return window.needs_setup(Some("请先在扩展管理中启用翻译扩展，再点击「重新翻译」。"));
        };
        let engine = self.plugins.recognition(&self.options.borrow());
        self.plugin_task(
            PluginActivity::Row(provider.clone(), "翻译中…"),
            "正在识别选区文字并翻译，请稍候…",
            move |m| m.run(&provider, &frame, engine),
        );
        if self.pending_plugin.is_none() {
            return window.needs_setup(Some("翻译任务未能启动，请稍后重试。"));
        }
        self.plugin_window = Some(window);
        Ok(())
    }

    fn run_plugin_window(
        &mut self,
        id: &str,
        progress: &str,
        image: Option<Arc<Frame>>,
        job: impl FnOnce(plugins::Manager) -> Result<plugins::Outcome> + Send + 'static,
    ) -> Result<()> {
        if let Some(window) = &self.plugin_window {
            window.focus();
            return Ok(());
        }
        if self.pending_plugin.is_some() {
            return Err(Error::new(E_FAIL, "已有插件任务正在运行，请稍后重试"));
        }
        if !self.plugins.enabled(id, &self.options.borrow()) {
            return Err(Error::new(E_FAIL, "插件已停用，请在扩展管理中启用"));
        }
        let name = self.plugins.plugin_name(id)?;
        let view = ocr::View::plugin(&self.plugins, &self.options.borrow(), id, image);
        let window = ocr::PluginWindow::open(self.instance, self.hwnd, &name, progress, view)?;
        self.plugin_task(PluginActivity::Row(id.into(), "运行中…"), progress, job);
        if self.pending_plugin.is_some() {
            self.plugin_window = Some(window);
        }
        Ok(())
    }

    fn plugin_task(
        &mut self,
        activity: PluginActivity,
        status: &str,
        job: impl FnOnce(plugins::Manager) -> Result<plugins::Outcome> + Send + 'static,
    ) {
        if let Some(task) = self.spawn_plugin_task(job) {
            self.pending_plugin = Some(PluginJob {
                pick: None,
                task,
                activity,
                editor_owner: None,
                comparison: None,
            });
            self.plugin_status = status.to_owned();
            self.sync_settings();
        }
    }

    fn open_plugin_settings(&mut self, id: String) {
        if let Some(window) = &self.settings_window
            && let Some(task) = self.spawn_plugin_task(move |m| m.open_editor(&id))
        {
            self.pending_plugin = Some(PluginJob {
                pick: None,
                task,
                activity: PluginActivity::Background,
                editor_owner: Some(window.hwnd()),
                comparison: None,
            });
            window.begin_editor_load();
        }
    }

    fn spawn_plugin_task(
        &self,
        job: impl FnOnce(plugins::Manager) -> Result<plugins::Outcome> + Send + 'static,
    ) -> Option<Pending<plugins::Outcome>> {
        if self.pending_plugin.is_some() {
            self.notify("已有插件任务正在运行");
            return None;
        }
        let manager = self.plugins.clone();
        match self.plugin_worker(move || job(manager)) {
            Ok(task) => Some(task),
            Err(e) => {
                report_error(Some(self.hwnd), "无法启动插件任务", &e.into());
                None
            }
        }
    }

    fn plugin_worker<T: Send + 'static>(
        &self,
        job: impl FnOnce() -> Result<T> + Send + 'static,
    ) -> std::io::Result<Pending<T>> {
        self.background_task("st-plugin", WM_PLUGIN_READY, Box::new(job))
    }

    // Share thread setup and panic handling across different job closures.
    #[inline(never)]
    fn background_task<T: Send + 'static>(
        &self,
        name: &str,
        message: u32,
        job: Box<dyn FnOnce() -> Result<T> + Send>,
    ) -> std::io::Result<Pending<T>> {
        Pending::start(name, Some((self.hwnd, message, 0)), job)
    }

    fn refresh_catalog(&mut self) {
        if self.pending_catalog.is_some() {
            return;
        }
        if self.pending_plugin.is_none() && !self.plugin_updates.busy() {
            self.plugin_status.clear();
        }
        self.plugin_updates.fresh = false;
        self.catalog_status = match self.plugin_worker(plugins::refresh_catalog) {
            Ok(task) => {
                self.pending_catalog = Some(task);
                "正在更新插件目录…".into()
            }
            Err(_) => {
                self.finish_auto_check(false);
                "无法启动目录刷新，请稍后重新打开当前页面".into()
            }
        };
        self.sync_settings();
    }

    fn catalog_ready(&mut self) {
        let Some(task) = &self.pending_catalog else {
            return;
        };
        let Some(result) = task.take_result() else {
            return;
        };
        self.pending_catalog = None;
        self.catalog_status = match result {
            Ok(catalog) => {
                self.plugins.set_catalog(catalog);
                self.plugin_updates.fresh = true;
                self.finish_auto_check(true);
                String::new()
            }
            Err(err) => {
                self.finish_auto_check(false);
                log_error("更新插件目录失败", &err);
                plugins::catalog_error(&err).into()
            }
        };
        self.sync_settings();
    }

    fn plugin_ready(&mut self) {
        let Some(pending) = self.pending_plugin.as_ref() else {
            return;
        };
        let Some(outcome) = pending.task.take_result() else {
            return;
        };
        let pending = self.pending_plugin.take().unwrap();
        if let Some((action, original)) = self.auto_output.take() {
            self.finish_auto_output(action, original, outcome);
            self.sync_settings();
            return;
        }
        if let Some(request) = pending.comparison {
            self.plugin_status.clear();
            request.complete(outcome);
            self.sync_settings();
            return;
        }
        let editor_owner = pending.editor_owner;
        if self.plugin_updates.installing {
            self.finish_plugin_install(outcome);
            return;
        }
        let window = self.plugin_window.take();
        let selection = self.selection_progress.take().is_some();
        self.plugin_status.clear();
        if let Some(hwnd) = editor_owner {
            // Do not reopen settings or switch back if the user left the page.
            let Some(window) = &self.settings_window else {
                return;
            };
            if window.hwnd() != hwnd || !window.showing_extensions() {
                self.sync_settings();
                return;
            }
            if let Ok(plugins::Outcome::Editor(editor)) = outcome {
                if let Err(e) = window.edit_plugin(editor) {
                    self.sync_settings();
                    report_error(Some(hwnd), "打开插件设置失败", &e);
                }
                return;
            }
        }
        let owner = self
            .overlay
            .as_ref()
            .map(Overlay::hwnd)
            .or_else(|| self.settings_window.as_ref().map(settings::Window::hwnd))
            .unwrap_or(self.hwnd);
        match outcome {
            Ok(plugins::Outcome::Updated(manager, msg)) => {
                let activation = manager.install_settings(&self.plugins, &self.options.borrow());
                self.plugin_status = msg;
                if let Some(settings) = activation
                    && let Err(err) = self.apply_settings(settings)
                {
                    self.plugin_status.push_str("，插件设置未保存");
                    report_error(Some(owner), "未能保存插件设置", &err);
                }
                self.update_plugins(manager);
            }
            Ok(plugins::Outcome::Translation { .. }) => {
                // Comparison jobs are consumed by their originating window above.
                log_error("翻译窗口已关闭", &Error::new(E_FAIL, "缺少翻译请求"));
            }
            Ok(plugins::Outcome::TranslationSetup) => {
                if let Some(w) = window
                    && let Err(e) = w.needs_setup(None)
                {
                    report_error(Some(owner), "无法显示翻译设置提示", &e);
                }
            }
            Ok(plugins::Outcome::Editor(editor)) => {
                drop(window);
                let from_capture = self.plugins.outputs_image(&editor.id)
                    || (self.plugins.is(&editor.id, plugins::Capability::Translate)
                        && (!selection || self.overlay.is_some()));
                if from_capture
                    && let Some(panel) = &self.settings_window
                    && panel.editing_plugin()
                {
                    // A second click must not overwrite an unsaved editor.
                    if let Err(e) = panel.raise_for_capture() {
                        report_error(Some(owner), "无法显示插件设置", &e);
                    }
                } else {
                    self.show_settings(settings::Page::Extensions);
                    if let Some(panel) = &self.settings_window
                        && let Err(e) = panel.edit_plugin(editor).and_then(|()| {
                            if from_capture {
                                panel.raise_for_capture()?;
                            }
                            Ok(())
                        })
                    {
                        report_error(Some(owner), "打开插件设置失败", &e);
                    }
                }
            }
            Ok(plugins::Outcome::Checked(action, options)) => {
                if let Some(window) = &self.settings_window
                    && let Err(e) = window.plugin_checked(action, options)
                {
                    report_error(Some(window.hwnd()), "插件设置操作失败", &e);
                }
            }
            Ok(plugins::Outcome::Layout(id, result)) => {
                if let Some(overlay) = &self.overlay {
                    overlay.text_pick_ready(id, result);
                }
            }
            Ok(plugins::Outcome::Selection(text)) => {
                if let Some(text) = text
                    && let Err(e) = ocr::preview(
                        self.instance,
                        self.hwnd,
                        &text,
                        "划词翻译 · 译文",
                        self.options.borrow().appearance.light(),
                    )
                {
                    self.notify(&user_message(&e));
                }
            }
            Err(e) if selection => {
                let message = user_message(&e);
                if ocr::preview(
                    self.instance,
                    self.hwnd,
                    &message,
                    "划词翻译 · 未完成",
                    self.options.borrow().appearance.light(),
                )
                .is_err()
                {
                    self.notify(&message);
                }
            }
            Ok(plugins::Outcome::Image(name, image, variation)) => {
                if let Some(w) = window
                    && let Err(e) = w.show_image(
                        self.instance,
                        self.hwnd,
                        &name,
                        image,
                        self.options.clone(),
                        variation,
                    )
                {
                    report_error(Some(owner), "无法预览图片", &e);
                }
            }
            Ok(plugins::Outcome::Text(name, text)) => {
                let result = match window {
                    Some(w) => w.text_result(&text),
                    None => ocr::show_result(
                        self.instance,
                        self.hwnd,
                        &text,
                        self.options.borrow().appearance.light(),
                        &name,
                    ),
                };
                if let Err(e) = result {
                    report_error(Some(owner), "无法显示插件结果", &e)
                }
            }
            Err(e) if window.is_some() => {
                log_error("图片插件运行失败", &e);
                let message = format!("处理失败\r\n\r\n{}", user_message(&e));
                if let Some(w) = window
                    && let Err(err) = w.complete(&message, false)
                {
                    report_error(Some(owner), "无法显示插件错误", &err);
                }
            }
            Err(e)
                if self
                    .settings_window
                    .as_ref()
                    .is_some_and(|w| w.showing_plugins()) =>
            {
                log_error("插件操作失败", &e);
                self.plugin_status = user_message(&e);
                if let Some(window) = &self.settings_window {
                    window.plugin_error(&self.plugin_status);
                }
            }
            Err(e) => report_error(Some(owner), "插件操作失败", &e),
        }
        self.sync_settings();
    }

    fn sync_settings(&self) {
        let Some(window) = &self.settings_window else {
            return;
        };
        let batch = self
            .plugin_updates
            .activity()
            .filter(|_| !window.editing_plugin());
        window.set_plugin_activity(
            self.pending_plugin
                .as_ref()
                .map(|job| &job.activity)
                .or(batch.as_ref()),
        );
        window.set_update_state(
            self.pending_catalog.is_some(),
            self.plugin_updates.fresh,
            self.plugin_updates.progress(),
        );
        let progress = self
            .plugin_updates
            .status()
            .filter(|_| !window.editing_plugin());
        let notice = window
            .update_category()
            .and_then(|category| self.plugins.migration_notice(category));
        if let Err(e) = window.sync_with_plugins(
            &self.options.borrow(),
            self.history.as_ref().map(history::History::usage),
            self.plugins.rows(&self.options.borrow()),
            if let Some(status) = &progress {
                status
            } else if self.plugin_status.is_empty() {
                notice.as_deref().unwrap_or(&self.catalog_status)
            } else {
                &self.plugin_status
            },
        ) {
            report_error(Some(window.hwnd()), "刷新设置失败", &e);
        }
    }

    // Keep the transfer alive even if Settings is hidden. Revisit a verified
    // download after each host event, including the end of a capture or edit.
    fn advance_app_update(&mut self) -> bool {
        let Some(window) = self
            .settings_window
            .as_ref()
            .filter(|w| w.ready_to_install())
        else {
            return false;
        };
        let pins = pin::has_open_pins(self.hwnd);
        let wait = if self.capture_busy()
            || self.images.saving()
            || self.pin_write.is_some()
            || self.pending_ocr.is_some()
            || self.pending_plugin.is_some()
            || self.plugin_updates.busy()
            || !self.translation_queue.is_empty()
        {
            Some("更新已就绪，当前任务结束后自动重启")
        } else if ocr::has_results() {
            Some("更新已就绪，关闭识别和翻译窗口后自动重启")
        } else if window.editing_plugin() {
            Some("更新已就绪，完成插件设置后自动重启")
        } else if pins && (!self.options.borrow().restore_pins || !self.pin_backup_ready) {
            Some("更新已就绪，请保存并关闭贴图，随后将自动重启")
        } else {
            None
        };
        if let Some(reason) = wait {
            if window.wait_to_install(reason) {
                self.notify(reason);
            }
            return false;
        }
        let install = || -> Result<updates::Installed> {
            if pins {
                pin::snapshot(self.hwnd)?.save()?;
            }
            updates::resume()?
                .ok_or_else(|| Error::new(E_FAIL, "没有可用的更新文件，请重新检查更新"))
        };
        match install() {
            Ok(update) => {
                if pins {
                    self.pin_backup_ready = false;
                }
                self.installed = Some(update);
                true
            }
            Err(err) => {
                window.update_failed();
                report_error(Some(self.hwnd), "安装更新失败", &err);
                false
            }
        }
    }

    fn restart_from_settings(&self, for_update: bool) {
        let Some(window) = &self.settings_window else {
            return;
        };
        let hwnd = window.hwnd();
        if self.capture_busy()
            || self.images.saving()
            || self.pending_ocr.is_some()
            || self.pending_plugin.is_some()
            || self.plugin_updates.busy()
            || ocr::has_results()
            || window.editing_plugin()
            || window.updating_app()
        {
            self.notify("请先结束当前任务并关闭识别或翻译窗口，再重新启动 ST");
        } else {
            if (!self.options.borrow().restore_pins || !self.pin_backup_ready)
                && pin::has_open_pins(self.hwnd)
                && !popup::dialog::confirm(
                    hwnd,
                    "重新启动 ST？",
                    "当前贴图无法自动恢复，重启后这些贴图将关闭。",
                    "继续重启",
                    true,
                )
            {
                return;
            }
            let result = if admin::elevated() {
                admin::restart_normal(for_update)
            } else if for_update {
                return;
            } else {
                admin::restart(hwnd, 6)
            };
            match result {
                Ok(true) => {
                    HOST_EVENTS.with_borrow_mut(|events| events.push_front(HostEvent::Quit))
                }
                Ok(false) => {}
                Err(err) => report_error(Some(hwnd), "无法切换运行权限", &err),
            }
        }
    }

    fn settings_request(&mut self, id: isize) {
        use settings::Request;
        let Some(window) = &self.settings_window else {
            return;
        };
        let hwnd = window.hwnd();
        if hwnd.0 as isize != id {
            return;
        }
        let Some(change) = window.next_request() else {
            return;
        };
        window.input_feedback(None);
        match change {
            Request::UpdateNotice(reason) => {
                self.notify(reason);
            }
            Request::Close => {
                if window.updating_app() {
                    unsafe {
                        let _ = ShowWindow(hwnd, SW_HIDE);
                    }
                    self.notify("ST 将在后台继续更新，完成后自动重启");
                } else {
                    self.settings_window = None;
                }
            }
            Request::RefreshCatalog => {
                self.refresh_catalog();
            }
            Request::UpdateAll(category) => {
                if self.can_update_plugins() {
                    let list = self.plugins.updates(category, false);
                    if !list.is_empty()
                        && let Err(e) = window.confirm_updates(list)
                    {
                        report_error(Some(hwnd), "无法显示更新列表", &e);
                    }
                }
            }
            Request::UpdatesConfirmed(list) => {
                if self.can_update_plugins()
                    && !list.is_empty()
                    && list == self.plugins.updates(list[0].profile.category, false)
                {
                    self.plugin_updates.start(list, false);
                } else {
                    self.plugin_status = "更新列表已变化，请重新确认".into();
                }
                self.sync_settings();
            }
            Request::Plugin(plugins::Command::Download(id)) => {
                if let Some(prompt) = self.plugins.download_prompt(&id) {
                    if let Err(err) = window.confirm_download(prompt) {
                        report_error(Some(hwnd), "无法显示扩展确认窗口", &err);
                    }
                } else {
                    self.plugin_status = "扩展目录已变化，请重新选择扩展".into();
                    self.sync_settings();
                }
            }
            Request::DownloadConfirmed(prompt) => {
                if self.plugins.download_prompt(&prompt.id).as_ref() != Some(&prompt) {
                    self.plugin_status = "扩展目录已变化，请重新确认下载".into();
                    self.sync_settings();
                    return;
                }
                let label = if prompt.current.is_some() {
                    "更新中…"
                } else {
                    "下载中…"
                };
                let status = format!("正在下载并校验 {} v{}…", prompt.name, prompt.version);
                self.plugin_task(
                    PluginActivity::Row(prompt.id.clone(), label),
                    &status,
                    move |m| m.execute(plugins::Command::Download(prompt.id)),
                );
            }
            Request::Plugin(cmd) => {
                let (activity, status) = match &cmd {
                    plugins::Command::ReloadLocal => {
                        (PluginActivity::Background, "正在重载本地插件配置…")
                    }
                    plugins::Command::Remove(id) => {
                        (PluginActivity::Row(id.clone(), "卸载中…"), "正在卸载扩展…")
                    }
                    plugins::Command::Rollback(id) => (
                        PluginActivity::Row(id.clone(), "回退中…"),
                        "正在切换到备份版本…",
                    ),
                    plugins::Command::Download(_) => unreachable!(),
                };
                self.plugin_task(activity, status, move |m| m.execute(cmd));
            }
            Request::PluginSettings(id) => {
                self.open_plugin_settings(id);
            }
            Request::CheckPlugin(action) => {
                if let Some((id, values, field)) = window.plugin_values(action) {
                    let status = match action {
                        plugins::configuration::Action::Test => "正在测试连接…",
                        _ => "正在获取选项…",
                    };
                    self.plugin_task(
                        PluginActivity::Row(id.clone(), "检查中…"),
                        status,
                        move |m| m.check_settings(&id, action, values, field),
                    );
                }
            }
            Request::ExtractImage(id) => {
                if self.plugins.enabled(&id, &self.options.borrow()) {
                    match output::open_image(hwnd) {
                        Ok(Some(frame)) => self.extract_image(&id, Arc::new(frame)),
                        Ok(None) => {}
                        Err(e) => report_error(Some(hwnd), "打开图片失败", &e),
                    }
                }
            }
            Request::PluginImage(id) => {
                if !self.plugins.is(&id, plugins::Capability::Textpick)
                    && !self.plugins.outputs_image(&id)
                    && self.plugins.configurable(&id)
                    && !matches!(plugins::configuration::load(&id), Ok(Some(_)))
                {
                    self.open_plugin_settings(id);
                    return;
                }
                match output::open_image(hwnd) {
                    Ok(Some(frame)) => {
                        if let Err(e) = self.run_plugin(id, frame.into()) {
                            report_error(Some(hwnd), "无法运行插件", &e);
                        }
                    }
                    Err(e) => report_error(Some(hwnd), "打开图片失败", &e),
                    Ok(None) => {}
                }
            }
            Request::RestartAdmin | Request::RestartForUpdate => {
                self.restart_from_settings(change == Request::RestartForUpdate);
            }
            Request::ClearHistory => {
                self.delete_history(None);
            }
            change => self.save_setting(hwnd, change),
        }
    }

    fn save_setting(&mut self, hwnd: HWND, change: settings::Request) {
        use settings::Request;
        let reset = change == Request::Defaults;
        let input = matches!(
            change,
            Request::Directory(_) | Request::Limit(..) | Request::Hotkey(..) | Request::Toggle(4)
        );
        let result = match change {
            Request::AutoStart(enabled) => startup::set(enabled),
            change => {
                let mut updated = self.options.borrow().clone();
                if let Request::PluginToggle(id, _) = &change {
                    if self.plugins.is(id, plugins::Capability::Translate)
                        && updated.translator.is_none()
                    {
                        updated.translator = self.plugins.translator(&updated);
                    }
                    let enabled = self.plugins.enabled(id, &updated);
                    updated.plugins.entry(id.clone()).or_default().enabled = enabled;
                }
                change
                    .update(&mut updated)
                    .and_then(|()| self.apply_settings(updated))
            }
        };
        if input
            && let Err(err) = &result
            && let Some(window) = &self.settings_window
        {
            log_error("设置未保存", err);
            window.input_feedback(Some(user_message(err)));
            self.sync_settings();
            return;
        }
        if reset
            && !channel::DEV
            && result.is_ok()
            && let Err(err) = startup::set(false)
        {
            report_error(Some(hwnd), "其他设置已重置，未能关闭开机启动", &err);
        }
        self.sync_settings();
        if let Err(err) = result {
            report_error(Some(hwnd), "更改未保存，已恢复原设置", &err);
        }
    }

    fn apply_settings(&mut self, new: settings::Settings) -> Result<()> {
        self.plugins.bindings(&new, false)?;
        let globals = self.plugins.bindings(&new, true)?;
        let new_keys = active_keys(&new, &self.plugins)?;
        let old = self.options.borrow().clone();
        if old == new {
            return Ok(());
        }
        let old_keys = active_keys(&old, &self.plugins)?;
        let old_clipboard = old.clipboard_history;
        let rebind_clipboard = new.clipboard_history != old_clipboard;
        let limits_changed = old.history_days != new.history_days
            || old.history_limit != new.history_limit
            || old.history_max_mb != new.history_max_mb;
        let backup = old.restore_pins != new.restore_pins;
        let opened_history = if new.clipboard_history && self.clipboard_history.is_none() {
            Some(clipboard_history::History::open(&new)?)
        } else {
            None
        };
        if rebind_clipboard && old_clipboard {
            unsafe {
                let _ = UnregisterHotKey(Some(self.hwnd), HOTKEY_CLIPBOARD);
            }
        }
        let old_registered = self.hotkey_registered;
        let ids = GLOBAL_KEYS;
        let changed: [bool; settings::HOTKEY_COUNT] =
            std::array::from_fn(|i| new_keys[i] != old_keys[i]);
        for (i, id) in ids.into_iter().enumerate() {
            if changed[i] && old_registered[i] {
                unsafe {
                    let _ = UnregisterHotKey(Some(self.hwnd), id);
                }
            }
        }
        let mut registered = std::array::from_fn(|i| !changed[i] && old_registered[i]);
        let result = (|| {
            for (index, key) in new_keys.into_iter().enumerate() {
                if channel::hotkeys_enabled()
                    && changed[index]
                    && let Some(key) = key
                {
                    unsafe {
                        RegisterHotKey(Some(self.hwnd), ids[index], key.modifiers, key.key)?;
                    }
                    registered[index] = true;
                }
            }
            self.extension_keys.sync(self.hwnd, &globals, true)?;
            if rebind_clipboard && new.clipboard_history {
                unsafe { AddClipboardFormatListener(self.hwnd)? };
            }
            new.write()
        })();
        if let Err(error) = result {
            for (index, id) in ids.into_iter().enumerate() {
                if changed[index] && registered[index] {
                    unsafe {
                        let _ = UnregisterHotKey(Some(self.hwnd), id);
                    }
                }
            }
            if let Ok(previous) = self.plugins.bindings(&old, true) {
                let _ = self.extension_keys.sync(self.hwnd, &previous, false);
            }
            let restored = register_startup_hotkeys(
                self.hwnd,
                std::array::from_fn(|i| {
                    if changed[i] && old_registered[i] {
                        old_keys[i]
                    } else {
                        None
                    }
                }),
            );
            self.hotkey_registered = std::array::from_fn(|i| {
                if changed[i] {
                    restored[i]
                } else {
                    old_registered[i]
                }
            });
            if rebind_clipboard && new.clipboard_history {
                unsafe {
                    let _ = RemoveClipboardFormatListener(self.hwnd);
                }
            }
            if rebind_clipboard && old_clipboard {
                register_clipboard_hotkey(self.hwnd);
            }
            return Err(error);
        }
        self.hotkey_registered = registered;
        set_tray_tip(&mut self.tray, &new);
        if rebind_clipboard {
            if new.clipboard_history {
                register_clipboard_hotkey(self.hwnd);
                self.clipboard_history = opened_history;
            } else {
                unsafe {
                    let _ = RemoveClipboardFormatListener(self.hwnd);
                }
                self.clipboard_window = None;
                self.clipboard_write = None;
                self.clipboard_history = None;
            }
        }
        if let Some(overlay) = &self.overlay {
            overlay.set_appearance(new.appearance);
        }
        if old.extensions != new.extensions
            || old.bindings != new.bindings
            || old.translator != new.translator
            || old.plugins != new.plugins
            || old.toolbar_order != new.toolbar_order
        {
            if let Some(overlay) = &self.overlay {
                overlay.set_extensions(&new, self.plugins.shortcuts(&new));
            }
            if let Some(window) = &self.clipboard_window {
                window.set_ocr(new.extensions.ocr.enabled);
            }
        }
        if limits_changed && let Some(history) = &mut self.clipboard_history {
            if let Err(error) = history.prune(&new) {
                eprintln!("Clipboard history cleanup failed: {error}");
            }
            if let Some(window) = &mut self.clipboard_window {
                let _ = window.refresh(history);
            }
        }
        popup::set_appearance(new.appearance);
        let schedule = new.plugin_updates != old.plugin_updates;
        if (old.ocr_engine != new.ocr_engine || old.ocr_fallback != new.ocr_fallback)
            && let Some(overlay) = &self.overlay
        {
            overlay.clear_pick_cache();
        }
        self.plugins.invalidate_programs(&old, &new);
        if old.history_enabled && !new.history_enabled {
            self.images.disable_history();
        }
        self.options.replace(new);
        if schedule {
            self.schedule_plugin_updates();
        }
        if let Some(window) = &self.clipboard_window {
            window.sync_theme();
        }
        if backup {
            self.backup_pins();
        }
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &self.tray);
        }
        Ok(())
    }

    fn notify(&self, message: &str) {
        if let Ok(bubble) = popup::hint::Bubble::notice(message) {
            self.notice.replace(Some(bubble));
            return;
        }
        // Keep errors visible if the custom surface could not be allocated.
        let mut notice = NOTIFYICONDATAW {
            uFlags: NIF_INFO,
            ..self.tray
        };
        for (dst, unit) in notice
            .szInfoTitle
            .iter_mut()
            .zip(channel::PRODUCT.encode_utf16())
        {
            *dst = unit;
        }
        for (cell, unit) in notice
            .szInfo
            .iter_mut()
            .take(255)
            .zip(message.encode_utf16())
        {
            *cell = unit;
        }
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &notice);
        }
    }

    fn confirm_exit(&self) -> bool {
        if self.images.saving() {
            self.notify("图片正在保存，请稍后退出");
            return false;
        }
        let count = self.sessions.len();
        count == 0
            || popup::dialog::confirm(
                self.hwnd,
                "退出 ST？",
                &format!("退出将关闭全部 {count} 个采集或预览窗口，未保存的内容将丢失。"),
                "确认退出",
                true,
            )
    }

    fn tray_menu(&mut self) -> Result<usize> {
        let options = self.options.borrow().clone();
        let action = tray::show(self.hwnd, &options, self.sessions.tray_target())?;
        // A capture can stop while the menu is open.
        if let Some(control) = self.sessions.tray_target() {
            match action {
                MENU_STOP => control.stop(),
                MENU_CANCEL
                    if !control.stopped()
                        || popup::dialog::confirm(
                            self.hwnd,
                            "丢弃采集结果？",
                            "未保存的内容将丢失。",
                            "丢弃",
                            true,
                        ) =>
                {
                    control.cancel()
                }
                _ => {}
            }
        }
        match action {
            MENU_SNIP => self.start_capture(),
            MENU_FULLSCREEN => self.start_capture_with(CaptureMode::CurrentMonitor),
            MENU_DESKTOP => self.start_capture_with(CaptureMode::Desktop),
            MENU_PREVIOUS => self.start_capture_with(CaptureMode::Previous),
            MENU_HISTORY => self.open_history(),
            MENU_CLIPBOARD => self.show_clipboard(),
            MENU_DESKTOP_CANVAS => self.show_canvas(true, false),
            MENU_WHITEBOARD => self.show_canvas(false, false),
            MENU_IMAGE_CANVAS => self.show_canvas(false, true),
            MENU_PIN => self.pin_from_clipboard(),
            MENU_OPEN_IMAGE => match output::open_image(self.hwnd) {
                Ok(Some(frame)) => self.pin_image(frame),
                Ok(None) => {}
                Err(error) => report_error(Some(self.hwnd), "打开图片失败", &error),
            },
            MENU_OCR_IMAGE => match output::open_image(self.hwnd) {
                Ok(Some(frame)) => self.start_ocr(frame),
                Ok(None) => {}
                Err(error) => report_error(Some(self.hwnd), "打开图片失败", &error),
            },
            MENU_RESTORE_PINS => {
                if let Err(error) = pin::restore_interaction(self.hwnd) {
                    report_error(Some(self.hwnd), "恢复贴图交互失败", &error);
                }
            }
            MENU_SETTINGS => self.show_settings(settings::Page::General),
            MENU_EXTENSIONS => self.show_settings(settings::Page::Extensions),
            MENU_REVEAL_PINS => pin::reveal_all(self.hwnd),
            _ => {}
        }
        Ok(action)
    }
}

impl Drop for App {
    fn drop(&mut self) {
        self.selection_progress = None;
        if let Some(worker) = PluginJob::retire_pick(&mut self.pending_plugin, |_| false) {
            self.cancelled_picks.push(worker);
        }
        for worker in self.cancelled_picks.drain(..) {
            let _ = worker.join();
        }
        self.sessions.shutdown();
        self.finish_save();
        self.flush_history();
        if self.plugin_updates.installing
            && let Some(task) = self.pending_plugin.take()
        {
            let _ = task.task.worker.join();
        }
        if let Some(write) = self.pin_write.take() {
            let _ = write.finish();
        }
        if self.pin_backup_ready
            && self.options.borrow().restore_pins
            && let Err(err) = pin::snapshot(self.hwnd).and_then(pin::Snapshot::save)
        {
            log_error("退出时贴图备份失败", &err);
        }
        self.overlay = None;
        self.history_window = None;
        self.clipboard_window = None;
        self.settings_window = None;

        // Detach a stalled driver on shutdown. Pending only publishes to a live receiver.
        self.pending.take();
        capture::clear_devices();
        if let Some(pending) = self.pending_ocr.take() {
            let _ = pending.task.worker.join();
        }
        unsafe {
            let _ = RemoveClipboardFormatListener(self.hwnd);
            let _ = UnregisterHotKey(Some(self.hwnd), HOTKEY_CLIPBOARD);
            self.extension_keys.clear(self.hwnd);
            for (id, registered) in GLOBAL_KEYS.into_iter().zip(self.hotkey_registered) {
                if registered {
                    let _ = UnregisterHotKey(Some(self.hwnd), id);
                }
            }
            let _ = Shell_NotifyIconW(NIM_DELETE, &self.tray);
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

unsafe extern "system" fn host_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        if popup::menu::handle_message(message, wparam, lparam) {
            return LRESULT(1);
        }
        if message == WM_DESTROY {
            PostQuitMessage(0);
            return LRESULT(0);
        }
        if message == pin::WM_PINS_CHANGED {
            SetTimer(Some(hwnd), PIN_BACKUP_TIMER, 250, None);
            return LRESULT(0);
        }
        let message = if message == WM_TIMER
            && matches!(
                wparam.0 as u32,
                WM_CAPTURE_READY
                    | WM_CAPTURE_TIMEOUT
                    | WM_OCR_READY
                    | WM_PLUGIN_READY
                    | WM_HISTORY_READY
            ) {
            let _ = KillTimer(Some(hwnd), wparam.0);
            wparam.0 as u32
        } else {
            message
        };
        let event = match message {
            WM_TIMER if wparam.0 == overlay::FACTORY_TIMER => {
                let _ = KillTimer(Some(hwnd), overlay::FACTORY_TIMER);
                overlay::clear_factory();
                return LRESULT(0);
            }
            WM_TIMER if wparam.0 == plugin_updates::TIMER => {
                let _ = KillTimer(Some(hwnd), plugin_updates::TIMER);
                HostEvent::CheckPluginUpdates
            }
            WM_TIMER if wparam.0 == PIN_BACKUP_TIMER => {
                let _ = KillTimer(Some(hwnd), PIN_BACKUP_TIMER);
                HostEvent::BackupPins
            }
            pin::WM_PIN_OCR => HostEvent::PinOcr(lparam.0),
            WM_HISTORY_READY => HostEvent::HistoryReady,
            WM_OCR_READY => HostEvent::OcrReady,
            WM_PLUGIN_READY => HostEvent::PluginReady,
            WM_CLIPBOARDUPDATE => HostEvent::ClipboardChanged,
            clipboard_history::WM_HISTORY_COMMAND => HostEvent::ClipboardCommand {
                action: wparam.0,
                window: lparam.0,
            },
            WM_HOTKEY if wparam.0 == HOTKEY_SNIP as usize => {
                if MENU_CAPTURE.with_borrow(|state| matches!(state, MenuCapture::Armed))
                    && in_native_menu()
                {
                    let task = spawn_capture(hwnd, None, false, None);
                    let failed = task.is_err();
                    MENU_CAPTURE.replace(MenuCapture::Started(task));
                    if failed {
                        let _ = EndMenu();
                    }
                    return LRESULT(0);
                }
                if MenuCapture::started() {
                    return LRESULT(0);
                }
                HostEvent::StartCapture
            }
            WM_HOTKEY if (0x3000..0xb000).contains(&wparam.0) => {
                HostEvent::ExtensionHotkey(wparam.0 as i32)
            }
            WM_HOTKEY if wparam.0 == HOTKEY_PIN as usize => HostEvent::PinHotkey,
            WM_HOTKEY if wparam.0 == HOTKEY_HISTORY as usize => HostEvent::ShowHistory,
            WM_HOTKEY if wparam.0 == HOTKEY_SELECTION as usize => HostEvent::TranslateSelection,
            WM_HOTKEY if wparam.0 == HOTKEY_CLIPBOARD as usize => HostEvent::ShowClipboard,
            WM_SHOW_SETTINGS => HostEvent::ShowSettings,
            settings::WM_SETTINGS_REQUEST => HostEvent::SettingsRequest(lparam.0),
            WM_START_MODE => match wparam.0 {
                1 => HostEvent::StartCapture,
                2 => HostEvent::CaptureMode(CaptureMode::CurrentMonitor),
                3 => HostEvent::CaptureMode(CaptureMode::Desktop),
                4 => HostEvent::PastePin,
                5 => HostEvent::ShowExtensions,
                6 => HostEvent::ShowSettings,
                _ => return LRESULT(0),
            },
            WM_TRAY if lparam.0 as u32 == WM_LBUTTONUP => HostEvent::StartCapture,
            WM_TRAY if lparam.0 as u32 == WM_RBUTTONUP => HostEvent::TrayMenu,
            WM_CAPTURE_TIMEOUT => {
                let id = if wparam.0 == WM_CAPTURE_TIMEOUT as usize {
                    0
                } else {
                    wparam.0
                };
                if MENU_CAPTURE
                    .with_borrow(|m| matches!(m,MenuCapture::Started(Ok(job)) if job.expired()))
                {
                    let _ = EndMenu();
                }
                HostEvent::CaptureTimeout(id)
            }
            WM_CAPTURE_READY => {
                // Keep the popup on screen through both pixel and window capture.
                if MENU_CAPTURE.with_borrow(|m|matches!(m,MenuCapture::Started(Ok(job)) if lparam.0==0 || job.id()==lparam.0 as usize)) {
                    let _ = EndMenu();
                }
                HostEvent::CaptureReady
            }
            WM_SNIP_DONE => HostEvent::SnipDone {
                action: wparam.0,
                window: lparam.0,
            },
            WM_CLOSE if wparam.0 == SETUP_CLOSE => HostEvent::ExitForSetup,
            WM_CLOSE => HostEvent::Quit,
            WM_DISPLAYCHANGE | WM_POWERBROADCAST => {
                let _ = KillTimer(Some(hwnd), overlay::FACTORY_TIMER);
                overlay::clear_factory();
                capture::clear_devices();
                return DefWindowProcW(hwnd, message, wparam, lparam);
            }
            WM_SETTINGCHANGE | WM_THEMECHANGED => HostEvent::RefreshTray { restore: false },
            _ if message >= 0xc000 && message == RegisterWindowMessageW(w!("TaskbarCreated")) => {
                HostEvent::RefreshTray { restore: true }
            }
            _ => return DefWindowProcW(hwnd, message, wparam, lparam),
        };
        // Deferring work also keeps events that arrive inside modal message loops.
        HOST_EVENTS.with(|events| events.borrow_mut().push_back(event));
        let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
        LRESULT(0)
    }
}

// Log only slow operations. Never include pixels, paths or clipboard contents.
fn slow_stage(stage: &'static str, start: std::time::Instant) {
    let ms = start.elapsed().as_millis();
    if ms >= 250 && !cfg!(test) {
        let _ = spawn_task(
            "st-timing",
            Box::new(move || {
                diagnostic(&format!("{stage} {ms} ms"));
            }),
        );
    }
}

fn log_error(title: &str, error: &Error) {
    eprintln!("{title}: {error}");
    diagnostic(&format!("{title} {}", error.code()));
}

fn diagnostic(message: &str) {
    // Keep diagnostic codes out of dialogs, and sensitive content out of the log.
    let Ok(dir) = data::local() else {
        return;
    };
    let path = dir.join("errors.log");
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    let reset = path.metadata().is_ok_and(|m| m.len() > 256 * 1024);
    if let Ok(mut log) = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .append(!reset)
        .truncate(reset)
        .open(path)
    {
        use std::io::Write;
        let _ = writeln!(log, "{:?} {message}", std::time::SystemTime::now());
    }
}

fn user_message(error: &Error) -> String {
    let message = error.message();
    // Some upstream errors have already been formatted before being wrapped.
    let mut message = message.trim();
    while let Some((text, code)) = message.rsplit_once(" (0x") {
        if code.len() != 9
            || !code.ends_with(')')
            || !code.as_bytes()[..8].iter().all(u8::is_ascii_hexdigit)
        {
            break;
        }
        message = text.trim_end();
    }
    if message.is_empty() {
        return "操作未完成，请重试。".into();
    }
    message.to_owned()
}

fn report_error(owner: Option<HWND>, title: &str, error: &Error) {
    log_error(title, error);
    popup::dialog::error(owner, title, &user_message(error));
}

fn active_keys(
    options: &settings::Settings,
    plugins: &plugins::Manager,
) -> Result<[Option<settings::Hotkey>; settings::HOTKEY_COUNT]> {
    let mut keys = options.hotkeys()?;
    if !plugins.can_translate(options) {
        keys[SELECTION_INDEX] = None;
    }
    Ok(keys)
}

fn register_startup_hotkeys(
    hwnd: HWND,
    keys: [Option<settings::Hotkey>; settings::HOTKEY_COUNT],
) -> [bool; settings::HOTKEY_COUNT] {
    if !channel::hotkeys_enabled() {
        return [false; settings::HOTKEY_COUNT];
    }
    let ids = GLOBAL_KEYS;
    let names = settings::HOTKEY_NAMES;
    std::array::from_fn(|index| {
        let Some(key) = keys[index] else {
            return false;
        };
        match unsafe { RegisterHotKey(Some(hwnd), ids[index], key.modifiers, key.key) } {
            Ok(()) => true,
            Err(error) => {
                report_error(
                    Some(hwnd),
                    &format!("{}快捷键无法注册，请在设置中更换", names[index]),
                    &error,
                );
                false
            }
        }
    })
}

fn register_clipboard_hotkey(hwnd: HWND) {
    if !channel::hotkeys_enabled() {
        return;
    }
    unsafe {
        let _ = RegisterHotKey(
            Some(hwnd),
            HOTKEY_CLIPBOARD,
            channel::extension_modifiers(),
            u32::from(b'V'),
        );
    }
}

fn set_tray_tip(tray: &mut NOTIFYICONDATAW, options: &settings::Settings) {
    let mut tip = channel::ID.tooltip.to_owned();
    if !channel::hotkeys_enabled() {
        tip.push_str(" · 全局快捷键已关闭");
    } else if !options.capture_hotkey.is_empty() {
        tip.push_str(&format!(" · {} 截图", options.capture_hotkey));
    }
    if channel::hotkeys_enabled() && !options.pin_hotkey.is_empty() {
        tip.push_str(&format!(" · {} 贴图", options.pin_hotkey));
    }
    if channel::hotkeys_enabled() && !options.history_hotkey.is_empty() {
        tip.push_str(&format!(" · {} 截图历史", options.history_hotkey));
    }
    tray.szTip.fill(0);
    for (dst, unit) in tray.szTip.iter_mut().take(127).zip(tip.encode_utf16()) {
        *dst = unit;
    }
}

#[cfg(test)]
mod tray_tests {
    use super::*;

    #[test]
    fn cancelling_only_releases_the_closed_pick_and_discards_its_late_reply() -> Result<()> {
        let make = |pick, reply: &'static str| -> Result<PluginJob> {
            Ok(PluginJob {
                pick,
                task: Pending::start(
                    "pick",
                    None,
                    Box::new(move || Ok(plugins::Outcome::Text("test".into(), reply.into()))),
                )?,
                activity: PluginActivity::Background,
                editor_owner: None,
                comparison: None,
            })
        };
        let signal = Arc::new(AtomicBool::new(false));
        let mut slot = Some(make(Some((7, signal.clone())), "late")?);
        assert!(PluginJob::retire_pick(&mut slot, |id| id == 7).is_none());
        assert!(!signal.load(Ordering::Acquire));
        let old = PluginJob::retire_pick(&mut slot, |_| false).unwrap();
        assert!(slot.is_none() && signal.load(Ordering::Acquire));
        slot = Some(make(None, "current")?);
        assert!(PluginJob::retire_pick(&mut slot, |_| false).is_none());
        old.join().unwrap();
        assert!(
            matches!(slot.unwrap().task.finish()?,plugins::Outcome::Text(_,text) if text=="current")
        );
        Ok(())
    }

    #[test]
    fn background_results_are_independent_and_taken_once() -> Result<()> {
        let barrier = Arc::new(std::sync::Barrier::new(2));
        let gate = barrier.clone();
        let slow = Pending::start(
            "slow",
            None,
            Box::new(move || {
                gate.wait();
                Ok(7)
            }),
        )?;
        let fast = Pending::start("fast", None, Box::new(|| Ok(3)))?;
        assert_eq!(fast.finish()?, 3);
        assert!(slow.take_result().is_none());
        barrier.wait();
        while !slow.worker.is_finished() {
            std::thread::yield_now();
        }
        assert_eq!(slow.take_result().unwrap()?, 7);
        assert!(slow.take_result().is_none());
        Ok(())
    }

    #[test]
    fn history_hotkey_dispatches_to_the_history_panel() -> Result<()> {
        let hwnd = menu_host()?;
        unsafe {
            SendMessageW(
                hwnd,
                WM_HOTKEY,
                Some(WPARAM(GLOBAL_KEYS[HISTORY_INDEX] as usize)),
                None,
            );
            DestroyWindow(hwnd)?;
        }
        assert!(matches!(
            HOST_EVENTS.with_borrow_mut(VecDeque::pop_front),
            Some(HostEvent::ShowHistory)
        ));
        Ok(())
    }

    #[test]
    fn user_errors_hide_technical_codes() {
        let err = Error::new(E_FAIL, "请以普通权限启动 ST");
        assert_eq!(user_message(&err), "请以普通权限启动 ST");
        assert_eq!(
            user_message(&Error::new(E_FAIL, err.to_string())),
            "请以普通权限启动 ST"
        );
    }

    pub(crate) unsafe extern "system" fn on_timer(hwnd: HWND, _: u32, id: usize, _: u32) {
        unsafe {
            let _ = KillTimer(Some(hwnd), id);
            if id == 2 {
                for _ in 0..2 {
                    let _ = PostMessageW(
                        Some(hwnd),
                        WM_HOTKEY,
                        WPARAM(HOTKEY_SNIP as usize),
                        LPARAM((VK_F1.0 as isize) << 16),
                    );
                }
            } else {
                let _ = EndMenu();
            }
        }
    }

    pub(crate) fn capture_menu(hwnd: HWND, open: impl FnOnce()) -> Result<CaptureScene> {
        unsafe {
            HOST_EVENTS.with_borrow_mut(|events| events.clear());
            assert_ne!(SetTimer(Some(hwnd), 2, 350, Some(on_timer)), 0);
            assert_ne!(SetTimer(Some(hwnd), 3, 5000, Some(on_timer)), 0);
            MENU_CAPTURE.replace(MenuCapture::Armed);
            open();
            let _ = KillTimer(Some(hwnd), 2);
            let _ = KillTimer(Some(hwnd), 3);
            let Some(Ok(task)) = MenuCapture::take_task() else {
                panic!("menu did not hand off the capture");
            };
            let scene = task.task.finish()?;
            // A focus change can dismiss the popup during capture. Mirror
            // App::run by dispatching any completion still in the host queue.
            let mut msg = MSG::default();
            if PeekMessageW(
                &mut msg,
                Some(hwnd),
                WM_CAPTURE_READY,
                WM_CAPTURE_READY,
                PM_REMOVE,
            )
            .as_bool()
            {
                DispatchMessageW(&msg);
            }
            HOST_EVENTS.with_borrow(|events| {
                assert_eq!(
                    events
                        .iter()
                        .filter(|event| matches!(event, HostEvent::CaptureReady))
                        .count(),
                    1
                );
                assert!(
                    !events
                        .iter()
                        .any(|event| matches!(event, HostEvent::StartCapture))
                );
            });
            Ok(scene)
        }
    }

    pub(crate) fn menu_host() -> Result<HWND> {
        unsafe {
            let _ = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let instance = HINSTANCE(GetModuleHandleW(None)?.0);
            let class = WNDCLASSW {
                lpfnWndProc: Some(host_proc),
                hInstance: instance,
                lpszClassName: w!("StTestMenuHost"),
                ..Default::default()
            };
            static REGISTER: std::sync::OnceLock<u16> = std::sync::OnceLock::new();
            assert_ne!(*REGISTER.get_or_init(|| RegisterClassW(&class)), 0);
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                class.lpszClassName,
                w!("ST menu test"),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(instance),
                None,
            )
        }
    }

    #[test]
    #[ignore = "opens a native popup and captures the Windows desktop"]
    fn capture_hotkey_freezes_visible_tray_menu() -> Result<()> {
        unsafe {
            let hwnd = menu_host()?;
            let mut work = RECT::default();
            SystemParametersInfoW(
                SPI_GETWORKAREA,
                0,
                Some((&raw mut work).cast()),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            )?;
            for (case, expand, light, left) in [
                ("tray", false, true, false),
                ("more", true, true, false),
                ("dark", true, false, false),
                ("dark-left", true, false, true),
            ] {
                let origin = POINT {
                    x: if left {
                        work.right - 258
                    } else {
                        work.left + 100
                    },
                    y: work.top + 100,
                };
                let mut options = settings::Settings::default();
                options.extensions.ocr.enabled = false;
                let menu = popup::menu::Menu::new(tray::items(&options), 1., light)?;
                if expand {
                    // Only post to the test owner. The real popup loop navigates the submenu.
                    for key in [VK_DOWN, VK_DOWN, VK_DOWN, VK_DOWN, VK_RIGHT] {
                        PostMessageW(Some(hwnd), WM_KEYDOWN, WPARAM(key.0 as usize), LPARAM(1))?;
                    }
                }
                let scene = capture_menu(hwnd, || assert_eq!(menu.track(hwnd, origin), 0))?;
                let p = POINT {
                    x: origin.x + 15 - scene.frame.bounds.left,
                    y: origin.y + 15 - scene.frame.bounds.top,
                };
                let layers = scene.regions.layers_at(p);
                let root = layers
                    .iter()
                    .find(|r| {
                        r.kind == regions::RegionKind::Window
                            && (p.x - r.bounds.left - 15).abs() < 10
                            && (p.y - r.bounds.top - 15).abs() < 10
                    })
                    .unwrap_or_else(|| panic!("{layers:?}"));
                let preview = |rect: RECT, suffix: &str| {
                    if let Some(dir) = std::env::var_os("ST_TRAY_PREVIEW") {
                        let img = image::RgbImage::from_fn(
                            (rect.right - rect.left) as u32,
                            (rect.bottom - rect.top) as u32,
                            |x, y| {
                                let i = (((y + rect.top as u32) * scene.frame.width
                                    + x
                                    + rect.left as u32)
                                    * 4) as usize;
                                let pixel = &scene.frame.pixels[i..];
                                image::Rgb([pixel[2], pixel[1], pixel[0]])
                            },
                        );
                        img.save(std::path::PathBuf::from(dir).join(format!("{case}{suffix}.png")))
                            .unwrap();
                    }
                };
                preview(root.bounds, "");
                if expand {
                    let submenu = scene.regions.layers_at(POINT {
                        x: if left {
                            root.bounds.left - 15
                        } else {
                            root.bounds.right + 15
                        },
                        y: p.y + 110,
                    });
                    let child = submenu
                        .iter()
                        .find(|r| {
                            let gap = if left {
                                root.bounds.left - r.bounds.right
                            } else {
                                r.bounds.left - root.bounds.right
                            };
                            r.kind == regions::RegionKind::Window
                                && gap.abs() < 12
                                && (r.bounds.top - root.bounds.top - 106).abs() < 16
                        })
                        .unwrap_or_else(|| panic!("{root:?} {submenu:?}"));
                    preview(child.bounds, "-sub");
                }
            }
            // Exercise dismissal in the same native loop, without executing
            // any returned command or moving the user's pointer.
            let origin = POINT {
                x: work.left + 100,
                y: work.top + 100,
            };
            for expected in [MENU_SNIP, MENU_FULLSCREEN, 0] {
                let menu =
                    popup::menu::Menu::new(tray::items(&settings::Settings::default()), 1., false)?;
                if expected == MENU_SNIP {
                    // The menu loop reads mouse coordinates in screen pixels.
                    let point =
                        LPARAM((((origin.y + 18) << 16) | ((origin.x + 70) & 0xffff)) as isize);
                    PostMessageW(Some(hwnd), WM_LBUTTONDOWN, WPARAM(1), point)?;
                    PostMessageW(Some(hwnd), WM_LBUTTONUP, WPARAM(0), point)?;
                } else {
                    let keys: &[_] = if expected == MENU_FULLSCREEN {
                        &[VK_DOWN, VK_DOWN, VK_DOWN, VK_DOWN, VK_RIGHT, VK_RETURN]
                    } else {
                        &[VK_DOWN, VK_ESCAPE]
                    };
                    for key in keys {
                        PostMessageW(Some(hwnd), WM_KEYDOWN, WPARAM(key.0 as usize), LPARAM(1))?;
                    }
                }
                assert_ne!(SetTimer(Some(hwnd), 3, 5000, Some(on_timer)), 0);
                MENU_CAPTURE.replace(MenuCapture::Armed);
                let action = menu.track(hwnd, origin);
                let _ = KillTimer(Some(hwnd), 3);
                assert_eq!(action, expected);
            }
            DestroyWindow(hwnd)?;
            Ok(())
        }
    }
}
