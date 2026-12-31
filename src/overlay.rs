use crate::{
    annotation::{Mark, MarkResources, Style, Tool, draw_marks},
    capture::Frame,
    clipboard,
    magnifier::{self, ColorFormat, Mode},
    output,
    regions::{ControlScan, Region, RegionKind, RegionSnapshot},
    settings::Appearance,
    toolbar::{self, Action, Actions, Buttons, Choice, Layout, MorePanel, contains},
};
use std::{cell::RefCell, ptr::NonNull};
use windows::{
    Win32::{
        Foundation::{
            E_FAIL, GetLastError, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE,
            SetLastError, WIN32_ERROR, WPARAM,
        },
        Graphics::{
            Direct2D::{Common::*, *},
            DirectWrite::*,
            Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
            Gdi::{
                BeginPaint, EndPaint, GetMonitorInfoW, InvalidateRect, MONITOR_DEFAULTTONEAREST,
                MONITORINFO, MonitorFromPoint, PAINTSTRUCT,
            },
        },
        UI::{
            Input::{
                Ime::{
                    HIMC, IACE_DEFAULT, IMN_OPENCANDIDATE, ImmAssociateContextEx, ImmGetVirtualKey,
                },
                KeyboardAndMouse::*,
            },
            WindowsAndMessaging::*,
        },
    },
    core::{Error, Result, w},
};

mod hints;
mod ime;
mod textpick;

pub const WM_SNIP_DONE: u32 = WM_APP + 3;
pub const COPY_SELECTION: usize = 1;
pub const SAVE_SELECTION: usize = 2;
pub const PIN_SELECTION: usize = 3;
pub const OCR_SELECTION: usize = 4;
pub const THROUGH_CANVAS: usize = 7;
pub const PLUGIN_SELECTION: usize = 9;
pub const TEXT_PICK: usize = 10;
pub const TRANSLATE_PICKED: usize = 11;
const OVERLAY_CLASS: windows::core::PCWSTR = w!("StSnipOverlay");
const CARET_TIMER: usize = 1;
pub const FACTORY_TIMER: usize = 3;
const FACTORY_IDLE_MS: u32 = 3000;

// Only the UI thread may reuse this single-threaded factory. The target and
// desktop bitmap are always destroyed with the window, even in a burst.
thread_local! {
    static CAPTURE_FACTORY: RefCell<Option<ID2D1Factory>> = const { RefCell::new(None) };
}

pub fn clear_factory() {
    drop(CAPTURE_FACTORY.take());
}

fn enough_memory(available: u64, frame_bytes: u64) -> bool {
    // Reserve headroom for transient D2D surfaces and a second capture.
    available >= (512 * 1024 * 1024).max(frame_bytes.saturating_mul(8))
}

fn cache_allowed(frame: &Frame) -> bool {
    use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut status = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    unsafe { GlobalMemoryStatusEx(&mut status) }.is_ok()
        && enough_memory(
            status.ullAvailPhys.min(status.ullAvailPageFile),
            frame.pixels.len() as u64,
        )
}

fn capture_target(host: HWND, hwnd: HWND, frame: &Frame) -> Result<ID2D1RenderTarget> {
    let create =
        |factory: &ID2D1Factory| output::window_target(factory, hwnd, frame.width, frame.height);
    if host.is_invalid() || !cache_allowed(frame) {
        clear_factory();
        return create(&output::drawing_factory()?).map(Into::into);
    }
    if let Some(factory) = CAPTURE_FACTORY.take() {
        unsafe {
            let _ = KillTimer(Some(host), FACTORY_TIMER);
        }
        if let Ok(target) = create(&factory) {
            CAPTURE_FACTORY.set(Some(factory));
            return Ok(target.into());
        }
    }
    let factory = output::drawing_factory()?;
    let target = create(&factory)?;
    CAPTURE_FACTORY.set(Some(factory));
    Ok(target.into())
}
const WM_CONTROLS_READY: u32 = WM_APP + 22;

enum ScanState {
    Waiting,
    Active(ControlScan),
    Finished,
}

pub struct Overlay {
    hwnd: HWND,
    state: NonNull<OverlayState>,
}

struct OverlayState {
    hwnd: HWND,
    host: HWND,
    eyedropper: Option<HCURSOR>,
    mosaic_cursors: crate::icon::MosaicCursors,
    frame: std::sync::Arc<Frame>,
    regions: RegionSnapshot,
    scan: RefCell<ScanState>,
    first_paint: std::cell::Cell<Option<crate::capture::watch::Watch>>,
    selection: RefCell<Selection>,
    editor: RefCell<Editor>,
    ime: ime::Anchor,
    renderer: Renderer,
    appearance: std::cell::Cell<Appearance>,
    actions: RefCell<std::rc::Rc<Actions>>,
    plugin: RefCell<Option<String>>,
    armed: RefCell<Option<String>>,
    text_pick: RefCell<Option<textpick::Pick>>,
    last_pick: RefCell<Option<textpick::Saved>>,
    presentation: Option<bool>,
    layer: Option<crate::pin::Surface>,
}

impl Overlay {
    pub fn register(instance: HINSTANCE) -> Result<()> {
        unsafe {
            let class = WNDCLASSW {
                style: CS_DBLCLKS,
                lpfnWndProc: Some(window_proc),
                hInstance: instance,
                hIcon: crate::icon::application(instance)?,
                hCursor: LoadCursorW(None, IDC_CROSS)?,
                lpszClassName: OVERLAY_CLASS,
                ..Default::default()
            };
            if RegisterClassW(&class) == 0 {
                return Err(Error::from_thread());
            }
            Ok(())
        }
    }

    pub fn show(
        instance: HINSTANCE,
        host: HWND,
        frame: Frame,
        regions: RegionSnapshot,
        fullscreen: bool,
        previous: Option<RECT>,
        watch: crate::capture::watch::Watch,
    ) -> Result<Self> {
        let overlay = Self::create(instance, host, frame, regions, None)?;
        unsafe {
            if fullscreen || previous.is_some() {
                let state = overlay.state.as_ref();
                let region = if let Some(previous) = previous {
                    let origin = state.frame.bounds;
                    let bounds = RECT {
                        left: (previous.left - origin.left).clamp(0, state.frame.width as i32),
                        top: (previous.top - origin.top).clamp(0, state.frame.height as i32),
                        right: (previous.right - origin.left).clamp(0, state.frame.width as i32),
                        bottom: (previous.bottom - origin.top).clamp(0, state.frame.height as i32),
                    };
                    if bounds.left >= bounds.right || bounds.top >= bounds.bottom {
                        return Err(Error::new(
                            windows::Win32::Foundation::E_FAIL,
                            "上次选区已不在当前显示器范围内",
                        ));
                    }
                    Region {
                        bounds,
                        kind: RegionKind::Manual,
                    }
                } else {
                    state.regions.fullscreen()
                };
                let mut selection = state.selection.borrow_mut();
                selection.layers = vec![region];
                selection.active = 0;
                selection.mode = SelectionMode::Locked(region);
            }
            watch.painting();
            overlay.state.as_ref().first_paint.set(Some(watch));
            let _ = ShowWindow(overlay.hwnd, SW_SHOW);
            let _ = SetForegroundWindow(overlay.hwnd);
            let _ = SetFocus(Some(overlay.hwnd));
        }
        Ok(overlay)
    }

    pub fn show_canvas(
        instance: HINSTANCE,
        host: HWND,
        transparent: bool,
        image: Option<Frame>,
    ) -> Result<Self> {
        let (frame, regions) = canvas_frame(transparent, image)?;
        let window = Self::create(instance, host, frame, regions, Some(transparent))?;
        let state = unsafe { window.state.as_ref() };
        let region = state.regions.fullscreen();
        *state.selection.borrow_mut() = Selection {
            mode: SelectionMode::Locked(region),
            layers: vec![region],
            active: 0,
        };
        state.editor.borrow_mut().tool = Some(Tool::Pen);
        state.render()?;
        unsafe {
            let _ = ShowWindow(window.hwnd, SW_SHOW);
        }
        window.focus()?;
        Ok(window)
    }

    pub fn is_canvas(&self) -> bool {
        unsafe { self.state.as_ref().presentation.is_some() }
    }

    pub fn pin_selection(&self) {
        let state = unsafe { self.state.as_ref() };
        if !state.picking() && state.text_pick.borrow().is_none() {
            state.activate(Action::Pin);
        }
    }

    // RegisterHotKey consumes the ordinary keydown. Give an explicit
    // capture binding priority while the screenshot surface has focus.
    pub fn capture_hotkey(&self, message: &MSG) -> bool {
        if message.message != WM_HOTKEY || unsafe { GetForegroundWindow() } != self.hwnd {
            return false;
        }
        let state = unsafe { self.state.as_ref() };
        let key = crate::settings::Hotkey {
            key: (message.lParam.0 as u32) >> 16,
            modifiers: HOT_KEY_MODIFIERS(message.lParam.0 as u32 & 0xffff) | MOD_NOREPEAT,
        };
        state.bound_shortcut(key, false)
    }

    pub fn activate_extension(&self, id: &str) {
        let state = unsafe { self.state.as_ref() };
        if state.picking()
            || state.text_pick.borrow().is_some()
            || state.presentation.is_some()
            || state.editor.borrow().text_draft().is_some()
        {
            return;
        }
        let action = state.actions.borrow().plugin_action(id);
        if let Some(action) = action {
            state.activate(action);
            state.repaint();
        }
    }
    pub fn arm(&self, id: String) {
        let state = unsafe { self.state.as_ref() };
        state.armed.replace(Some(id));
    }
    pub fn take_plugin(&self) -> Option<String> {
        unsafe { self.state.as_ref() }.plugin.take()
    }

    pub fn set_appearance(&self, appearance: Appearance) {
        unsafe { self.state.as_ref() }.appearance.set(appearance);
    }

    pub fn set_extensions(
        &self,
        settings: &crate::settings::Settings,
        plugins: Vec<crate::plugins::Shortcut>,
    ) {
        let state = unsafe { self.state.as_ref() };
        self.clear_pick_cache();
        // A refresh may reorder plugin indices while a row is pressed.
        {
            let mut editor = state.editor.borrow_mut();
            editor.more = None;
            editor.pressed = None;
        }
        state.actions.replace(
            Actions::with_plugins(
                settings.extensions,
                state.presentation,
                plugins,
                &settings.toolbar_order,
            )
            .into(),
        );
        state.repaint();
    }

    pub fn focus(&self) -> Result<()> {
        unsafe {
            if self.is_canvas() {
                self.click_through(false)?;
            }
            let _ = SetForegroundWindow(self.hwnd);
            let _ = SetFocus(Some(self.hwnd));
        }
        Ok(())
    }

    pub fn click_through(&self, enabled: bool) -> Result<()> {
        unsafe {
            let old = GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE);
            let mask = WS_EX_TRANSPARENT.0 as isize;
            let style = if enabled { old | mask } else { old & !mask };
            if old != style {
                SetLastError(WIN32_ERROR(0));
                SetWindowLongPtrW(self.hwnd, GWL_EXSTYLE, style);
                if GetLastError() != WIN32_ERROR(0) {
                    return Err(Error::from_thread());
                }
            }
            Ok(())
        }
    }

    fn create(
        instance: HINSTANCE,
        host: HWND,
        frame: Frame,
        regions: RegionSnapshot,
        presentation: Option<bool>,
    ) -> Result<Self> {
        unsafe {
            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST
                    | WS_EX_TOOLWINDOW
                    | if presentation.is_some() {
                        WS_EX_LAYERED
                    } else {
                        WINDOW_EX_STYLE::default()
                    },
                OVERLAY_CLASS,
                w!("ST capture"),
                WS_POPUP,
                frame.bounds.left,
                frame.bounds.top,
                frame.width as i32,
                frame.height as i32,
                None,
                None,
                Some(instance),
                None,
            )?;
            // Detach before the first focus event, while the overlay is still hidden.
            set_ime(hwnd, false);
            let (renderer, layer) = match Renderer::new(host, hwnd, &frame, presentation.is_some())
            {
                Ok(renderer) => renderer,
                Err(error) => {
                    let _ = DestroyWindow(hwnd);
                    return Err(error);
                }
            };
            let mut selection = Selection::default();
            let mut cursor = POINT::default();
            let mut editor = Editor::default();
            if GetCursorPos(&mut cursor).is_ok() {
                cursor.x -= frame.bounds.left;
                cursor.y -= frame.bounds.top;
                selection.update_hover(&regions, cursor);
                editor.pointer = Some(cursor);
            }
            let state = Box::new(OverlayState {
                hwnd,
                host,
                eyedropper: crate::icon::eyedropper(instance).ok(),
                mosaic_cursors: Default::default(),
                frame: frame.into(),
                regions,
                scan: RefCell::new(ScanState::Waiting),
                first_paint: Default::default(),
                selection: RefCell::new(selection),
                editor: RefCell::new(editor),
                ime: ime::Anchor::default(),
                renderer,
                appearance: Default::default(),
                actions: RefCell::new(Actions::new(Default::default(), presentation).into()),
                plugin: RefCell::default(),
                armed: RefCell::default(),
                text_pick: RefCell::default(),
                last_pick: RefCell::default(),
                presentation,
                layer,
            });
            let state = NonNull::from(Box::leak(state));
            SetLastError(WIN32_ERROR(0));
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, state.as_ptr() as isize);
            let window = Self { hwnd, state };
            if GetLastError() != WIN32_ERROR(0) {
                return Err(Error::from_thread());
            }
            Ok(window)
        }
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    /// Outside text editing, deliver key events directly without generating
    /// characters or starting IME composition through TranslateMessage.
    pub fn prepare_shortcut(&self, message: &mut MSG) -> bool {
        if message.hwnd != self.hwnd
            || !matches!(message.message, WM_KEYDOWN | WM_KEYUP)
            || unsafe { self.state.as_ref() }
                .editor
                .borrow()
                .text_draft()
                .is_some()
        {
            return false;
        }
        // A key already queued during an input language change may still be
        // tagged VK_PROCESSKEY. IMM exposes the original key only before translation.
        if message.wParam.0 == VK_PROCESSKEY.0 as usize {
            let key = unsafe { ImmGetVirtualKey(self.hwnd) };
            if key != 0 {
                message.wParam = WPARAM(key as usize);
            }
        }
        true
    }

    pub fn desktop_selection(&self) -> Option<RECT> {
        let state = unsafe { self.state.as_ref() };
        if state.presentation.is_some() {
            return None;
        }
        let region = state.selection.borrow().selected()?.bounds;
        let origin = state.frame.bounds;
        Some(RECT {
            left: origin.left.checked_add(region.left)?,
            top: origin.top.checked_add(region.top)?,
            right: origin.left.checked_add(region.right)?,
            bottom: origin.top.checked_add(region.bottom)?,
        })
    }

    pub fn image(&self) -> Result<Option<std::sync::Arc<Frame>>> {
        // The state remains allocated until this Overlay is dropped on the UI thread.
        let state = unsafe { self.state.as_ref() };
        let selected = state.selection.borrow().selected();
        let editor = state.editor.borrow();
        selected
            .map(|region| {
                if editor.marks.is_empty() && region.bounds == state.regions.fullscreen().bounds {
                    return Ok(state.frame.clone());
                }
                output::compose_on(
                    &state.frame,
                    region.bounds,
                    &editor.marks,
                    state.presentation == Some(true),
                )
                .map(Into::into)
            })
            .transpose()
    }

    #[cfg(debug_assertions)]
    pub fn check_render(instance: HINSTANCE, frame: Frame, regions: RegionSnapshot) -> Result<()> {
        Self::register(instance)?;
        let overlay = Self::create(instance, HWND::default(), frame, regions, None)?;
        let state = unsafe { overlay.state.as_ref() };
        let cursor = POINT {
            x: (state.frame.width / 2) as i32,
            y: (state.frame.height / 2) as i32,
        };
        let mut selection = state.selection.borrow_mut();
        selection.update_hover(&state.regions, cursor);
        selection.lock();
        state.renderer.draw(
            &state.frame,
            &selection,
            &state.editor.borrow(),
            &state.regions,
            None,
            state.actions.borrow().clone(),
        )
    }
}

fn canvas_frame(transparent: bool, image: Option<Frame>) -> Result<(Frame, RegionSnapshot)> {
    let mut point = POINT::default();
    unsafe {
        GetCursorPos(&mut point)?;
    }
    let handle = unsafe { MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST) };
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if !unsafe { GetMonitorInfoW(handle, &mut info) }.as_bool() {
        return Err(Error::from_thread());
    }
    let bounds = info.rcMonitor;
    let width = (bounds.right - bounds.left) as u32;
    let height = (bounds.bottom - bounds.top) as u32;
    if width == 0 || height == 0 || u64::from(width) * u64::from(height) * 4 > 128 * 1024 * 1024 {
        return Err(Error::new(E_FAIL, "画布尺寸无效或过大"));
    }
    let mut pixels = vec![if transparent { 0 } else { 255 }; width as usize * height as usize * 4];
    if let Some(image) = image {
        let scale = 1.0_f64
            .min(f64::from(width) / f64::from(image.width))
            .min(f64::from(height) / f64::from(image.height));
        let size = (
            (f64::from(image.width) * scale).round().max(1.0) as u32,
            (f64::from(image.height) * scale).round().max(1.0) as u32,
        );
        let image = image::RgbaImage::from_raw(image.width, image.height, image.pixels)
            .ok_or_else(|| Error::new(E_FAIL, "背景图片无效"))?;
        let image = if scale < 1.0 {
            image::imageops::resize(
                &image,
                size.0,
                size.1,
                image::imageops::FilterType::Triangle,
            )
        } else {
            image
        };
        let (left, top) = ((width - size.0) / 2, (height - size.1) / 2);
        for (x, y, pixel) in image.enumerate_pixels() {
            let offset = ((top + y) as usize * width as usize + (left + x) as usize) * 4;
            let alpha = u16::from(pixel[3]);
            for channel in 0..3 {
                pixels[offset + channel] =
                    ((u16::from(pixel[channel]) * alpha + 255 * (255 - alpha) + 127) / 255) as u8;
            }
        }
    }
    let monitor = crate::capture::monitor_geometry(handle, bounds);
    let regions = RegionSnapshot::for_monitors(bounds, &[monitor]);
    Ok((
        Frame {
            bounds,
            width,
            height,
            pixels,
        },
        regions,
    ))
}

fn pressed_key(wparam: WPARAM) -> crate::settings::Hotkey {
    unsafe {
        let mut modifiers = MOD_NOREPEAT;
        for (vk, flag) in [
            (VK_CONTROL, MOD_CONTROL),
            (VK_SHIFT, MOD_SHIFT),
            (VK_MENU, MOD_ALT),
            (VK_LWIN, MOD_WIN),
            (VK_RWIN, MOD_WIN),
        ] {
            if GetKeyState(vk.0 as i32) < 0 {
                modifiers |= flag;
            }
        }
        crate::settings::Hotkey {
            modifiers,
            key: wparam.0 as u32,
        }
    }
}

impl OverlayState {
    fn bound_shortcut(&self, key: crate::settings::Hotkey, repeat: bool) -> bool {
        if self.picking()
            || self.presentation.is_some()
            || self.editor.borrow().text_draft().is_some()
            || unsafe { GetCapture() } == self.hwnd
        {
            return false;
        }
        let action = self.actions.borrow().bound(key);
        let Some(action) = action else {
            return false;
        };
        if self.text_pick.borrow().is_some() {
            if !repeat && matches!(action,Action::Plugin(i) if self.actions.borrow().is_pick(i)) {
                self.pick_message(WM_KEYDOWN, WPARAM(VK_ESCAPE.0 as usize), LPARAM(0));
            }
            return true;
        }
        if !repeat {
            self.activate(action);
            self.repaint();
        }
        true
    }

    fn can_refine(&self) -> bool {
        self.presentation.is_none()
            && matches!(self.selection.borrow().mode, SelectionMode::Hover)
            && !self.picking()
    }

    fn start_control_scan(&self) {
        if !matches!(*self.scan.borrow(), ScanState::Waiting) {
            return;
        }
        self.scan.replace(ScanState::Finished);
        if !self.can_refine() {
            return;
        }
        let hwnd = self.hwnd.0 as usize;
        let pointer = self.editor.borrow().pointer;
        // The message is only a wakeup. Each overlay owns its own receiver,
        // so even a reused HWND cannot import an earlier capture's regions.
        if let Some(scan) = self
            .regions
            .scan_controls(self.frame.bounds, pointer, move || unsafe {
                let _ = PostMessageW(
                    Some(HWND(hwnd as *mut _)),
                    WM_CONTROLS_READY,
                    WPARAM(0),
                    LPARAM(0),
                );
            })
        {
            self.scan.replace(ScanState::Active(scan));
        }
    }

    fn stop_control_scan(&self) {
        self.scan.replace(ScanState::Finished);
    }

    fn controls_ready(&self) {
        if !self.can_refine() {
            self.stop_control_scan();
            return;
        }
        if let ScanState::Active(scan) = &*self.scan.borrow()
            && self.regions.apply_controls(scan)
            && let Some(point) = self.editor.borrow().pointer
            && self
                .selection
                .borrow_mut()
                .update_hover(&self.regions, point)
        {
            self.repaint();
        }
    }

    fn render(&self) -> Result<()> {
        if let Some(pick) = self.text_pick.borrow().as_ref() {
            return pick.draw(&self.renderer, &self.regions);
        }
        self.renderer.draw(
            &self.frame,
            &self.selection.borrow(),
            &self.editor.borrow(),
            &self.regions,
            self.presentation,
            self.actions.borrow().clone(),
        )?;
        if let Some(layer) = &self.layer {
            layer.present(
                self.hwnd,
                POINT {
                    x: self.frame.bounds.left,
                    y: self.frame.bounds.top,
                },
                255,
            )?;
        }
        Ok(())
    }

    fn layout(&self, selection: &Selection, editor: &Editor) -> Option<Layout> {
        selection.locked().map(|region| {
            let monitor = self.regions.monitor_for(region.bounds);
            Layout::with_actions(
                region.bounds,
                monitor.work,
                monitor.dpi as f32 / 96.0,
                self.actions.borrow().clone(),
                editor.palette_tool(),
                editor.more,
            )
        })
    }

    fn repaint(&self) {
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }

    fn reset_caret(&self, focused: bool) {
        let mut editor = self.editor.borrow_mut();
        let active = editor.text_draft().is_some();
        if !active && editor.caret_visible.is_none() {
            return;
        }
        editor.caret_visible = (active && focused).then_some(true);
        let caret = editor.text_draft().filter(|_| focused).and_then(|mark| {
            let bounds = self.selection.borrow().locked()?.bounds;
            let scale = self.regions.monitor_for(bounds).dpi as f32 / 96.;
            let input = mark
                .text_input_area(&self.renderer.marks, bounds, scale)
                .ok()?;
            Some(ime::caret_rect(input.caret, bounds))
        });
        // IMM can synchronously dispatch window messages.
        drop(editor);
        self.ime.update(self.hwnd, caret);
        unsafe {
            let blink = GetCaretBlinkTime();
            if active && focused && blink != u32::MAX && blink != 0 {
                SetTimer(Some(self.hwnd), CARET_TIMER, blink, None);
            } else {
                let _ = KillTimer(Some(self.hwnd), CARET_TIMER);
            }
        }
    }

    fn picking(&self) -> bool {
        self.editor.borrow().magnifier == Mode::Picker
    }

    fn copy_color(&self, point: POINT) {
        if let Err(err) =
            self.copy_color_with(point, |value| clipboard::copy_text(self.host, value))
        {
            crate::report_error(Some(self.hwnd), "复制色值失败", &err);
        }
    }

    fn copy_color_with(&self, point: POINT, write: impl FnOnce(&str) -> Result<()>) -> Result<()> {
        let format = self.editor.borrow().color_format;
        if let Some(value) = magnifier::sample(&self.frame, point, format) {
            write(&value)?;
            if self.picking() {
                self.finish(0);
            }
        }
        Ok(())
    }

    fn color_key(&self, key: u16) {
        if key == VK_C.0 && self.presentation.is_some() {
            // The presentation canvas is not a desktop capture.
            let pointer = self.editor.borrow().pointer;
            if let Some(point) = pointer {
                self.copy_color(point);
            }
            return;
        }
        {
            let mut editor = self.editor.borrow_mut();
            if key == VK_C.0 {
                let desktop = self.regions.fullscreen();
                *self.selection.borrow_mut() = Selection {
                    mode: SelectionMode::Locked(desktop),
                    layers: vec![desktop],
                    active: 0,
                };
                editor.magnifier = Mode::Picker;
            } else if key == VK_H.0 {
                editor.color_format = editor.color_format.next();
                editor.magnifier = Mode::Live;
            } else {
                editor.magnifier = if editor.magnifier == Mode::Off {
                    Mode::Live
                } else {
                    Mode::Off
                };
            }
        }
        // WM_SETCURSOR normally runs only after the next mouse move.
        self.update_cursor();
    }

    fn update_cursor(&self) {
        unsafe {
            let mut point = POINT::default();
            if GetCursorPos(&mut point).is_ok() {
                point.x -= self.frame.bounds.left;
                point.y -= self.frame.bounds.top;
                if let Ok(cursor) = self.cursor_at(point) {
                    let _ = SetCursor(Some(cursor));
                }
            }
        }
    }

    fn cursor_at(&self, point: POINT) -> Result<HCURSOR> {
        let selection = self.selection.borrow();
        let editor = self.editor.borrow();
        let system = |id| unsafe { LoadCursorW(None, id) };
        if editor.magnifier == Mode::Picker {
            return self.eyedropper.map_or_else(|| system(IDC_CROSS), Ok);
        }
        if editor.more.is_some() {
            return system(IDC_ARROW);
        }
        if let Some(drag) = &editor.object_drag {
            return system(drag.grip.cursor());
        }
        if self
            .layout(&selection, &editor)
            .is_some_and(|layout| layout.covers(point))
        {
            return system(IDC_ARROW);
        }
        if let Some(region) = selection.locked() {
            let scale = self.regions.monitor_for(region.bounds).dpi as f32 / 96.0;
            if let Some((_, grip, _)) =
                editor.object_at(point, region.bounds, scale, &self.renderer.marks)
            {
                return system(grip.cursor());
            }
            if self.presentation.is_none()
                && let Some(handle) = hit_handle(region.bounds, point, scale)
            {
                return system(handle.cursor());
            }
            if contains(region.bounds, point) && editor.tool == Some(Tool::Mosaic) {
                return self
                    .mosaic_cursors
                    .get(editor.style().width)
                    .map_or_else(|| system(IDC_CROSS), Ok);
            }
        }
        if editor.magnifier == Mode::Live
            && let Some(cursor) = self.eyedropper
        {
            return Ok(cursor);
        }
        if selection
            .locked()
            .is_some_and(|region| contains(region.bounds, point))
        {
            return system(match editor.tool {
                None => IDC_SIZEALL,
                Some(Tool::Text) => IDC_IBEAM,
                _ => IDC_CROSS,
            });
        }
        system(IDC_CROSS)
    }
    fn press(&self, point: POINT, double_click: bool) {
        let mut selection = self.selection.borrow_mut();
        let mut editor = self.editor.borrow_mut();
        editor.pointer = Some(point);
        let layout = self.layout(&selection, &editor);
        if let Some(panel) = &mut editor.more {
            panel.pointer_moved();
            let hit = layout.as_ref().and_then(|l| l.button_at(point));
            if hit.is_none() && !contains(panel.rect, point) {
                editor.more = None;
            }
            // Consume the whole gesture even when dismissing over the selection.
            editor.pressed = Some(hit);
            return;
        }
        editor.commit();
        if let Some(layout) = layout
            && layout.covers(point)
        {
            if !double_click {
                editor.pressed = Some(layout.button_at(point));
            }
        } else if let Some(region) = selection.locked() {
            let scale = self.regions.monitor_for(region.bounds).dpi as f32 / 96.0;
            if let Some(hit) = editor.object_at(point, region.bounds, scale, &self.renderer.marks) {
                if double_click && editor.marks[hit.0].is_text() {
                    editor.tool = None;
                    editor.object = Some(hit.0);
                    editor.edit_text();
                } else {
                    editor.begin_object(point, region.bounds, hit);
                }
                return;
            }
            editor.object = None;
            if self.presentation.is_none()
                && let Some(handle) = hit_handle(region.bounds, point, scale)
            {
                selection.adjust(region, point, handle);
            } else if contains(region.bounds, point) {
                if let Some(tool) = editor.tool {
                    let style = editor.style();
                    let mut start = point;
                    if tool == Tool::Text {
                        // Leave room for the first glyph at the right and bottom edges.
                        let size = i32::from(style.font_size);
                        let inset = (4. * scale).round() as i32;
                        start.x = point
                            .x
                            .min(region.bounds.right - size - inset)
                            .max(region.bounds.left);
                        start.y = point
                            .y
                            .min(region.bounds.bottom - size * 3 / 2 - inset)
                            .max(region.bounds.top);
                    }
                    editor.draft = Some(Draft {
                        mark: Mark::styled(tool, start, style),
                        text: tool == Tool::Text,
                        replacement: None,
                    });
                } else {
                    if self.presentation.is_some() {
                        return;
                    }
                    if region.bounds == self.regions.bounds() {
                        if editor.marks.is_empty() {
                            selection.press(&self.regions, point);
                        }
                    } else {
                        selection.adjust(region, point, Handle { x: 0, y: 0 });
                    }
                }
            } else {
                editor.reset();
                selection.press(&self.regions, point);
            }
        } else {
            selection.press(&self.regions, point);
        }
    }

    fn move_to(&self, point: POINT) -> bool {
        let mut selection = self.selection.borrow_mut();
        let mut editor = self.editor.borrow_mut();
        let previous = editor.pointer.replace(point);
        let moved = previous != Some(point);
        if editor.magnifier == Mode::Picker {
            return moved;
        }
        let layout = self.layout(&selection, &editor);
        let old_hover = previous.and_then(|old| layout.as_ref()?.button_at(old));
        let new_hover = layout.as_ref().and_then(|layout| layout.button_at(point));
        if let Some(panel) = &mut editor.more {
            return (moved && panel.pointer_moved()) || old_hover != new_hover;
        }
        if editor.object_drag.is_some() {
            return editor.move_object(point);
        }
        if let Some(Draft {
            mark, text: false, ..
        }) = &mut editor.draft
        {
            mark.extend(point);
            return true;
        }
        selection.move_to(&self.regions, point)
            || old_hover != new_hover
            || (editor.magnifier == Mode::Live && moved)
            || (moved
                && self.presentation.is_none()
                && hints::placement(
                    &self.regions,
                    &selection,
                    previous,
                    self.actions.borrow().default_pick_hint(),
                ) != hints::placement(
                    &self.regions,
                    &selection,
                    Some(point),
                    self.actions.borrow().default_pick_hint(),
                ))
    }

    fn release(&self, point: POINT) -> Option<Action> {
        let mut selection = self.selection.borrow_mut();
        let mut editor = self.editor.borrow_mut();
        editor.pointer = Some(point);
        if let Some(pressed) = editor.pressed.take() {
            let released = self
                .layout(&selection, &editor)
                .and_then(|layout| layout.button_at(point));
            return pressed.filter(|action| Some(*action) == released);
        }
        editor.end_object(point);
        if let Some(Draft {
            mark, text: false, ..
        }) = &mut editor.draft
        {
            mark.extend(point);
            editor.commit();
        }
        selection.release(&self.regions, point);
        if selection.locked().is_some()
            && let Some(id) = self.armed.take()
        {
            return self.actions.borrow().plugin_action(&id);
        }
        None
    }

    fn cancel_drag(&self) {
        self.selection.borrow_mut().cancel_drag();
        let mut editor = self.editor.borrow_mut();
        editor.cancel_object_drag();
        editor.pressed = None;
        if editor.draft.as_ref().is_some_and(|draft| !draft.text) {
            editor.draft = None;
        }
    }

    fn more_key(&self, key: VIRTUAL_KEY, shift: bool, control: bool) -> bool {
        let mut editor = self.editor.borrow_mut();
        let pointer = editor.pointer;
        let Some(panel) = &mut editor.more else {
            return false;
        };
        let actions = self.actions.borrow().clone();
        match key {
            VK_ESCAPE => {
                editor.more = None;
                editor.pressed = None;
            }
            VK_UP | VK_DOWN | VK_TAB => {
                panel.navigate(&actions, pointer, key == VK_UP || key == VK_TAB && shift);
            }
            VK_RETURN | VK_SPACE => {
                let selected = panel.selected(&actions, pointer);
                drop(editor);
                if let Some(action) = selected {
                    self.activate(action);
                }
            }
            VK_F7 => return false,
            _ if control && matches!(key, VK_C | VK_S | VK_B | VK_Z | VK_Y) => return false,
            _ => {}
        }
        true
    }

    fn activate(&self, action: Action) {
        let actions = self.actions.borrow().clone();
        if !actions.available(action) {
            return;
        }
        if action == Action::More {
            let mut editor = self.editor.borrow_mut();
            let selection = self.selection.borrow();
            if editor.more.take().is_none()
                && let Some(region) = selection.locked()
                && let Some(layout) = self.layout(&selection, &editor)
            {
                editor.more = MorePanel::new(&layout, region.bounds, self.appearance.get().light());
            }
            return;
        }
        self.editor.borrow_mut().more = None;
        if let Action::Plugin(index) = action
            && actions.is_pick(index)
        {
            self.editor.borrow_mut().commit();
            self.plugin
                .replace(actions.plugin_id(index).map(str::to_owned));
            self.finish(TEXT_PICK);
            return;
        }
        if action == Action::Style(Choice::Opacity) {
            let mut style = self.editor.borrow().style();
            match toolbar::choose_opacity(self.hwnd, self.appearance.get().light(), style.opacity) {
                Ok(Some(opacity)) => {
                    style.opacity = opacity;
                    self.editor.borrow_mut().set_style(style);
                }
                Ok(None) => {}
                Err(error) => crate::report_error(Some(self.hwnd), "无法打开不透明度菜单", &error),
            }
            return;
        }
        let mut editor = self.editor.borrow_mut();
        match action {
            Action::Draw(tool) => {
                editor.commit();
                editor.object = None;
                editor.tool = (editor.tool.map(toolbar::primary) != Some(tool)).then_some(tool);
            }
            Action::Style(Choice::Variant(tool)) => {
                editor.tool = Some(tool);
            }
            Action::Style(choice) => {
                let mut style = editor.style();
                choice.apply(&mut style);
                editor.set_style(style);
            }
            Action::Undo => editor.undo(),
            Action::Redo => editor.redo(),
            Action::Clear => editor.clear(),
            Action::Cancel => self.finish(0),
            Action::Through if self.presentation == Some(true) => self.finish(THROUGH_CANVAS),
            Action::Through => {}
            action => {
                editor.commit();
                if self.selection.borrow_mut().lock() {
                    self.finish(match action {
                        Action::Save => SAVE_SELECTION,
                        Action::Pin => PIN_SELECTION,
                        Action::Plugin(index) => {
                            self.plugin
                                .replace(actions.plugin_id(index).map(String::from));
                            PLUGIN_SELECTION
                        }
                        Action::Recognize => OCR_SELECTION,
                        _ => COPY_SELECTION,
                    });
                }
            }
        }
    }

    fn right_click(&self) {
        if self.editor.borrow_mut().more.take().is_some() {
            self.repaint();
            return;
        }
        let (has_marks, can_undo, can_redo) = {
            let editor = self.editor.borrow();
            (
                !editor.marks.is_empty() || editor.draft.is_some(),
                !editor.undo.is_empty() || editor.draft.is_some(),
                !editor.redo.is_empty(),
            )
        };
        if self.picking() || !has_marks && !can_undo && !can_redo {
            self.finish(0);
            return;
        }
        match toolbar::context_menu(
            self.hwnd,
            self.appearance.get().light(),
            can_undo,
            can_redo,
            has_marks,
        ) {
            Ok(Some(action)) => self.activate(action),
            Ok(None) => {}
            Err(error) => crate::report_error(Some(self.hwnd), "无法打开标注菜单", &error),
        }
        self.repaint();
    }

    fn point(&self, lparam: LPARAM) -> POINT {
        let x = lparam.0 as u16 as i16 as i32;
        let y = (lparam.0 >> 16) as u16 as i16 as i32;
        POINT {
            x: x.clamp(0, self.frame.width as i32),
            y: y.clamp(0, self.frame.height as i32),
        }
    }

    fn finish(&self, action: usize) {
        self.stop_control_scan();
        // Destruction is deferred until the window procedure has returned.
        unsafe {
            let _ = PostMessageW(
                Some(self.host),
                WM_SNIP_DONE,
                WPARAM(action),
                LPARAM(self.hwnd.0 as isize),
            );
        }
    }
}

#[derive(Default)]
struct Editor {
    tool: Option<Tool>,
    marks: Vec<Mark>,
    undo: Vec<Edit>,
    redo: Vec<Edit>,
    styles: [Style; 2],
    highlighter: Option<Style>,
    draft: Option<Draft>,
    caret_visible: Option<bool>,
    pressed: Option<Option<Action>>,
    more: Option<MorePanel>,
    pointer: Option<POINT>,
    magnifier: Mode,
    color_format: ColorFormat,
    picker_shift_pending: bool,

    mosaic_size: Option<u8>,
    object: Option<usize>,
    object_drag: Option<ObjectDrag>,
}

struct Draft {
    mark: Mark,
    text: bool,
    replacement: Option<usize>,
}

struct ObjectDrag {
    index: usize,
    start: POINT,
    end: POINT,
    original: Mark,
    bounds: RECT,
    region: RECT,
    grip: Grip,
}

#[derive(Clone, Copy)]
enum Grip {
    Move,
    Resize(Handle),
    Endpoint(bool),
}

impl Grip {
    fn cursor(self) -> windows::core::PCWSTR {
        match self {
            Self::Move => IDC_SIZEALL,
            Self::Resize(handle) => handle.cursor(),
            Self::Endpoint(_) => IDC_CROSS,
        }
    }
}

fn object_handles(mark: &Mark, bounds: RECT, scale: f32) -> impl Iterator<Item = (POINT, Grip)> {
    let ends = mark.endpoints();
    let show_box = ends.is_none() && !mark.is_dab();
    let corners_only = mark.is_text()
        || (bounds.right - bounds.left).min(bounds.bottom - bounds.top) < (28. * scale) as i32;
    let box_handles = handles(bounds)
        .filter(move |(_, h)| show_box && (!corners_only || h.x != 0 && h.y != 0))
        .map(|(point, h)| (point, Grip::Resize(h)));
    box_handles.chain(
        ends.into_iter()
            .flatten()
            .enumerate()
            .map(|(i, p)| (p, Grip::Endpoint(i == 0))),
    )
}

enum Edit {
    Push(Mark),
    Pop,
    Replace(Vec<Mark>),
    Modify(usize, Mark),
    Insert(usize, Mark),
    Remove(usize),
    Swap(usize, usize),
}

impl Editor {
    fn text_draft(&self) -> Option<&Mark> {
        self.draft.as_ref().filter(|d| d.text).map(|d| &d.mark)
    }

    // Advance on key-up, never on auto-repeat or a Shift chord.
    fn picker_key_down(&mut self, key: VIRTUAL_KEY, repeat: bool, modified: bool) {
        if key != VK_SHIFT {
            self.picker_shift_pending = false;
        } else if !repeat {
            self.picker_shift_pending = !modified && self.magnifier == Mode::Picker;
        }
    }

    fn release_picker_shift(&mut self) -> bool {
        if std::mem::take(&mut self.picker_shift_pending) && self.magnifier == Mode::Picker {
            self.color_format = self.color_format.next();
            return true;
        }
        false
    }

    fn object_at(
        &self,
        point: POINT,
        region: RECT,
        scale: f32,
        resources: &MarkResources,
    ) -> Option<(usize, Grip, RECT)> {
        if !contains(region, point) {
            return None;
        }
        if let Some(index) = self.object {
            let mark = &self.marks[index];
            let bounds = mark.object_bounds(resources, region);
            let radius = (5. * scale).round() as u32;
            if let Some((_, grip)) = object_handles(mark, bounds, scale)
                .filter(|(p, _)| p.x.abs_diff(point.x) <= radius && p.y.abs_diff(point.y) <= radius)
                .min_by_key(|(p, _)| p.x.abs_diff(point.x) + p.y.abs_diff(point.y))
            {
                return Some((index, grip, bounds));
            }
        }
        // Overlapping freehand strokes must keep painting instead of moving the previous stroke.
        if matches!(
            self.tool,
            Some(Tool::Mosaic | Tool::MosaicRect | Tool::Pen | Tool::Highlighter)
        ) {
            return None;
        }
        self.marks
            .iter()
            .enumerate()
            .rev()
            .find_map(|(index, mark)| {
                if self.tool == Some(Tool::Text) && !mark.is_text() {
                    return None;
                }
                let bounds = mark.object_bounds(resources, region);
                mark.hit(point, bounds)
                    .then_some((index, Grip::Move, bounds))
            })
    }

    fn begin_object(&mut self, point: POINT, region: RECT, hit: (usize, Grip, RECT)) {
        let (index, grip, bounds) = hit;
        self.object = Some(index);
        self.tool = None;
        self.object_drag = Some(ObjectDrag {
            index,
            start: point,
            end: point,
            original: self.marks[index].clone(),
            bounds,
            region,
            grip,
        });
    }

    fn move_object(&mut self, point: POINT) -> bool {
        let Some(drag) = &mut self.object_drag else {
            return false;
        };
        if drag.end == point {
            return false;
        }
        drag.end = point;
        let (dx, dy) = (point.x - drag.start.x, point.y - drag.start.y);
        let mut mark = drag.original.clone();
        let r = drag.region;
        let b = drag.bounds;
        match drag.grip {
            Grip::Move => mark.translate(
                dx.clamp((r.left - b.left).min(0), (r.right - b.right).max(0)),
                dy.clamp((r.top - b.top).min(0), (r.bottom - b.bottom).max(0)),
            ),
            Grip::Resize(handle) => {
                let limit = RECT {
                    left: r.left.min(b.left),
                    top: r.top.min(b.top),
                    right: r.right.max(b.right),
                    bottom: r.bottom.max(b.bottom),
                };
                mark.resize(b, handle.adjust(b, limit, dx, dy));
            }
            Grip::Endpoint(first) => {
                let p = mark.endpoints().unwrap()[usize::from(!first)];
                mark.move_endpoint(
                    first,
                    POINT {
                        x: (p.x + dx).clamp(r.left, r.right - 1),
                        y: (p.y + dy).clamp(r.top, r.bottom - 1),
                    },
                );
            }
        }
        self.marks[drag.index] = mark;
        true
    }

    fn end_object(&mut self, point: POINT) {
        self.move_object(point);
        if let Some(drag) = self.object_drag.take()
            && drag.start != drag.end
        {
            self.undo.push(Edit::Modify(drag.index, drag.original));
            self.redo.clear();
        }
    }

    fn cancel_object_drag(&mut self) {
        if let Some(drag) = self.object_drag.take() {
            self.marks[drag.index] = drag.original;
        }
    }

    fn delete_object(&mut self) {
        self.cancel_object_drag();
        if let Some(index) = self.object.take() {
            self.undo
                .push(Edit::Insert(index, self.marks.remove(index)));
            self.redo.clear();
        }
    }

    fn move_layer(&mut self, up: bool) {
        self.commit();
        self.cancel_object_drag();
        if let Some(index) = self.object {
            let other = if up {
                (index + 1).min(self.marks.len() - 1)
            } else {
                index.saturating_sub(1)
            };
            if index != other {
                self.marks.swap(index, other);
                self.object = Some(other);
                self.undo.push(Edit::Swap(index, other));
                self.redo.clear();
            }
        }
    }

    fn edit_text(&mut self) {
        if let Some(index) = self.object
            && self.marks[index].is_text()
        {
            let mark = self.marks[index].clone();
            self.draft = Some(Draft {
                mark,
                text: true,
                replacement: Some(index),
            });
        }
    }

    fn commit(&mut self) {
        if let Some(draft) = self.draft.take()
            && draft.mark.visible()
        {
            if let Some(index) = draft.replacement {
                self.undo.push(Edit::Modify(
                    index,
                    std::mem::replace(&mut self.marks[index], draft.mark),
                ));
            } else {
                self.marks.push(draft.mark);
                self.undo.push(Edit::Pop);
            }
            self.redo.clear();
        }
    }

    fn apply(&mut self, edit: Edit) -> Edit {
        self.cancel_object_drag();
        self.object = None;
        match edit {
            Edit::Push(mark) => {
                self.marks.push(mark);
                Edit::Pop
            }
            Edit::Pop => Edit::Push(
                self.marks
                    .pop()
                    .expect("annotation undo entry must match the history"),
            ),
            Edit::Replace(marks) => Edit::Replace(std::mem::replace(&mut self.marks, marks)),
            Edit::Modify(index, mark) => {
                Edit::Modify(index, std::mem::replace(&mut self.marks[index], mark))
            }
            Edit::Insert(index, mark) => {
                self.marks.insert(index, mark);
                Edit::Remove(index)
            }
            Edit::Remove(index) => Edit::Insert(index, self.marks.remove(index)),
            Edit::Swap(a, b) => {
                self.marks.swap(a, b);
                Edit::Swap(a, b)
            }
        }
    }

    fn undo(&mut self) {
        if self.draft.take().is_none()
            && let Some(edit) = self.undo.pop()
        {
            let inverse = self.apply(edit);
            self.redo.push(inverse);
        }
    }

    fn redo(&mut self) {
        self.commit();
        if let Some(edit) = self.redo.pop() {
            let inverse = self.apply(edit);
            self.undo.push(inverse);
        }
    }

    fn clear(&mut self) {
        self.cancel_object_drag();
        self.commit();
        if !self.marks.is_empty() {
            self.object = None;
            self.undo
                .push(Edit::Replace(std::mem::take(&mut self.marks)));
            self.redo.clear();
        }
    }

    fn palette_tool(&self) -> Option<(Tool, bool)> {
        if self.object_drag.is_some() || self.draft.is_some() {
            return None;
        }
        if let Some(index) = self.object {
            return Some((self.marks[index].tool(), true));
        }
        self.tool.map(|tool| (tool, false))
    }

    fn style(&self) -> Style {
        if let Some(index) = self.object {
            return self.marks[index].style();
        }
        match self.tool {
            Some(Tool::Highlighter) => self.highlighter.unwrap_or_else(Style::highlighter),
            Some(Tool::Text) => self.styles[1],
            Some(Tool::Mosaic | Tool::MosaicRect) => Style {
                width: self.mosaic_size.unwrap_or(14),
                ..Style::default()
            },
            _ => self.styles[0],
        }
    }

    fn set_style(&mut self, style: Style) {
        if self.style() == style {
            return;
        }
        if let Some(index) = self.object {
            let mut mark = self.marks[index].clone();
            mark.set_style(style);
            self.undo.push(Edit::Modify(
                index,
                std::mem::replace(&mut self.marks[index], mark),
            ));
            self.redo.clear();
            return;
        }
        match self.tool {
            Some(Tool::Highlighter) => self.highlighter = Some(style),
            Some(Tool::Text) => self.styles[1] = style,
            Some(Tool::Mosaic | Tool::MosaicRect) => self.mosaic_size = Some(style.width),
            _ => self.styles[0] = style,
        }
    }

    fn reset(&mut self) {
        self.tool = None;
        self.object = None;
        self.object_drag = None;
        self.marks.clear();
        self.undo.clear();
        self.redo.clear();
        self.draft = None;
    }
}

#[derive(Default)]
struct Selection {
    layers: Vec<Region>,
    active: usize,
    mode: SelectionMode,
}

#[derive(Default)]
enum SelectionMode {
    #[default]
    Hover,
    Pressed {
        start: POINT,
        end: POINT,
        dragged: bool,
    },
    Locked(Region),
    Adjusting {
        initial: Region,
        position: Region,
        start: POINT,
        handle: Handle,
    },
}

impl Selection {
    fn update_hover(&mut self, regions: &RegionSnapshot, cursor: POINT) -> bool {
        let layers = regions.layers_at(cursor);
        if layers == self.layers {
            return false;
        }
        // A manually expanded region remains active while the pointer stays in it.
        self.active = if self.active > 0
            && self
                .layers
                .iter()
                .find(|region| region.kind == RegionKind::Window)
                == layers
                    .iter()
                    .find(|region| region.kind == RegionKind::Window)
        {
            self.layers
                .get(self.active)
                .and_then(|previous| layers.iter().position(|region| region == previous))
                .unwrap_or(0)
        } else {
            0
        };
        self.layers = layers;
        true
    }

    fn selected(&self) -> Option<Region> {
        match self.mode {
            SelectionMode::Hover => self.layers.get(self.active).copied(),
            SelectionMode::Pressed {
                start,
                end,
                dragged: true,
            } => manual_region(start, end),
            SelectionMode::Pressed { dragged: false, .. } => self.layers.get(self.active).copied(),
            SelectionMode::Locked(region) => Some(region),
            SelectionMode::Adjusting { position, .. } => Some(position),
        }
    }

    fn press(&mut self, regions: &RegionSnapshot, cursor: POINT) {
        self.update_hover(regions, cursor);
        self.mode = SelectionMode::Pressed {
            start: cursor,
            end: cursor,
            dragged: false,
        };
    }

    fn move_to(&mut self, regions: &RegionSnapshot, cursor: POINT) -> bool {
        match &mut self.mode {
            SelectionMode::Hover => self.update_hover(regions, cursor),
            SelectionMode::Pressed {
                start,
                end,
                dragged,
            } => {
                let previous = *end;
                *end = cursor;
                *dragged |= start.x.abs_diff(cursor.x).max(start.y.abs_diff(cursor.y)) >= 3;
                *dragged && previous != cursor
            }
            SelectionMode::Locked(_) => false,
            SelectionMode::Adjusting {
                initial,
                position,
                start,
                handle,
            } => {
                let bounds = handle.adjust(
                    initial.bounds,
                    regions.bounds(),
                    cursor.x - start.x,
                    cursor.y - start.y,
                );
                if bounds == position.bounds {
                    return false;
                }
                *position = if bounds == initial.bounds {
                    *initial
                } else {
                    Region {
                        bounds,
                        kind: RegionKind::Manual,
                    }
                };
                true
            }
        }
    }

    fn release(&mut self, regions: &RegionSnapshot, cursor: POINT) {
        if matches!(self.mode, SelectionMode::Adjusting { .. }) {
            self.move_to(regions, cursor);
            self.lock();
            return;
        }
        if let SelectionMode::Pressed {
            start,
            end,
            dragged,
        } = &mut self.mode
        {
            *end = cursor;
            *dragged |= start.x.abs_diff(cursor.x).max(start.y.abs_diff(cursor.y)) >= 3;
            if let Some(region) = self.selected() {
                self.mode = SelectionMode::Locked(region);
            } else {
                self.mode = SelectionMode::Hover;
                self.update_hover(regions, cursor);
            }
        }
    }

    fn cancel_drag(&mut self) {
        match self.mode {
            SelectionMode::Pressed { .. } => self.mode = SelectionMode::Hover,
            SelectionMode::Adjusting { initial, .. } => self.mode = SelectionMode::Locked(initial),
            _ => {}
        }
    }

    fn cycle(&mut self, reverse: bool) -> bool {
        if self.layers.len() <= 1
            || matches!(
                self.mode,
                SelectionMode::Pressed { .. }
                    | SelectionMode::Adjusting { .. }
                    | SelectionMode::Locked(Region {
                        kind: RegionKind::Manual,
                        ..
                    })
            )
        {
            return false;
        }
        self.active = if reverse {
            (self.active + self.layers.len() - 1) % self.layers.len()
        } else {
            (self.active + 1) % self.layers.len()
        };
        if matches!(self.mode, SelectionMode::Locked(_)) {
            self.mode = SelectionMode::Locked(self.layers[self.active]);
        }
        true
    }

    fn level(&self) -> Option<(usize, usize)> {
        let region = self.selected()?;
        (region.kind != RegionKind::Manual && self.layers.len() > 1)
            .then_some((self.active + 1, self.layers.len()))
    }

    fn lock(&mut self) -> bool {
        let Some(region) = self.selected() else {
            return false;
        };
        self.mode = SelectionMode::Locked(region);
        true
    }

    fn locked(&self) -> Option<Region> {
        match self.mode {
            SelectionMode::Locked(region) => Some(region),
            _ => None,
        }
    }

    fn adjust(&mut self, region: Region, point: POINT, handle: Handle) {
        self.mode = SelectionMode::Adjusting {
            initial: region,
            position: region,
            start: point,
            handle,
        };
    }

    fn nudge(&mut self, dx: i32, dy: i32, resize: bool, screen: RECT) {
        if matches!(
            self.mode,
            SelectionMode::Pressed { .. } | SelectionMode::Adjusting { .. }
        ) {
            return;
        }
        let Some(region) = self.selected() else {
            return;
        };
        let handle = if resize {
            Handle {
                x: i32::from(dx != 0),
                y: i32::from(dy != 0),
            }
        } else {
            Handle { x: 0, y: 0 }
        };
        let bounds = handle.adjust(region.bounds, screen, dx, dy);
        if bounds != region.bounds {
            self.mode = SelectionMode::Locked(Region {
                bounds,
                kind: RegionKind::Manual,
            });
        }
    }
}

#[derive(Clone, Copy)]
struct Handle {
    x: i32,
    y: i32,
}

impl Handle {
    fn adjust(self, original: RECT, screen: RECT, dx: i32, dy: i32) -> RECT {
        let mut bounds = original;
        if self.x == 0 && self.y == 0 {
            let dx = dx.clamp(screen.left - bounds.left, screen.right - bounds.right);
            let dy = dy.clamp(screen.top - bounds.top, screen.bottom - bounds.bottom);
            bounds.left += dx;
            bounds.right += dx;
            bounds.top += dy;
            bounds.bottom += dy;
            return bounds;
        }
        match self.x {
            -1 => bounds.left = (bounds.left + dx).clamp(screen.left, bounds.right - 1),
            1 => bounds.right = (bounds.right + dx).clamp(bounds.left + 1, screen.right),
            _ => {}
        }
        match self.y {
            -1 => bounds.top = (bounds.top + dy).clamp(screen.top, bounds.bottom - 1),
            1 => bounds.bottom = (bounds.bottom + dy).clamp(bounds.top + 1, screen.bottom),
            _ => {}
        }
        bounds
    }

    fn cursor(self) -> windows::core::PCWSTR {
        match (self.x, self.y) {
            (0, 0) => IDC_SIZEALL,
            (0, _) => IDC_SIZENS,
            (_, 0) => IDC_SIZEWE,
            (x, y) if x == y => IDC_SIZENWSE,
            _ => IDC_SIZENESW,
        }
    }
}

fn handles(bounds: RECT) -> impl Iterator<Item = (POINT, Handle)> {
    let xs = [bounds.left, (bounds.left + bounds.right) / 2, bounds.right];
    let ys = [bounds.top, (bounds.top + bounds.bottom) / 2, bounds.bottom];
    [
        (0, 0),
        (1, 0),
        (2, 0),
        (0, 1),
        (2, 1),
        (0, 2),
        (1, 2),
        (2, 2),
    ]
    .into_iter()
    .map(move |(x, y)| {
        (
            POINT { x: xs[x], y: ys[y] },
            Handle {
                x: x as i32 - 1,
                y: y as i32 - 1,
            },
        )
    })
}

fn hit_handle(bounds: RECT, point: POINT, scale: f32) -> Option<Handle> {
    let radius = (6.0 * scale).round() as u32;
    if let Some((_, handle)) = handles(bounds)
        .filter(|(center, _)| {
            center.x.abs_diff(point.x) <= radius && center.y.abs_diff(point.y) <= radius
        })
        .min_by_key(|(center, _)| center.x.abs_diff(point.x) + center.y.abs_diff(point.y))
    {
        return Some(handle);
    }
    if point.y >= bounds.top && point.y <= bounds.bottom {
        if bounds.left.abs_diff(point.x) <= radius {
            return Some(Handle { x: -1, y: 0 });
        }
        if bounds.right.abs_diff(point.x) <= radius {
            return Some(Handle { x: 1, y: 0 });
        }
    }
    if point.x >= bounds.left && point.x <= bounds.right {
        if bounds.top.abs_diff(point.y) <= radius {
            return Some(Handle { x: 0, y: -1 });
        }
        if bounds.bottom.abs_diff(point.y) <= radius {
            return Some(Handle { x: 0, y: 1 });
        }
    }
    None
}

fn manual_region(start: POINT, end: POINT) -> Option<Region> {
    let width = start.x.abs_diff(end.x);
    let height = start.y.abs_diff(end.y);
    (width > 0 && height > 0).then_some(Region {
        bounds: RECT {
            left: start.x.min(end.x),
            top: start.y.min(end.y),
            right: start.x.max(end.x),
            bottom: start.y.max(end.y),
        },
        kind: RegionKind::Manual,
    })
}

impl Drop for Overlay {
    fn drop(&mut self) {
        unsafe {
            let state = self.state.as_ref();
            state.stop_control_scan();
            state.ime.update(self.hwnd, None);
            if state.presentation.is_none()
                && !state.host.is_invalid()
                && CAPTURE_FACTORY.with_borrow(Option::is_some)
                && SetTimer(Some(state.host), FACTORY_TIMER, FACTORY_IDLE_MS, None) == 0
            {
                clear_factory();
            }
            SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
            let _ = DestroyWindow(self.hwnd);
            drop(Box::from_raw(self.state.as_ptr()));
        }
    }
}

fn set_ime(hwnd: HWND, editing: bool) {
    // Only associate this overlay with the thread's default input context.
    // Changing the open status of that shared context would affect other windows.
    let flags = if editing { IACE_DEFAULT } else { 0 };
    unsafe {
        let _ = ImmAssociateContextEx(hwnd, HIMC::default(), flags);
    }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        if crate::popup::menu::handle_message(message, wparam, lparam) || message == WM_ERASEBKGND {
            return LRESULT(1);
        }
        let pointer = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const OverlayState;
        let Some(overlay) = pointer.as_ref() else {
            return DefWindowProcW(hwnd, message, wparam, lparam);
        };

        if matches!(
            message,
            WM_SYSKEYDOWN
                | WM_KILLFOCUS
                | WM_LBUTTONDOWN
                | WM_LBUTTONDBLCLK
                | WM_RBUTTONDOWN
                | WM_MBUTTONDOWN
                | WM_XBUTTONDOWN
                | WM_MOUSEWHEEL
                | WM_MOUSEHWHEEL
        ) {
            overlay.editor.borrow_mut().picker_shift_pending = false;
        }

        let taking_text = overlay.text_pick.borrow().is_some();
        if matches!(message, WM_KEYDOWN | WM_SYSKEYDOWN)
            && overlay.bound_shortcut(pressed_key(wparam), lparam.0 & (1 << 30) != 0)
        {
            return LRESULT(0);
        }
        if taking_text && overlay.pick_message(message, wparam, lparam) {
            return LRESULT(1);
        }
        let updates_text = matches!(
            message,
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK | WM_LBUTTONUP | WM_CHAR | WM_KEYDOWN | WM_RBUTTONUP
        );
        let was_editing = updates_text && overlay.editor.borrow().text_draft().is_some();
        match message {
            WM_INPUTLANGCHANGE => {
                let result = DefWindowProcW(hwnd, message, wparam, lparam);
                if overlay.editor.borrow().text_draft().is_none() {
                    set_ime(hwnd, false);
                } else {
                    overlay.ime.place(hwnd);
                }
                return result;
            }
            WM_IME_STARTCOMPOSITION => {
                overlay.ime.place(hwnd);
                return DefWindowProcW(hwnd, message, wparam, lparam);
            }
            WM_IME_NOTIFY if wparam.0 == IMN_OPENCANDIDATE as usize => {
                overlay.ime.place(hwnd);
                return DefWindowProcW(hwnd, message, wparam, lparam);
            }
            WM_SETFOCUS | WM_KILLFOCUS => {
                if message == WM_KILLFOCUS {
                    let mut editor = overlay.editor.borrow_mut();
                    if editor.more.take().is_some() {
                        editor.pressed = None;
                    }
                }
                overlay.reset_caret(message == WM_SETFOCUS);
                overlay.repaint();
                return DefWindowProcW(hwnd, message, wparam, lparam);
            }
            WM_TIMER if wparam.0 == CARET_TIMER => {
                let mut editor = overlay.editor.borrow_mut();
                if let Some(visible) = &mut editor.caret_visible {
                    *visible = !*visible;
                    overlay.repaint();
                }
            }
            WM_PAINT => {
                let mut paint = PAINTSTRUCT::default();
                let _ = BeginPaint(hwnd, &mut paint);
                let started = std::time::Instant::now();
                let result = overlay.render();
                let _ = EndPaint(hwnd, &paint);
                drop(overlay.first_paint.take());
                crate::slow_stage("截图绘制", started);
                if let Err(error) = result {
                    clear_factory();
                    eprintln!("Overlay draw failed: {error}");
                    overlay.finish(0);
                } else {
                    overlay.start_control_scan();
                }
            }
            WM_CONTROLS_READY => overlay.controls_ready(),
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK if overlay.picking() => {}
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                overlay.press(overlay.point(lparam), message == WM_LBUTTONDBLCLK);
                let _ = SetCapture(hwnd);
                overlay.repaint();
            }
            WM_MOUSEWHEEL if overlay.editor.borrow().more.is_some() => {
                let delta = (wparam.0 >> 16) as i16;
                if delta != 0
                    && let Some(panel) = &mut overlay.editor.borrow_mut().more
                {
                    panel.scroll(&overlay.actions.borrow(), delta > 0);
                    overlay.repaint();
                }
            }
            WM_MOUSEMOVE => {
                if overlay.move_to(overlay.point(lparam)) {
                    overlay.repaint();
                }
            }
            WM_LBUTTONUP if overlay.picking() => overlay.copy_color(overlay.point(lparam)),
            WM_LBUTTONUP => {
                let action = overlay.release(overlay.point(lparam));
                let _ = ReleaseCapture();
                if let Some(action) = action {
                    overlay.activate(action);
                }
                overlay.repaint();
            }
            WM_CAPTURECHANGED => {
                overlay.cancel_drag();
                overlay.repaint();
            }
            WM_SETCURSOR => {
                overlay.update_cursor();
                return LRESULT(1);
            }
            WM_CHAR => {
                if let Some(Draft {
                    mark, text: true, ..
                }) = &mut overlay.editor.borrow_mut().draft
                    && mark.text_input(wparam.0 as u16)
                {
                    overlay.repaint();
                }
            }
            WM_KEYUP if wparam.0 == VK_SHIFT.0 as usize => {
                if overlay.editor.borrow_mut().release_picker_shift() {
                    overlay.repaint();
                }
            }
            WM_KEYDOWN => {
                let key = wparam.0 as u16;
                let control = GetKeyState(VK_CONTROL.0 as i32) < 0;
                let repeat = lparam.0 & (1 << 30) != 0;
                if overlay.picking() {
                    let modified = control
                        || [VK_MENU, VK_LWIN, VK_RWIN]
                            .iter()
                            .any(|k| GetKeyState(i32::from(k.0)) < 0);
                    overlay
                        .editor
                        .borrow_mut()
                        .picker_key_down(VIRTUAL_KEY(key), repeat, modified);
                    if key == VK_ESCAPE.0 {
                        overlay.finish(0);
                    }
                    return LRESULT(0);
                }
                let text_active = was_editing;
                let shift = GetKeyState(VK_SHIFT.0 as i32) < 0;
                if overlay.more_key(VIRTUAL_KEY(key), shift, control) {
                    overlay.repaint();
                    return LRESULT(0);
                }
                if key == VK_ESCAPE.0 {
                    if repeat {
                        return LRESULT(0);
                    }
                    if text_active {
                        overlay.editor.borrow_mut().draft = None;
                    } else {
                        overlay.activate(Action::Cancel);
                    }
                } else if key == VK_RETURN.0 && text_active {
                    overlay.editor.borrow_mut().commit();
                } else if key == VK_TAB.0 && !text_active {
                    if overlay.selection.borrow_mut().cycle(shift) {
                        overlay.repaint();
                    }
                } else if key == VK_RETURN.0 || (control && key == u16::from(b'C')) {
                    overlay.activate(Action::Copy);
                } else if control && key == u16::from(b'S') {
                    overlay.activate(Action::Save);
                } else if key == VK_F7.0 && !text_active {
                    overlay.activate(Action::Recognize);
                } else if key == u16::from(b'B')
                    && control
                    && !text_active
                    && overlay.presentation == Some(true)
                {
                    overlay.activate(Action::Through);
                } else if control && key == u16::from(b'Z') {
                    overlay.activate(Action::Undo);
                } else if control && key == u16::from(b'Y') {
                    overlay.activate(Action::Redo);
                } else if text_active && control && key == u16::from(b'A') {
                    if let Some(draft) = &mut overlay.editor.borrow_mut().draft {
                        draft.mark.clear_text();
                    }
                } else if !text_active && key == VK_DELETE.0 {
                    overlay.editor.borrow_mut().delete_object();
                } else if !text_active && matches!(VIRTUAL_KEY(key), VK_PRIOR | VK_NEXT) {
                    overlay.editor.borrow_mut().move_layer(key == VK_PRIOR.0);
                } else if !text_active && !control {
                    match key {
                        key if matches!(VIRTUAL_KEY(key), VK_M | VK_H | VK_C) => {
                            if GetCapture() != hwnd && !repeat {
                                overlay.color_key(key);
                            }
                        }
                        key if overlay.presentation.is_none()
                            && matches!(VIRTUAL_KEY(key), VK_LEFT | VK_RIGHT | VK_UP | VK_DOWN) =>
                        {
                            let x = i32::from(key == VK_RIGHT.0) - i32::from(key == VK_LEFT.0);
                            let y = i32::from(key == VK_DOWN.0) - i32::from(key == VK_UP.0);
                            overlay.selection.borrow_mut().nudge(
                                x,
                                y,
                                shift,
                                overlay.regions.bounds(),
                            );
                        }
                        _ => {}
                    }
                }
                overlay.repaint();
            }
            WM_RBUTTONUP if GetCapture() != hwnd => overlay.right_click(),
            WM_CLOSE | WM_DISPLAYCHANGE | WM_DPICHANGED => overlay.finish(0),
            _ => return DefWindowProcW(hwnd, message, wparam, lparam),
        }
        if updates_text {
            if !overlay.can_refine() {
                overlay.stop_control_scan();
            }
            let editing = overlay.editor.borrow().text_draft().is_some();
            if editing != was_editing {
                set_ime(hwnd, editing);
            }
            overlay.reset_caret(true);
        }
        LRESULT(0)
    }
}

// Four disjoint strips avoid blending twice at the corners and redrawing
// the selected pixels. Selection coordinates are relative to the frame.
fn shade_regions(canvas: RECT, selected: Option<RECT>) -> impl Iterator<Item = RECT> {
    let r = selected.unwrap_or_default();
    let left = r.left.clamp(0, canvas.right);
    let right = r.right.clamp(left, canvas.right);
    let top = r.top.clamp(0, canvas.bottom);
    let bottom = r.bottom.clamp(top, canvas.bottom);
    [
        RECT {
            bottom: top,
            ..canvas
        },
        RECT {
            top: bottom,
            ..canvas
        },
        RECT {
            top,
            bottom,
            right: left,
            ..canvas
        },
        RECT {
            top,
            bottom,
            left: right,
            ..canvas
        },
    ]
    .into_iter()
    .filter(|r| r.left < r.right && r.top < r.bottom)
}

struct Renderer {
    target: ID2D1RenderTarget,
    bitmap: ID2D1Bitmap,
    shade: ID2D1SolidColorBrush,
    border: ID2D1SolidColorBrush,
    scan_gradient: std::cell::OnceCell<Option<ID2D1LinearGradientBrush>>,
    chrome: ID2D1SolidColorBrush,
    write: IDWriteFactory,
    text: RefCell<Option<(u32, IDWriteTextFormat)>>,
    picker_text: RefCell<Option<(u32, IDWriteTextFormat)>>,
    marks: MarkResources,
}

impl Renderer {
    fn new(
        host: HWND,
        hwnd: HWND,
        frame: &Frame,
        layered: bool,
    ) -> Result<(Self, Option<crate::pin::Surface>)> {
        if !layered {
            let target = capture_target(host, hwnd, frame)?;
            return Self::from_target(target, frame)
                .inspect_err(|_| clear_factory())
                .map(|renderer| (renderer, None));
        }
        let size = SIZE {
            cx: frame.width as i32,
            cy: frame.height as i32,
        };
        let layer = crate::pin::Surface::new(size)?;
        unsafe {
            let factory = crate::output::drawing_factory()?;
            let target = factory.CreateDCRenderTarget(&D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                ..Default::default()
            })?;
            target.BindDC(
                layer.dc,
                &RECT {
                    left: 0,
                    top: 0,
                    right: size.cx,
                    bottom: size.cy,
                },
            )?;
            Ok((Self::from_target(target.into(), frame)?, Some(layer)))
        }
    }

    fn from_target(target: ID2D1RenderTarget, frame: &Frame) -> Result<Self> {
        let bitmap = output::load_bitmap(&target, frame)?;
        let marks = MarkResources::new(&target)?;
        unsafe {
            let shade = target.CreateSolidColorBrush(
                &D2D1_COLOR_F {
                    r: 0.0,
                    g: 0.0,
                    b: 0.0,
                    a: 0.47,
                },
                None,
            )?;
            let border = target.CreateSolidColorBrush(&toolbar::color(0, 195, 122), None)?;
            let chrome = target.CreateSolidColorBrush(&toolbar::color(31, 31, 33), None)?;
            let write = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            Ok(Self {
                target,
                bitmap,
                shade,
                border,
                scan_gradient: Default::default(),
                chrome,
                write,
                text: RefCell::new(None),
                picker_text: RefCell::new(None),
                marks,
            })
        }
    }

    fn text_format(&self, dpi: u32) -> Result<IDWriteTextFormat> {
        self.cached_format(dpi, false)
    }

    fn cached_format(&self, dpi: u32, picker: bool) -> Result<IDWriteTextFormat> {
        let mut cached = if picker {
            &self.picker_text
        } else {
            &self.text
        }
        .borrow_mut();
        if let Some((old, text)) = &*cached
            && *old == dpi
        {
            return Ok(text.clone());
        }
        let (font, weight, size) = if picker {
            (w!("Segoe UI"), DWRITE_FONT_WEIGHT_SEMI_BOLD, 13.)
        } else {
            (w!("Microsoft YaHei UI"), DWRITE_FONT_WEIGHT_NORMAL, 14.)
        };
        let text = unsafe {
            let text = self.write.CreateTextFormat(
                font,
                None,
                weight,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size * dpi as f32 / 96.0,
                w!("zh-CN"),
            )?;
            if picker {
                text.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
                text.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
            }
            text
        };
        *cached = Some((dpi, text.clone()));
        Ok(text)
    }

    fn draw(
        &self,
        frame: &Frame,
        selection: &Selection,
        editor: &Editor,
        regions: &RegionSnapshot,
        presentation: Option<bool>,
        actions: std::rc::Rc<Actions>,
    ) -> Result<()> {
        let canvas = RECT {
            left: 0,
            top: 0,
            right: frame.width as i32,
            bottom: frame.height as i32,
        };
        let picker = if editor.more.is_none() {
            magnifier::Panel::new(regions, editor.magnifier, editor.pointer)
        } else {
            None
        };
        if editor.magnifier == Mode::Picker {
            // Render the original desktop once, bypassing all selection and editor chrome.
            let dpi = picker.map_or(96, |panel| panel.dpi);
            let text = self.text_format(dpi)?;
            let value = self.cached_format(dpi, true)?;
            unsafe { self.target.BeginDraw() };
            output::draw_bitmap(&self.target, &self.bitmap, canvas, canvas);
            if let Some(panel) = picker {
                if let Some(hint) = hints::picker_placement(regions, panel) {
                    hint.draw(&self.target, &self.chrome, &text);
                }
                self.draw_magnifier(frame, panel, editor.color_format, &value);
            }
            return unsafe { self.target.EndDraw(None, None) };
        }
        let selected = selection.selected();
        let geometry = selected.map_or(
            RECT {
                left: 0,
                top: 0,
                right: 1,
                bottom: 1,
            },
            |region| region.bounds,
        );
        let hints =
            if presentation.is_none() && editor.draft.is_none() && editor.object_drag.is_none() {
                hints::placement(
                    regions,
                    selection,
                    editor.pointer,
                    actions.default_pick_hint(),
                )
            } else {
                None
            };
        let monitor = regions.monitor_for(geometry);
        let scale = monitor.dpi as f32 / 96.0;
        let text = self.text_format(monitor.dpi)?;
        let target = &self.target;
        unsafe {
            target.BeginDraw();
            if presentation == Some(true) {
                // A nonzero alpha lets the layered window receive mouse input on blank pixels.
                target.Clear(Some(&D2D1_COLOR_F {
                    a: 1.0 / 255.0,
                    ..Default::default()
                }));
            } else {
                output::draw_bitmap(target, &self.bitmap, canvas, canvas);
                if presentation.is_none() {
                    for area in shade_regions(canvas, selected.map(|r| r.bounds)) {
                        target.FillRectangle(&toolbar::rect_f(area), &self.shade);
                    }
                }
            }
        }

        let mut toolbar_area = None;
        if let Some(Region { bounds, kind }) = selected {
            if !editor.marks.is_empty() || editor.draft.is_some() {
                let replacement = editor.draft.as_ref().and_then(|draft| draft.replacement);
                let marks = editor
                    .marks
                    .iter()
                    .enumerate()
                    .filter(|(index, _)| Some(*index) != replacement)
                    .map(|(_, mark)| mark)
                    .chain(editor.draft.iter().map(|draft| &draft.mark));
                draw_marks(target, &self.marks, frame, bounds, marks, POINT::default());
                if let Some(mark) = editor.text_draft() {
                    self.draw_text_input(mark, bounds, scale, editor.caret_visible == Some(true));
                } else if let Some(mark) = editor.object.and_then(|index| editor.marks.get(index)) {
                    let object = mark.object_bounds(&self.marks, bounds);
                    let area = toolbar::rect_f(object);
                    unsafe {
                        target.PushAxisAlignedClip(
                            &toolbar::rect_f(bounds),
                            D2D1_ANTIALIAS_MODE_ALIASED,
                        );
                        self.chrome.SetColor(&toolbar::color(50, 160, 255));
                        if mark.endpoints().is_none() {
                            target.DrawRectangle(&area, &self.chrome, 1.2 * scale, None);
                        }
                        for (p, _) in object_handles(mark, object, scale) {
                            let grip = D2D1_ELLIPSE {
                                point: windows_numerics::Vector2 {
                                    X: p.x as f32,
                                    Y: p.y as f32,
                                },
                                radiusX: 3.5 * scale,
                                radiusY: 3.5 * scale,
                            };
                            self.chrome.SetColor(&toolbar::color(255, 255, 255));
                            target.FillEllipse(&grip, &self.chrome);
                            self.chrome.SetColor(&toolbar::color(50, 160, 255));
                            target.DrawEllipse(&grip, &self.chrome, 1.5 * scale, None);
                        }
                        target.PopAxisAlignedClip();
                    }
                }
            }
            if presentation.is_none() {
                unsafe {
                    target.DrawRectangle(&toolbar::rect_f(bounds), &self.border, 2.0 * scale, None);
                }
            }
            let dimensions = format!(
                "{} × {}",
                bounds.right - bounds.left,
                bounds.bottom - bounds.top
            );
            let label = if editor.text_draft().is_some() {
                format!("{dimensions}  ·  输入文字，Enter 确认")
            } else if let Some((index, count)) = selection.level()
                && selection.locked().is_none()
            {
                format!("{} {index}/{count}  ·  {dimensions}", kind.label())
            } else {
                dimensions
            };
            if presentation.is_none() {
                self.draw_label(monitor.work, bounds, &label, scale, &text);
            }

            if selection.locked().is_some() {
                let radius = (4.0 * scale)
                    .min((bounds.right - bounds.left).min(bounds.bottom - bounds.top) as f32 / 4.0);
                for (point, _) in handles(bounds).filter(|_| presentation.is_none()) {
                    let rect = D2D_RECT_F {
                        left: point.x as f32 - radius,
                        top: point.y as f32 - radius,
                        right: point.x as f32 + radius,
                        bottom: point.y as f32 + radius,
                    };
                    unsafe {
                        target.FillRectangle(&rect, &self.border);
                    }
                }
                let layout = Layout::with_actions(
                    bounds,
                    monitor.work,
                    scale,
                    actions,
                    editor.palette_tool(),
                    editor.more,
                );
                toolbar_area = Some(layout.bounds());
                let hover = editor.pointer.and_then(|point| layout.button_at(point));
                toolbar::draw(
                    target,
                    &self.chrome,
                    &text,
                    &self.write,
                    &layout,
                    Buttons {
                        tool: editor.tool,
                        hover,
                        pressed: editor.pressed.flatten(),
                        can_undo: !editor.undo.is_empty() || editor.draft.is_some(),
                        style: editor.style(),
                    },
                );
            }
        } else {
            let start = RECT {
                left: 10,
                top: 38,
                ..canvas
            };
            self.draw_label(monitor.work, start, "点击选区或拖动框选", scale, &text);
        }

        // Hints belong solely to this live overlay. The source frame and marks stay untouched.
        if let Some(hints) = hints
            && !hints.obscures(toolbar_area, picker.map(|panel| panel.rect))
        {
            let format = self.text_format(hints.dpi).unwrap_or_else(|_| text.clone());
            hints.draw(target, &self.chrome, &format);
        }

        if let Some(panel) = picker {
            let format = self.text_format(panel.dpi).unwrap_or(text);
            self.draw_magnifier(frame, panel, editor.color_format, &format);
        }
        unsafe { target.EndDraw(None, None) }
    }

    fn draw_text_input(&self, mark: &Mark, bounds: RECT, scale: f32, visible: bool) {
        let Ok(input) = mark.text_input_area(&self.marks, bounds, scale) else {
            return;
        };
        if input.bounds.right <= input.bounds.left || input.bounds.bottom <= input.bounds.top {
            return;
        }
        let outline = D2D1_ROUNDED_RECT {
            rect: input.bounds,
            radiusX: 3. * scale,
            radiusY: 3. * scale,
        };
        let dark = D2D1_COLOR_F {
            a: 0.78,
            ..toolbar::color(11, 24, 23)
        };
        unsafe {
            let target = &self.target;
            target.PushAxisAlignedClip(&toolbar::rect_f(bounds), D2D1_ANTIALIAS_MODE_ALIASED);
            self.chrome.SetColor(&dark);
            target.DrawRoundedRectangle(&outline, &self.chrome, 3. * scale, None);
            target.DrawRoundedRectangle(&outline, &self.border, 1.5 * scale, None);
            if visible && input.caret.top < input.caret.bottom {
                self.chrome.SetColor(&toolbar::color(255, 255, 255));
                target.DrawRectangle(&input.caret, &self.chrome, 2. * scale, None);
                self.chrome.SetColor(&toolbar::color(11, 24, 23));
                target.FillRectangle(&input.caret, &self.chrome);
            }
            target.PopAxisAlignedClip();
        }
    }

    fn draw_magnifier(
        &self,
        frame: &Frame,
        panel: magnifier::Panel,
        format: ColorFormat,
        text: &IDWriteTextFormat,
    ) {
        magnifier::draw(
            &self.target,
            &self.bitmap,
            &self.chrome,
            text,
            magnifier::Preview {
                frame,
                panel,
                format,
            },
        );
    }

    fn draw_label(
        &self,
        canvas: RECT,
        bounds: RECT,
        value: &str,
        scale: f32,
        format: &IDWriteTextFormat,
    ) {
        let text_width: f32 = value
            .chars()
            .map(|character| if character.is_ascii() { 8.0 } else { 14.0 })
            .sum();
        let w = ((text_width + 14.0) * scale).min((canvas.right - canvas.left) as f32);
        let h = 23.0 * scale;
        let left =
            (bounds.left as f32 + 4.0 * scale).clamp(canvas.left as f32, canvas.right as f32 - w);
        let above = bounds.top as f32 - h - 5.0 * scale;
        let top = if above >= canvas.top as f32 {
            above
        } else {
            bounds.top as f32 + 5.0 * scale
        }
        .clamp(
            canvas.top as f32,
            (canvas.bottom as f32 - h).max(canvas.top as f32),
        );
        let rect = D2D_RECT_F {
            left,
            top,
            right: left + w,
            bottom: top + h,
        };
        toolbar::round_fill(
            &self.target,
            &self.chrome,
            rect,
            4.0 * scale,
            toolbar::color(31, 31, 33),
        );
        toolbar::label_text(
            &self.target,
            &self.chrome,
            format,
            value,
            D2D_RECT_F {
                left: rect.left + 6.0 * scale,
                top: rect.top + 2.0 * scale,
                ..rect
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::{
        Com::{COINIT_APARTMENTTHREADED, CoInitializeEx},
        LibraryLoader::GetModuleHandleW,
    };

    #[test]
    fn shift_cycles_only_the_preview_once_per_press() {
        let frame = Frame {
            bounds: RECT {
                left: 0,
                top: 0,
                right: 2,
                bottom: 1,
            },
            width: 2,
            height: 1,
            pixels: vec![0, 0, 255, 255, 255, 0, 0, 255],
        };
        let mut editor = Editor {
            magnifier: Mode::Picker,
            ..Default::default()
        };
        assert_eq!(
            magnifier::sample(&frame, POINT::default(), editor.color_format).as_deref(),
            Some("#FF0000")
        );
        for expected in [
            "RGB(0, 0, 255)",
            "RGBA(0, 0, 255, 1)",
            "HSL(240°, 100%, 50%)",
            "#0000FF",
        ] {
            editor.picker_key_down(VK_SHIFT, false, false);
            editor.picker_key_down(VK_SHIFT, true, false);
            assert!(editor.release_picker_shift());
            assert!(!editor.release_picker_shift());
            let point = POINT { x: 1, y: 0 };
            assert_eq!(
                magnifier::sample(&frame, point, editor.color_format).as_deref(),
                Some(expected)
            );
            assert_eq!(editor.magnifier, Mode::Picker);
        }
    }

    #[test]
    fn shift_chords_and_normal_screenshot_do_not_cycle_color_formats() {
        let mut editor = Editor::default();
        for mode in [Mode::Off, Mode::Live] {
            editor.magnifier = mode;
            editor.picker_key_down(VK_SHIFT, false, false);
            assert!(!editor.release_picker_shift());
        }
        editor.magnifier = Mode::Picker;
        editor.picker_key_down(VK_SHIFT, false, true);
        assert!(!editor.release_picker_shift());
        for key in [
            VK_TAB, VK_LEFT, VK_UP, VK_RIGHT, VK_DOWN, VK_CONTROL, VK_C, VK_H,
        ] {
            editor.picker_key_down(VK_SHIFT, false, false);
            editor.picker_key_down(key, false, false);
            editor.picker_key_down(VK_SHIFT, true, false);
            assert!(!editor.release_picker_shift());
        }
        editor.picker_key_down(VK_SHIFT, false, false);
        editor.magnifier = Mode::Off;
        assert!(!editor.release_picker_shift());
    }

    // Native cursors are not part of the capture. Composite them only for UI previews.
    fn preview_cursor(image: &mut Frame, cursor: HCURSOR, left: usize, top: usize) -> Result<()> {
        use windows::Win32::{
            Foundation::COLORREF,
            Graphics::Gdi::{GetPixel, SetPixelV},
        };
        let patch = crate::pin::Surface::new(SIZE { cx: 32, cy: 32 })?;
        let offset =
            |x: i32, y: i32| ((top + y as usize) * image.width as usize + left + x as usize) * 4;
        unsafe {
            for y in 0..32 {
                for x in 0..32 {
                    let i = offset(x, y);
                    let [b, g, r] = <[u8; 3]>::try_from(&image.pixels[i..i + 3]).unwrap();
                    SetPixelV(patch.dc, x, y, COLORREF(u32::from_le_bytes([r, g, b, 0]))).ok()?;
                }
            }
            DrawIconEx(patch.dc, 0, 0, HICON(cursor.0), 32, 32, 0, None, DI_NORMAL)?;
            for y in 0..32 {
                for x in 0..32 {
                    let [r, g, b, _] = GetPixel(patch.dc, x, y).0.to_le_bytes();
                    let i = offset(x, y);
                    image.pixels[i..i + 3].copy_from_slice(&[b, g, r]);
                }
            }
        }
        Ok(())
    }

    #[test]
    fn cache_releases_under_memory_pressure() {
        let mib = 1024 * 1024;
        assert!(!enough_memory(400 * mib, 32 * mib));
        assert!(!enough_memory(640 * mib, 128 * mib));
        assert!(enough_memory(1024 * mib, 32 * mib));
    }

    #[test]
    fn shade_excludes_selection_and_covers_every_other_pixel_once() {
        let canvas = RECT {
            left: 0,
            top: 0,
            right: 8,
            bottom: 5,
        };
        for selected in [
            None,
            Some(canvas),
            Some(RECT {
                left: 2,
                top: 1,
                right: 6,
                bottom: 4,
            }),
            Some(RECT {
                left: -2,
                top: 2,
                right: 3,
                bottom: 6,
            }),
            Some(RECT {
                left: 7,
                top: 4,
                ..canvas
            }),
        ] {
            for y in 0..canvas.bottom {
                for x in 0..canvas.right {
                    let inside =
                        |r: &RECT| x >= r.left && x < r.right && y >= r.top && y < r.bottom;
                    let count = shade_regions(canvas, selected).filter(inside).count();
                    assert_eq!(count, usize::from(!selected.as_ref().is_some_and(inside)));
                }
            }
        }
    }

    #[test]
    fn picker_card_fits_long_values_and_samples_desktop_edges() -> Result<()> {
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        }
        let _apartment = crate::ComApartment;
        let bounds = RECT {
            left: 0,
            top: 0,
            right: 800,
            bottom: 400,
        };
        let mut frame = Frame {
            bounds,
            width: 800,
            height: 400,
            pixels: [245, 245, 245, 255].repeat(800 * 400),
        };
        frame.pixels[0..4].copy_from_slice(&[0, 0, 0, 255]);
        let (surface, target) = output::surface_target(frame.width, frame.height)?;
        let renderer = Renderer::from_target(target, &frame)?;
        let mut preview = Frame {
            pixels: vec![0; frame.pixels.len()],
            ..frame
        };
        for dpi in [96, 120, 144, 192] {
            let regions = RegionSnapshot::for_monitors(
                bounds,
                &[crate::capture::Monitor {
                    bounds,
                    work: bounds,
                    dpi,
                }],
            );
            let font = renderer.cached_format(dpi, true)?;
            let scale = dpi as f32 / 96.;
            for value in [
                "#F5F5F5",
                "RGB(255, 255, 255)",
                "RGBA(255, 255, 255, 0.502)",
                "HSL(359°, 100%, 100%)",
            ] {
                let mut metrics = DWRITE_TEXT_METRICS::default();
                unsafe {
                    let layout = renderer.write.CreateTextLayout(
                        &value.encode_utf16().collect::<Vec<_>>(),
                        &font,
                        161. * scale,
                        24. * scale,
                    )?;
                    layout.GetMetrics(&mut metrics)?;
                }
                assert!(
                    metrics.width <= 161. * scale && metrics.lineCount == 1,
                    "{value} at {dpi} DPI: {}",
                    metrics.width
                );
            }
            for point in [POINT::default(), POINT { x: 799, y: 399 }] {
                let editor = Editor {
                    magnifier: Mode::Picker,
                    pointer: Some(point),
                    color_format: ColorFormat::Rgba,
                    ..Default::default()
                };
                let panel =
                    magnifier::Panel::new(&regions, editor.magnifier, editor.pointer).unwrap();
                renderer.draw(
                    &frame,
                    &Selection::default(),
                    &editor,
                    &regions,
                    None,
                    Actions::new(Default::default(), None).into(),
                )?;
                unsafe {
                    surface.CopyPixels(std::ptr::null(), preview.width * 4, &mut preview.pixels)?;
                }
                for (x, y) in [(40., 40.), (84., 28.)] {
                    let p = POINT {
                        x: panel.rect.left + (x * scale) as i32,
                        y: panel.rect.top + (y * scale) as i32,
                    };
                    assert_eq!(
                        magnifier::sample(&preview, p, ColorFormat::Hex),
                        magnifier::sample(&frame, point, ColorFormat::Hex)
                    );
                }
            }
        }
        Ok(())
    }

    #[test]
    fn fullscreen_picker_draws_only_the_color_card_and_shift_hint() -> Result<()> {
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        }
        let _apartment = crate::ComApartment;
        let bounds = RECT {
            left: 0,
            top: 0,
            right: 520,
            bottom: 340,
        };
        let mut frame = Frame {
            bounds,
            width: 520,
            height: 340,
            pixels: [248, 243, 240, 255].repeat(520 * 340),
        };
        for y in 0..340i32 {
            for x in 0..520i32 {
                if (x - 117).pow(2) + (y - 159).pow(2) < 10000 {
                    let offset = (y * 520 + x) as usize * 4;
                    frame.pixels[offset..offset + 4].copy_from_slice(&[241, 105, 70, 255]);
                }
            }
        }
        let point = POINT { x: 188, y: 90 };
        let regions = RegionSnapshot::empty(bounds);
        let editor = Editor {
            pointer: Some(point),
            magnifier: Mode::Picker,
            ..Default::default()
        };
        let panel = magnifier::Panel::new(&regions, editor.magnifier, editor.pointer).unwrap();
        let (surface, target) = output::surface_target(frame.width, frame.height)?;
        let renderer = Renderer::from_target(target, &frame)?;
        let mut selection = Selection::default();
        selection.update_hover(&regions, point);
        selection.lock();
        renderer.draw(
            &frame,
            &selection,
            &editor,
            &regions,
            None,
            Actions::new(Default::default(), None).into(),
        )?;
        let mut preview = Frame {
            pixels: vec![0; frame.pixels.len()],
            ..frame
        };
        unsafe {
            surface.CopyPixels(std::ptr::null(), preview.width * 4, &mut preview.pixels)?;
        }
        let center = POINT {
            x: panel.rect.left + 40,
            y: panel.rect.top + 40,
        };
        assert_eq!(
            magnifier::sample(&preview, center, ColorFormat::Hex).as_deref(),
            Some("#4669F1")
        );
        let swatch = POINT {
            x: panel.rect.left + 84,
            y: panel.rect.top + 28,
        };
        assert_eq!(
            magnifier::sample(&preview, swatch, ColorFormat::Hex),
            magnifier::sample(&frame, point, ColorFormat::Hex)
        );
        let hint = hints::picker_placement(&regions, panel).unwrap();
        assert!(preview.pixels[(320 * 520 + 20) * 4] < 80);
        // Desktop pixels stay untouched outside the lens and the single Shift hint.
        for y in 0..bounds.bottom {
            for x in 0..bounds.right {
                if !contains(panel.rect, POINT { x, y }) && !contains(hint.rect, POINT { x, y }) {
                    let offset = ((y * bounds.right + x) * 4) as usize;
                    assert_eq!(
                        preview.pixels[offset..offset + 4],
                        frame.pixels[offset..offset + 4]
                    );
                }
            }
        }
        assert!(output::compose(&frame, bounds, &[])?.pixels == frame.pixels);
        if let Some(path) = std::env::var_os("ST_PICKER_PREVIEW") {
            std::fs::write(path, output::png_bytes(&preview)?).unwrap();
        }
        if let Some(path) = std::env::var_os("ST_PICKER_CURSOR_PREVIEW") {
            let cursor = crate::icon::eyedropper(HINSTANCE(unsafe { GetModuleHandleW(None)? }.0))?;
            preview_cursor(
                &mut preview,
                cursor,
                (point.x - 4) as usize,
                (point.y - 28) as usize,
            )?;
            std::fs::write(path, output::png_bytes(&preview)?).unwrap();
        }
        Ok(())
    }

    #[test]
    fn shortcut_hints_only_appear_on_live_capture() -> Result<()> {
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        }
        let _apartment = crate::ComApartment;
        let bounds = RECT {
            left: 0,
            top: 0,
            right: 920,
            bottom: 480,
        };
        let frame = Frame {
            bounds,
            width: 920,
            height: 480,
            pixels: [246, 241, 238, 255].repeat(920 * 480),
        };
        let regions = RegionSnapshot::test_window(
            bounds,
            RECT {
                left: 78,
                top: 52,
                right: 836,
                bottom: 338,
            },
            RECT {
                left: 120,
                top: 90,
                right: 396,
                bottom: 220,
            },
        );
        let mut selection = Selection::default();
        let pointer = POINT { x: 600, y: 184 };
        selection.update_hover(&regions, pointer);
        let (surface, target) = output::surface_target(frame.width, frame.height)?;
        let renderer = Renderer::from_target(target, &frame)?;
        let render = |s: &Selection, point: POINT, mode: Option<bool>| -> Result<Frame> {
            let editor = Editor {
                pointer: Some(point),
                ..Default::default()
            };
            renderer.draw(
                &frame,
                s,
                &editor,
                &regions,
                mode,
                Actions::new(Default::default(), mode).into(),
            )?;
            let mut preview = Frame {
                pixels: vec![0; frame.pixels.len()],
                ..frame
            };
            unsafe {
                surface.CopyPixels(std::ptr::null(), preview.width * 4, &mut preview.pixels)?;
            }
            Ok(preview)
        };
        let preview = render(&selection, pointer, None)?;
        let sample = |image: &Frame| image.pixels[(402 * 920 + 23) * 4];
        assert!(sample(&preview) < 70);
        if let Some(path) = std::env::var_os("ST_HINT_PREVIEW") {
            std::fs::write(path, output::png_bytes(&preview)?).unwrap();
        }
        assert!(sample(&render(&selection, POINT { x: 40, y: 400 }, None)?) > 100);
        assert!(sample(&render(&selection, pointer, Some(false))?) > 220);
        selection.press(&regions, pointer);
        assert!(sample(&render(&selection, pointer, None)?) > 100);
        selection.cancel_drag();
        assert!(selection.cycle(false));
        let full = selection.selected().unwrap().bounds;
        assert_eq!(full, bounds);
        assert!(sample(&render(&selection, pointer, None)?) < 70);
        let exported = output::compose(&frame, full, &[])?;
        assert!(exported.pixels == frame.pixels);
        Ok(())
    }

    #[test]
    fn text_input_starts_at_click_tracks_layout_and_never_exports_guides() -> Result<()> {
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        }
        let _apartment = crate::ComApartment;
        let bounds = RECT {
            left: 0,
            top: 0,
            right: 620,
            bottom: 300,
        };
        let crop = RECT {
            left: 54,
            top: 50,
            right: 566,
            bottom: 222,
        };
        let frame = Frame {
            bounds,
            width: 620,
            height: 300,
            pixels: [246, 241, 238, 255].repeat(620 * 300),
        };
        let point = POINT { x: 180, y: 115 };
        let mut editor = Editor {
            tool: Some(Tool::Text),
            draft: Some(Draft {
                text: true,
                mark: Mark::new(Tool::Text, point),
                replacement: None,
            }),
            caret_visible: Some(true),
            ..Default::default()
        };
        let selection = Selection {
            mode: SelectionMode::Locked(Region {
                bounds: crop,
                kind: RegionKind::Manual,
            }),
            ..Default::default()
        };
        let (surface, target) = output::surface_target(frame.width, frame.height)?;
        let renderer = Renderer::from_target(target, &frame)?;
        let render = |editor: &Editor| -> Result<Frame> {
            renderer.draw(
                &frame,
                &selection,
                editor,
                &RegionSnapshot::empty(bounds),
                None,
                Actions::new(Default::default(), None).into(),
            )?;
            let mut image = Frame {
                pixels: vec![0; frame.pixels.len()],
                ..frame
            };
            unsafe {
                surface.CopyPixels(std::ptr::null(), image.width * 4, &mut image.pixels)?;
            }
            Ok(image)
        };
        let area = |editor: &Editor| {
            editor
                .text_draft()
                .unwrap()
                .text_input_area(&renderer.marks, crop, 1.)
        };
        let initial = area(&editor)?;
        assert_eq!(initial.caret.left, point.x as f32);
        assert!(
            initial.bounds.left < initial.caret.left
                && initial.bounds.right > initial.caret.right + 90.
        );
        let empty = render(&editor)?;
        let pixel = |image: &Frame, x: i32, y: i32| {
            let i = ((y * image.width as i32 + x) * 4) as usize;
            <[u8; 4]>::try_from(&image.pixels[i..i + 4]).unwrap()
        };
        let border = initial.bounds.left as i32;
        assert_ne!(pixel(&empty, border, 128), pixel(&frame, border, 128));
        editor.caret_visible = Some(false);
        let blink = render(&editor)?;
        assert_ne!(pixel(&empty, point.x, 128), pixel(&blink, point.x, 128));
        assert_eq!(pixel(&empty, border, 128), pixel(&blink, border, 128));
        editor.caret_visible = Some(true);
        for unit in "这里输入文字 ST".encode_utf16() {
            editor.draft.as_mut().unwrap().mark.text_input(unit);
        }
        let typed = area(&editor)?;
        assert!(typed.bounds.right > initial.bounds.right && typed.caret.left > initial.caret.left);
        editor.draft.as_mut().unwrap().mark.text_input(32);
        assert!(area(&editor)?.caret.left > typed.caret.left);
        editor.draft.as_mut().unwrap().mark.text_input(8);
        assert_eq!(area(&editor)?.caret.left, typed.caret.left);
        let preview = render(&editor)?;
        for (key, image) in [("ST_TEXT_EMPTY", &empty), ("ST_TEXT_PREVIEW", &preview)] {
            if let Some(path) = std::env::var_os(key) {
                std::fs::write(path, output::png_bytes(image)?).unwrap();
            }
        }
        editor.commit();
        let committed = render(&editor)?;
        assert_eq!(pixel(&committed, border, 128), pixel(&frame, border, 128));
        let exported = output::compose(&frame, crop, &editor.marks)?;
        assert_eq!(
            pixel(&exported, border - crop.left, 128 - crop.top),
            pixel(&frame, border, 128)
        );
        assert!(
            exported
                .pixels
                .as_chunks::<4>()
                .0
                .iter()
                .any(|p| p[2] > 246 && p[1] < 110)
        );
        editor.object = Some(0);
        editor.edit_text();
        assert_eq!(area(&editor)?.caret.left, typed.caret.left);
        for unit in " 测试自动换行和输入框高度变化".encode_utf16() {
            editor.draft.as_mut().unwrap().mark.text_input(unit);
        }
        let wrapped = area(&editor)?;
        assert!(wrapped.caret.top > typed.caret.top && wrapped.bounds.bottom > typed.bounds.bottom);
        assert!(
            wrapped.bounds.right <= crop.right as f32
                && wrapped.bounds.bottom <= crop.bottom as f32
        );
        Ok(())
    }

    #[test]
    fn arrow_endpoints_and_ellipse_hits_follow_the_shape() -> Result<()> {
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        }
        let _apartment = crate::ComApartment;
        let (_, target) = output::surface_target(240, 180)?;
        let resources = MarkResources::new(&target)?;
        let crop = RECT {
            left: 10,
            top: 10,
            right: 220,
            bottom: 170,
        };
        let a = POINT { x: 30, y: 135 };
        let b = POINT { x: 190, y: 35 };
        let mut ellipse = Mark::new(Tool::Ellipse, a);
        ellipse.extend(b);
        let mut arrow = Mark::new(Tool::Arrow, a);
        arrow.extend(b);
        let mut editor = Editor {
            marks: vec![ellipse, arrow],
            ..Default::default()
        };
        let hit = |editor: &Editor, p| editor.object_at(p, crop, 1., &resources);
        assert!(hit(&editor, POINT { x: 30, y: 35 }).is_none());
        assert_eq!(hit(&editor, POINT { x: 110, y: 55 }).unwrap().0, 0);
        assert_eq!(hit(&editor, POINT { x: 110, y: 85 }).unwrap().0, 1);
        editor.object = Some(1);
        let first = hit(&editor, a).unwrap();
        editor.begin_object(a, crop, first);
        editor.end_object(POINT { x: -10, y: 145 });
        let moved = POINT { x: 10, y: 145 };
        assert_eq!(editor.marks[1].endpoints(), Some([moved, b]));
        let last = hit(&editor, b).unwrap();
        editor.begin_object(b, crop, last);
        editor.end_object(POINT { x: 55, y: 195 });
        assert_eq!(
            editor.marks[1].endpoints(),
            Some([moved, POINT { x: 55, y: 169 }])
        );
        editor.undo();
        assert_eq!(editor.marks[1].endpoints(), Some([moved, b]));
        Ok(())
    }

    #[test]
    fn mosaic_strokes_match_export_and_cover_sparse_mouse_events() -> Result<()> {
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        }
        let _apartment = crate::ComApartment;
        let bounds = RECT {
            left: 0,
            top: 0,
            right: 800,
            bottom: 460,
        };
        let crop = RECT {
            left: 97,
            top: 65,
            right: 735,
            bottom: 315,
        };
        let frame = Frame {
            bounds,
            width: 800,
            height: 460,
            pixels: (0..460)
                .flat_map(|y| (0..800).flat_map(move |x| [x as u8, y as u8, 153, 255]))
                .collect(),
        };
        let style = Style {
            width: 20,
            ..Default::default()
        };
        let mut stroke = Mark::styled(Tool::Mosaic, POINT { x: 160, y: 143 }, style);
        stroke.extend(POINT { x: 640, y: 143 });
        let dab = Mark::styled(Tool::Mosaic, POINT { x: 214, y: 193 }, style);
        let mut rect = Mark::styled(Tool::MosaicRect, POINT { x: 300, y: 190 }, style);
        rect.extend(POINT { x: 440, y: 230 });
        let editor = Editor {
            marks: vec![stroke, dab, rect],
            ..Default::default()
        };
        let selection = Selection {
            mode: SelectionMode::Locked(Region {
                bounds: crop,
                kind: RegionKind::Manual,
            }),
            ..Default::default()
        };
        let (surface, target) = output::surface_target(frame.width, frame.height)?;
        let renderer = Renderer::from_target(target, &frame)?;
        renderer.draw(
            &frame,
            &selection,
            &editor,
            &RegionSnapshot::empty(bounds),
            None,
            Actions::new(Default::default(), None).into(),
        )?;
        let mut preview = vec![0; frame.pixels.len()];
        unsafe {
            surface.CopyPixels(std::ptr::null(), frame.width * 4, &mut preview)?;
        }
        let export = output::compose(&frame, crop, &editor.marks)?;
        let check = |x: i32, y: i32, sx: i32, sy: i32| {
            let i = ((y * frame.width as i32 + x) * 4) as usize;
            let j = (((y - crop.top) * export.width as i32 + x - crop.left) * 4) as usize;
            let sample = [sx as u8, sy as u8, 153, 255];
            assert_eq!(preview[i..i + 4], sample, "preview ({x},{y})");
            assert_eq!(export.pixels[j..j + 4], sample, "export ({x},{y})");
        };
        for x in 160..=640 {
            check(x, 143, crop.left + (x - crop.left) / 10 * 10 + 5, 140);
            check(x, 155, x, 155);
        }
        check(214, 193, 212, 190);
        check(222, 201, 222, 201);
        check(300, 190, 310, 200);
        check(319, 209, 310, 200);
        check(320, 210, 330, 220);
        check(440, 230, 440, 230);
        Ok(())
    }

    #[test]
    fn renders_toolbar_and_exports_only_the_annotated_crop() -> Result<()> {
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        }
        let _apartment = crate::ComApartment;
        let bounds = RECT {
            left: 0,
            top: 0,
            right: 1000,
            bottom: 620,
        };
        let crop = RECT {
            left: 185,
            top: 146,
            right: 862,
            bottom: 377,
        };
        let mut frame = Frame {
            bounds,
            width: 1000,
            height: 620,
            pixels: [48, 45, 42, 255].repeat(1000 * 620),
        };
        // Synthetic background keeps the visual check independent of the desktop contents.
        for y in 90..555usize {
            for x in 120..920usize {
                let offset = (y * frame.width as usize + x) * 4;
                frame.pixels[offset..offset + 3].copy_from_slice(&[
                    48 + (x / 45) as u8,
                    42 + (y / 250) as u8,
                    38,
                ]);
            }
        }
        let mut mark = Mark::new(Tool::Rectangle, POINT { x: 320, y: 203 });
        mark.extend(POINT { x: 496, y: 283 });
        let mut text = Mark::new(Tool::Text, POINT { x: 332, y: 226 });
        for unit in "截图标注".encode_utf16() {
            text.text_input(unit);
        }
        let mut editor = Editor {
            marks: vec![mark, text],
            undo: vec![Edit::Pop, Edit::Pop],
            ..Default::default()
        };
        let selection = Selection {
            mode: SelectionMode::Locked(Region {
                bounds: crop,
                kind: RegionKind::Manual,
            }),
            ..Default::default()
        };
        let (surface, target) = output::surface_target(frame.width, frame.height)?;
        let renderer = Renderer::from_target(target, &frame)?;
        renderer.draw(
            &frame,
            &selection,
            &editor,
            &RegionSnapshot::empty(frame.bounds),
            None,
            Actions::new(Default::default(), None).into(),
        )?;
        let mut preview = Frame {
            pixels: vec![0; frame.pixels.len()],
            ..frame
        };
        unsafe {
            surface.CopyPixels(std::ptr::null(), preview.width * 4, &mut preview.pixels)?;
        }
        let pixel_at = |frame: &Frame, x: i32, y: i32| -> [u8; 4] {
            let index = (y as usize * frame.width as usize + x as usize) * 4;
            frame.pixels[index..index + 4].try_into().unwrap()
        };
        assert_eq!(pixel_at(&preview, crop.left, crop.top), [122, 195, 0, 255]);
        let layout = Layout::near(crop, bounds.right, bounds.bottom, 1.0);
        assert_eq!(
            pixel_at(&preview, layout.bar.left + 3, layout.bar.top + 16),
            [33, 31, 31, 255]
        );
        let exported = output::compose(&frame, crop, &editor.marks)?;
        assert_eq!((exported.width, exported.height), (677, 231));
        assert_eq!(
            pixel_at(&exported, 0, 0),
            pixel_at(&frame, crop.left, crop.top)
        );
        assert!(pixel_at(&exported, 330 - crop.left, 203 - crop.top)[2] > 240);
        let png = output::png_bytes(&exported)?;
        let decoded = image::load_from_memory_with_format(&png, image::ImageFormat::Png).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (677, 231));

        if let Some(path) = std::env::var_os("ST_TOOLBAR_PREVIEW") {
            std::fs::write(path, output::png_bytes(&preview)?).unwrap();
        }
        let regions = RegionSnapshot::empty(frame.bounds);
        if let Some(path) = std::env::var_os("ST_OBJECT_PREVIEW") {
            editor.object = Some(0);
            editor.pointer = Some(POINT { x: 130, y: 505 });
            renderer.draw(
                &frame,
                &selection,
                &editor,
                &regions,
                None,
                Actions::new(Default::default(), None).into(),
            )?;
            unsafe {
                surface.CopyPixels(std::ptr::null(), preview.width * 4, &mut preview.pixels)?;
            }
            let detail = output::compose(
                &preview,
                RECT {
                    left: 164,
                    top: 102,
                    right: 884,
                    bottom: 480,
                },
                &[],
            )?;
            std::fs::write(path, output::png_bytes(&detail)?).unwrap();
            editor.object = None;
            editor.pointer = None;
        }
        editor.tool = Some(Tool::Arrow);
        renderer.draw(
            &frame,
            &selection,
            &editor,
            &regions,
            None,
            Actions::new(Default::default(), None).into(),
        )?;
        unsafe {
            surface.CopyPixels(std::ptr::null(), preview.width * 4, &mut preview.pixels)?;
        }
        let palette = Layout::with_actions(
            crop,
            bounds,
            1.,
            Actions::new(Default::default(), None).into(),
            editor.palette_tool(),
            editor.more,
        );
        assert!(palette.bounds().bottom > palette.bar.bottom);
        assert_eq!(
            pixel_at(
                &preview,
                palette.bounds().left + 3,
                palette.bounds().bottom - 16
            ),
            [33, 31, 31, 255]
        );
        if let Some(path) = std::env::var_os("ST_PALETTE_PREVIEW") {
            std::fs::write(path, output::png_bytes(&preview)?).unwrap();
        }
        if let Some(path) = std::env::var_os("ST_COMPACT_PREVIEW") {
            let r = palette.bounds();
            let detail = output::compose(
                &preview,
                RECT {
                    left: r.left - 18,
                    top: r.top - 18,
                    right: r.right + 18,
                    bottom: r.bottom + 18,
                },
                &[],
            )?;
            std::fs::write(path, output::png_bytes(&detail)?).unwrap();
        }
        if let Some(path) = std::env::var_os("ST_MOSAIC_PREVIEW") {
            editor.tool = Some(Tool::Mosaic);
            editor.mosaic_size = Some(20);
            let mut label = Mark::styled(
                Tool::Text,
                POINT { x: 481, y: 315 },
                Style {
                    rgb: [226, 235, 250],
                    font_size: 20,
                    ..Default::default()
                },
            );
            for unit in "订单编号    ST-2026-0816-0042".encode_utf16() {
                label.text_input(unit);
            }
            let frame = output::compose(&frame, bounds, &[label])?;
            let renderer = Renderer::from_target(renderer.target.clone(), &frame)?;
            let mut stroke = Mark::styled(Tool::Mosaic, POINT { x: 621, y: 327 }, editor.style());
            stroke.extend(POINT { x: 675, y: 327 });
            stroke.extend(POINT { x: 773, y: 327 });
            editor.marks.push(stroke);
            renderer.draw(
                &frame,
                &selection,
                &editor,
                &regions,
                None,
                Actions::new(Default::default(), None).into(),
            )?;
            let rings = crate::icon::MosaicCursors::default();
            let cursor = rings.get(editor.style().width).unwrap();
            unsafe {
                surface.CopyPixels(std::ptr::null(), preview.width * 4, &mut preview.pixels)?;
            }
            preview_cursor(&mut preview, cursor, 757, 311)?;
            let detail = output::compose(
                &preview,
                RECT {
                    left: layout.bar.left - 18,
                    top: 290,
                    right: layout.bar.right + 18,
                    bottom: layout.bar.bottom + 56,
                },
                &[],
            )?;
            std::fs::write(path, output::png_bytes(&detail)?).unwrap();
        }
        Ok(())
    }

    pub(super) fn test_overlay(screen: RECT, window: RECT, control: RECT) -> Result<Overlay> {
        let regions = RegionSnapshot::test_window(screen, window, control);
        test_overlay_with_regions(screen, regions)
    }

    pub(super) fn test_overlay_with_regions(
        screen: RECT,
        regions: RegionSnapshot,
    ) -> Result<Overlay> {
        let width = (screen.right - screen.left) as u32;
        let height = (screen.bottom - screen.top) as u32;
        let frame = Frame {
            bounds: screen,
            width,
            height,
            pixels: vec![255; (width * height * 4) as usize],
        };
        let instance = unsafe { HINSTANCE(GetModuleHandleW(None)?.0) };
        static REGISTER: std::sync::OnceLock<Result<()>> = std::sync::OnceLock::new();
        REGISTER
            .get_or_init(|| Overlay::register(instance))
            .clone()?;
        Overlay::create(instance, HWND::default(), frame, regions, None)
    }

    #[test]
    #[ignore = "opens native annotation menus"]
    fn annotation_menu_keyboard_commands() -> Result<()> {
        let screen = RECT {
            left: 0,
            top: 0,
            right: 800,
            bottom: 600,
        };
        let overlay = test_overlay(screen, screen, screen)?;
        let hwnd = overlay.hwnd();
        let keys = |keys: &[VIRTUAL_KEY]| -> Result<()> {
            unsafe {
                for key in keys {
                    PostMessageW(Some(hwnd), WM_KEYDOWN, WPARAM(key.0 as usize), LPARAM(1))?;
                }
                assert_ne!(
                    SetTimer(Some(hwnd), 3, 5000, Some(crate::tray_tests::on_timer)),
                    0
                );
            }
            Ok(())
        };
        keys(&[VK_DOWN, VK_RETURN])?;
        assert_eq!(
            toolbar::context_menu(hwnd, false, true, false, true)?,
            Some(Action::Undo)
        );
        keys(&[VK_DOWN, VK_DOWN, VK_RETURN])?;
        assert_eq!(toolbar::choose_opacity(hwnd, true, 255)?, Some(192));
        keys(&[VK_DOWN, VK_ESCAPE])?;
        assert_eq!(toolbar::choose_opacity(hwnd, true, 128)?, None);
        unsafe {
            let _ = KillTimer(Some(hwnd), 3);
        }
        Ok(())
    }

    #[test]
    fn pin_hotkey_locks_hover_or_manual_selection() -> Result<()> {
        let screen = RECT {
            left: 0,
            top: 0,
            right: 1000,
            bottom: 600,
        };
        let control = RECT {
            left: 40,
            top: 40,
            right: 400,
            bottom: 320,
        };
        for manual in [false, true] {
            let overlay = test_overlay(screen, screen, control)?;
            send_mouse(&overlay, WM_MOUSEMOVE, 100, 100);
            if manual {
                send_mouse(&overlay, WM_LBUTTONDOWN, 100, 100);
                send_mouse(&overlay, WM_MOUSEMOVE, 800, 300);
                send_mouse(&overlay, WM_LBUTTONUP, 800, 300);
            }
            let state = unsafe { overlay.state.as_ref() };
            let bounds = state.selection.borrow().selected().unwrap().bounds;
            assert_eq!(bounds == control, !manual);
            overlay.pin_selection();
            assert_eq!(state.selection.borrow().locked().unwrap().bounds, bounds);
            let mut event = MSG::default();
            assert!(
                unsafe { PeekMessageW(&mut event, None, WM_SNIP_DONE, WM_SNIP_DONE, PM_REMOVE) }
                    .as_bool()
            );
            assert_eq!(event.wParam.0, PIN_SELECTION);
        }
        Ok(())
    }

    #[test]
    fn more_panel_renders_the_recording_icon_without_exporting_it() -> Result<()> {
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()? };
        let _apartment = crate::ComApartment;
        let screen = RECT {
            left: 0,
            top: 0,
            right: 680,
            bottom: 400,
        };
        let overlay = test_overlay(screen, screen, screen)?;
        let state = unsafe { overlay.state.as_ref() };
        let mut settings = crate::settings::Settings::default();
        settings.extensions.ocr.pinned = false;
        overlay.set_extensions(
            &settings,
            [
                ("st.textpick", "截图取词"),
                ("st.translate", "AI 翻译"),
                ("st.qrcode", "二维码识别"),
                ("st.recording", "屏幕录制"),
                ("st.watermark", "水印"),
            ]
            .map(|(id, name)| crate::plugins::Shortcut {
                capability: crate::plugins::Capability::fixture(id),
                key: crate::settings::Settings::default().binding(id).capture,
                id: id.into(),
                name: name.into(),
                icon: crate::plugins::Profile::fixture(id).icon,
                pinned: false,
            })
            .to_vec(),
        );
        state.selection.borrow_mut().mode = SelectionMode::Locked(state.regions.fullscreen());
        let (surface, target) = output::surface_target(680, 400)?;
        let renderer = Renderer::from_target(target, &state.frame)?;
        for (light, name) in [(true, "light"), (false, "dark")] {
            overlay.set_appearance(if light {
                Appearance::Light
            } else {
                Appearance::Dark
            });
            state.activate(Action::More);
            let panel = state.editor.borrow().more.unwrap();
            let actions = state.actions.borrow().clone();
            let x = panel.rect.left + 22;
            let ys: Vec<_> = (panel.rect.top..panel.rect.bottom)
                .filter(|&y| panel.at(POINT { x, y }, &actions) == Some(Action::Plugin(3)))
                .collect();
            let y = ys[ys.len() / 2];
            state.move_to(POINT { x, y });
            renderer.draw(
                &state.frame,
                &state.selection.borrow(),
                &state.editor.borrow(),
                &state.regions,
                None,
                actions,
            )?;
            let mut preview = (*state.frame).clone();
            unsafe {
                surface.CopyPixels(std::ptr::null(), preview.width * 4, &mut preview.pixels)?
            };
            let i = ((y as usize) * 680 + x as usize) * 4;
            assert_eq!(&preview.pixels[i..i + 4], &[90, 88, 248, 255]);
            assert!(std::sync::Arc::ptr_eq(
                &overlay.image()?.unwrap(),
                &state.frame
            ));
            if let Some(dir) = std::env::var_os("ST_MORE_PREVIEW") {
                std::fs::write(
                    std::path::PathBuf::from(dir).join(format!("more-{name}.png")),
                    output::png_bytes(&preview)?,
                )?;
            }
            state.activate(Action::More);
        }
        Ok(())
    }

    #[test]
    fn more_panel_dismissal_preserves_selection_and_routes_clicks() -> Result<()> {
        let screen = RECT {
            left: 0,
            top: 0,
            right: 900,
            bottom: 620,
        };
        let overlay = test_overlay(screen, screen, screen)?;
        let state = unsafe { overlay.state.as_ref() };
        let plugins = ["st.recording", "st.watermark"]
            .map(|id| crate::plugins::Shortcut {
                capability: crate::plugins::Capability::fixture(id),
                key: crate::settings::Settings::default().binding(id).capture,
                id: id.into(),
                name: id.into(),
                icon: crate::plugins::Icon::Extension,
                pinned: false,
            })
            .to_vec();
        overlay.set_extensions(&Default::default(), plugins);
        send_mouse(&overlay, WM_LBUTTONDOWN, 100, 100);
        send_mouse(&overlay, WM_MOUSEMOVE, 800, 260);
        send_mouse(&overlay, WM_LBUTTONUP, 800, 260);
        let region = overlay.desktop_selection().unwrap();
        let layout = state
            .layout(&state.selection.borrow(), &state.editor.borrow())
            .unwrap();
        let y = (layout.bar.top + layout.bar.bottom) / 2;
        let button = |a| {
            (layout.bar.left..layout.bar.right)
                .find(|&x| layout.button_at(POINT { x, y }) == Some(a))
                .unwrap()
        };
        let x = button(Action::More);
        let click = |x: i32, y: i32| {
            send_mouse(&overlay, WM_LBUTTONDOWN, x as u16, y as u16);
            send_mouse(&overlay, WM_LBUTTONUP, x as u16, y as u16);
        };
        let key = |v: VIRTUAL_KEY| unsafe {
            SendMessageW(overlay.hwnd(), WM_KEYDOWN, Some(WPARAM(v.0 as usize)), None)
        };
        let event = || unsafe {
            let mut m = MSG::default();
            PeekMessageW(&mut m, None, WM_SNIP_DONE, WM_SNIP_DONE, PM_REMOVE)
                .as_bool()
                .then_some(m.wParam.0)
        };
        let panel = || state.editor.borrow().more.map(|m| m.rect);
        click(x + 3, y - 6);
        let rect = panel().unwrap();
        send_mouse(&overlay, WM_MOUSEMOVE, 10, 10);
        assert_eq!(panel(), Some(rect));
        click(x + 14, y);
        assert!(panel().is_none());
        click(x + 28, y + 7);
        assert_eq!(panel(), Some(rect));
        key(VK_ESCAPE);
        assert!(panel().is_none());
        click(x + 14, y);
        send_mouse(&overlay, WM_RBUTTONUP, 100, 110);
        assert!(panel().is_none());
        assert!(event().is_none());
        send_mouse(&overlay, WM_RBUTTONUP, 100, 110);
        assert_eq!(event(), Some(0));
        click(x + 14, y);
        click(button(Action::Draw(Tool::Pen)) + 8, y);
        assert_eq!(state.editor.borrow().tool, Some(Tool::Pen));
        assert!(panel().is_none());
        click(x + 14, y);
        send_mouse(&overlay, WM_LBUTTONDOWN, 200, 155);
        send_mouse(&overlay, WM_MOUSEMOVE, 500, 244);
        send_mouse(&overlay, WM_LBUTTONUP, 500, 244);
        assert!(panel().is_none());
        assert!(state.editor.borrow().marks.is_empty());
        click(x + 14, y);
        click(30, 30);
        assert_eq!(overlay.desktop_selection(), Some(region));
        assert_eq!(state.editor.borrow().tool, Some(Tool::Pen));
        assert!(event().is_none());
        click(x + 14, y);
        let row = panel().unwrap();
        let item_x = (row.left + 20) as u16;
        send_mouse(&overlay, WM_LBUTTONDOWN, item_x, (row.top + 20) as u16);
        send_mouse(&overlay, WM_LBUTTONUP, item_x, (row.bottom - 20) as u16);
        assert!(event().is_none());
        assert_eq!(panel(), Some(row));
        click(row.left + 20, row.top + 20);
        assert_eq!(event(), Some(PLUGIN_SELECTION));
        assert_eq!(overlay.take_plugin().as_deref(), Some("st.recording"));
        assert!(panel().is_none());
        click(x + 14, y);
        key(VK_UP);
        key(VK_RETURN);
        assert_eq!(event(), Some(PLUGIN_SELECTION));
        assert_eq!(overlay.take_plugin().as_deref(), Some("st.watermark"));
        click(x + 14, y);
        key(VK_F9);
        assert!(panel().is_none());
        assert_eq!(event(), Some(PLUGIN_SELECTION));
        assert_eq!(overlay.take_plugin().as_deref(), Some("st.recording"));
        click(x + 14, y);
        key(VK_ESCAPE);
        assert!(event().is_none());
        key(VK_ESCAPE);
        assert_eq!(event(), Some(0));
        Ok(())
    }

    #[test]
    fn interactive_shortcuts_require_plugins_and_use_desktop_pixels() -> Result<()> {
        let screen = RECT {
            left: -1200,
            top: -300,
            right: -200,
            bottom: 300,
        };
        for (vk, id) in [(VK_F9, "st.recording"), (VK_F8, "st.scroll")] {
            let overlay = test_overlay(screen, screen, screen)?;
            send_mouse(&overlay, WM_LBUTTONDOWN, 100, 100);
            send_mouse(&overlay, WM_MOUSEMOVE, 800, 300);
            send_mouse(&overlay, WM_LBUTTONUP, 800, 300);
            let key = || unsafe {
                SendMessageW(overlay.hwnd(), WM_KEYDOWN, Some(WPARAM(vk.0.into())), None);
                let mut event = MSG::default();
                PeekMessageW(&mut event, None, WM_SNIP_DONE, WM_SNIP_DONE, PM_REMOVE)
                    .as_bool()
                    .then_some(event.wParam.0)
            };
            assert_eq!(key(), None);
            overlay.set_extensions(
                &Default::default(),
                vec![crate::plugins::Shortcut {
                    capability: crate::plugins::Capability::fixture(id),
                    key: crate::settings::Settings::default().binding(id).capture,
                    icon: crate::plugins::Icon::Extension,
                    id: id.into(),
                    name: id.into(),
                    pinned: false,
                }],
            );
            assert_eq!(key(), Some(PLUGIN_SELECTION));
            assert_eq!(overlay.take_plugin().as_deref(), Some(id));
            assert_eq!(
                overlay.desktop_selection(),
                Some(RECT {
                    left: -1100,
                    top: -200,
                    right: -400,
                    bottom: 0,
                })
            );
        }
        Ok(())
    }

    #[test]
    fn text_pick_on_frozen_screen_and_region_leaves_the_image_intact() -> Result<()> {
        let screen = RECT {
            left: 0,
            top: 0,
            right: 1000,
            bottom: 600,
        };
        let overlay = test_overlay(screen, screen, screen)?;
        let state = unsafe { overlay.state.as_ref() };
        let key = |vk: VIRTUAL_KEY| unsafe {
            SendMessageW(overlay.hwnd(), WM_KEYDOWN, Some(WPARAM(vk.0.into())), None);
        };
        let request = || {
            let mut event = MSG::default();
            let received =
                unsafe { PeekMessageW(&mut event, None, WM_SNIP_DONE, WM_SNIP_DONE, PM_REMOVE) };
            received.as_bool().then_some(event.wParam.0)
        };
        key(VK_F6);
        assert_eq!(request(), None);
        overlay.set_extensions(
            &Default::default(),
            vec![crate::plugins::Shortcut {
                capability: crate::plugins::Capability::fixture("st.textpick"),
                key: crate::settings::Settings::default()
                    .binding("st.textpick")
                    .capture,
                icon: crate::plugins::Profile::fixture("st.textpick").icon,
                id: "st.textpick".into(),
                name: "截图取词".into(),
                pinned: true,
            }],
        );
        key(VK_F6);
        assert_eq!(request(), Some(TEXT_PICK));
        let (old, full) = overlay.start_text_pick_with(|| Ok(None))?;
        assert_eq!((full.width, full.height), (1000, 600));
        state.render()?;
        key(VK_ESCAPE);
        assert!(state.text_pick.borrow().is_none());
        assert_eq!(request(), None);
        send_mouse(&overlay, WM_LBUTTONDOWN, 100, 100);
        send_mouse(&overlay, WM_MOUSEMOVE, 800, 300);
        send_mouse(&overlay, WM_LBUTTONUP, 800, 300);
        let layout = state
            .layout(&state.selection.borrow(), &state.editor.borrow())
            .unwrap();
        let y = (layout.bar.top + layout.bar.bottom) / 2;
        let x = (layout.bar.left..layout.bar.right)
            .find(|&x| layout.button_at(POINT { x, y }) == Some(Action::Plugin(0)))
            .unwrap();
        send_mouse(&overlay, WM_LBUTTONDOWN, x as u16, y as u16);
        send_mouse(&overlay, WM_LBUTTONUP, x as u16, y as u16);
        assert_eq!(request(), Some(TEXT_PICK));
        let (id, region) = overlay.start_text_pick_with(|| Ok(None))?;
        assert_eq!((region.width, region.height), (700, 200));
        let bytes = r#"{"lines":[[[10,10,60,30,false,"Hello"],[70,10,120,30,true,"world"]],[[10,45,30,65,false,"中"],[30,45,50,65,false,"文"]]]}"#.as_bytes();
        overlay.text_pick_ready(id, crate::plugins::LayoutReply::parse(bytes, 700, 200));
        overlay.text_pick_ready(old, crate::plugins::LayoutReply::parse(&[], 700, 200));
        let text = || state.text_pick.borrow().as_ref().unwrap().text();
        send_mouse(&overlay, WM_LBUTTONDOWN, 125, 120);
        send_mouse(&overlay, WM_LBUTTONUP, 125, 120);
        assert_eq!(text(), "Hello");
        send_mouse(&overlay, WM_LBUTTONDBLCLK, 125, 120);
        send_mouse(&overlay, WM_LBUTTONUP, 125, 120);
        assert_eq!(text(), "Hello world");
        send_mouse(&overlay, WM_LBUTTONDOWN, 144, 155);
        send_mouse(&overlay, WM_MOUSEMOVE, 131, 120);
        send_mouse(&overlay, WM_LBUTTONUP, 131, 120);
        assert_eq!(text(), "llo world\r\n中文");
        state.render()?;
        key(VK_ESCAPE);
        assert!(state.text_pick.borrow().is_none());
        assert_eq!(request(), None);
        assert_eq!(overlay.image()?.unwrap().pixels, region.pixels);
        let (id, _) = overlay.start_text_pick_with(|| Ok(None))?;
        overlay.text_pick_ready(id, crate::plugins::LayoutReply::parse(bytes, 700, 200));
        send_mouse(&overlay, WM_LBUTTONDOWN, 110, 120);
        send_mouse(&overlay, WM_MOUSEMOVE, 149, 155);
        send_mouse(&overlay, WM_LBUTTONUP, 149, 155);
        let mut clipboard = String::new();
        state.copy_picked_text(textpick::CopyMode::Exit, |value| {
            clipboard = value.to_owned();
            Ok(())
        })?;
        assert_eq!(clipboard, "Hello world\r\n中文");
        assert_eq!(request(), Some(0));
        Ok(())
    }

    #[cfg(st_channel = "dev")]
    #[test]
    #[ignore = "requires ST_DEV_TEST_CONFIG and synthetic ST_TEXT_PICK_FIXTURE"]
    fn local_text_pick_preview() -> Result<()> {
        let (Ok(config), Ok(fixture)) = (
            std::env::var("ST_DEV_TEST_CONFIG"),
            std::env::var("ST_TEXT_PICK_FIXTURE"),
        ) else {
            return Ok(());
        };
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        }
        let _apartment = crate::ComApartment;
        crate::plugins::configure(&["st".into(), "--dev-plugins".into(), config])?;
        let manager = crate::plugins::Manager::load()?;
        let mut frame = output::decode_image(&std::fs::read(fixture)?, image::ImageFormat::Png)?;
        let overlay = test_overlay(frame.bounds, frame.bounds, frame.bounds)?;
        overlay.set_extensions(&Default::default(), manager.shortcuts(&Default::default()));
        let (id, _) = overlay
            .start_text_pick("st.textpick", &manager.recognition(&Default::default()))?
            .unwrap();
        overlay.text_pick_ready(
            id,
            manager.text_layout(
                "st.textpick",
                frame.clone(),
                manager.recognition(&Default::default()),
            ),
        );
        let state = unsafe { overlay.state.as_ref() };
        send_mouse(&overlay, WM_LBUTTONDOWN, 107, 100);
        send_mouse(&overlay, WM_MOUSEMOVE, 430, 165);
        send_mouse(&overlay, WM_LBUTTONUP, 430, 165);
        let pick = state.text_pick.borrow();
        let pick = pick.as_ref().unwrap();
        assert_eq!(
            pick.text().to_lowercase(),
            "hello world\r\n这是测试文字，支持复制"
        );
        let (surface, target) = output::surface_target(frame.width, frame.height)?;
        let renderer = Renderer::from_target(target, &frame)?;
        pick.draw(&renderer, &state.regions)?;
        if let Some(path) = std::env::var_os("ST_TEXT_PICK_PREVIEW") {
            unsafe {
                surface.CopyPixels(std::ptr::null(), frame.width * 4, &mut frame.pixels)?;
            }
            std::fs::write(path, output::png_bytes(&frame)?)?;
        }
        Ok(())
    }

    #[test]
    fn clicking_translation_posts_the_configured_plugin_for_the_selected_region() -> Result<()> {
        let screen = RECT {
            left: 0,
            top: 0,
            right: 1000,
            bottom: 600,
        };
        let overlay = test_overlay(screen, screen, screen)?;
        overlay.set_extensions(
            &Default::default(),
            ["st.qrcode", "st.translate", "st.textpick"]
                .map(|id| crate::plugins::Shortcut {
                    capability: crate::plugins::Capability::fixture(id),
                    key: crate::settings::Settings::default().binding(id).capture,
                    icon: crate::plugins::Profile::fixture(id).icon,
                    id: id.into(),
                    name: id.into(),
                    pinned: true,
                })
                .to_vec(),
        );
        send_mouse(&overlay, WM_LBUTTONDOWN, 100, 100);
        send_mouse(&overlay, WM_MOUSEMOVE, 800, 300);
        send_mouse(&overlay, WM_LBUTTONUP, 800, 300);
        let state = unsafe { overlay.state.as_ref() };
        let layout = state
            .layout(&state.selection.borrow(), &state.editor.borrow())
            .unwrap();
        let y = (layout.bar.top + layout.bar.bottom) / 2;
        let position = |action| {
            (layout.bar.left..layout.bar.right)
                .find(|&x| layout.button_at(POINT { x, y }) == Some(action))
                .unwrap()
        };
        let x = position(Action::Plugin(1));
        assert!(position(Action::Plugin(2)) < position(Action::Recognize));
        assert!(position(Action::Recognize) < x && x < position(Action::Plugin(0)));
        if let Some(path) = std::env::var_os("ST_EXTENSION_TOOLBAR_PREVIEW") {
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()? };
            let _apartment = crate::ComApartment;
            let (surface, target) = output::surface_target(state.frame.width, state.frame.height)?;
            let renderer = Renderer::from_target(target, &state.frame)?;
            renderer.draw(
                &state.frame,
                &state.selection.borrow(),
                &state.editor.borrow(),
                &state.regions,
                None,
                state.actions.borrow().clone(),
            )?;
            let bar = layout.bar;
            let mut preview = Frame {
                bounds: bar,
                width: (bar.right - bar.left) as u32,
                height: (bar.bottom - bar.top) as u32,
                pixels: Vec::new(),
            };
            preview
                .pixels
                .resize((preview.width * preview.height * 4) as usize, 0);
            let area = windows::Win32::Graphics::Imaging::WICRect {
                X: bar.left,
                Y: bar.top,
                Width: preview.width as i32,
                Height: preview.height as i32,
            };
            unsafe {
                surface.CopyPixels(&area, preview.width * 4, &mut preview.pixels)?;
            }
            std::fs::write(path, output::png_bytes(&preview)?)?;
        }
        send_mouse(&overlay, WM_LBUTTONDOWN, x as u16, y as u16);
        send_mouse(&overlay, WM_LBUTTONUP, x as u16, y as u16);
        let mut msg = MSG::default();
        assert!(
            unsafe { PeekMessageW(&mut msg, None, WM_SNIP_DONE, WM_SNIP_DONE, PM_REMOVE) }
                .as_bool()
        );
        assert_eq!(msg.wParam.0, PLUGIN_SELECTION);
        assert_eq!(msg.lParam.0, overlay.hwnd().0 as isize);
        assert_eq!(overlay.take_plugin().as_deref(), Some("st.translate"));
        let image = overlay.image()?.unwrap();
        assert_eq!((image.width, image.height), (700, 200));
        Ok(())
    }

    #[test]
    fn delayed_controls_refine_hover_and_preserve_explicit_layer() -> Result<()> {
        let screen = RECT {
            left: 0,
            top: 0,
            right: 320,
            bottom: 200,
        };
        let window = RECT {
            left: 10,
            top: 10,
            right: 300,
            bottom: 190,
        };
        let control = RECT {
            left: 20,
            top: 20,
            right: 240,
            bottom: 140,
        };
        let detail = RECT {
            left: 30,
            top: 30,
            right: 90,
            bottom: 60,
        };
        let point = POINT { x: 42, y: 45 };
        for tab in [false, true] {
            let overlay = test_overlay(screen, window, control)?;
            let state = unsafe { overlay.state.as_ref() };
            state.move_to(point);
            assert_eq!(state.selection.borrow().selected().unwrap().bounds, control);
            if tab {
                assert!(state.selection.borrow_mut().cycle(false));
            }
            state
                .scan
                .replace(ScanState::Active(state.regions.queued_control(detail)));
            unsafe {
                SendMessageW(overlay.hwnd(), WM_CONTROLS_READY, None, None);
            }
            let mut selection = state.selection.borrow_mut();
            assert_eq!(
                selection.selected().unwrap().bounds,
                if tab { window } else { detail }
            );
            assert_eq!(selection.layers.len(), 4);
            assert!(selection.cycle(tab));
            assert_eq!(selection.selected().unwrap().bounds, control);
        }
        Ok(())
    }

    #[test]
    fn delayed_controls_cannot_change_a_drag_locked_region_or_picker() -> Result<()> {
        let screen = RECT {
            left: 0,
            top: 0,
            right: 320,
            bottom: 200,
        };
        let window = RECT {
            left: 10,
            top: 10,
            right: 300,
            bottom: 190,
        };
        let control = RECT {
            left: 20,
            top: 20,
            right: 240,
            bottom: 140,
        };
        let detail = RECT {
            left: 30,
            top: 30,
            right: 90,
            bottom: 60,
        };
        let point = POINT { x: 42, y: 45 };
        let overlay = test_overlay(screen, window, control)?;
        let state = unsafe { overlay.state.as_ref() };
        state.move_to(point);
        let late = || {
            let before = state.selection.borrow().selected();
            state
                .scan
                .replace(ScanState::Active(state.regions.queued_control(detail)));
            unsafe {
                SendMessageW(overlay.hwnd(), WM_CONTROLS_READY, None, None);
            }
            assert!(matches!(*state.scan.borrow(), ScanState::Finished));
            assert_eq!(state.selection.borrow().selected(), before);
            assert_eq!(state.regions.layers_at(point)[0].bounds, control);
        };
        state.press(point, false);
        late();
        state.move_to(POINT { x: 183, y: 98 });
        late();
        state.release(POINT { x: 183, y: 98 });
        late();
        state.editor.borrow_mut().magnifier = Mode::Picker;
        state.selection.borrow_mut().mode = SelectionMode::Hover;
        late();
        Ok(())
    }

    #[test]
    fn window_messages_switch_lock_and_drag_regions() -> Result<()> {
        let screen = RECT {
            left: 0,
            top: 0,
            right: 320,
            bottom: 200,
        };
        let window = RECT {
            left: 20,
            top: 20,
            right: 275,
            bottom: 175,
        };
        let control = RECT {
            left: 35,
            top: 45,
            right: 100,
            bottom: 80,
        };
        let overlay = test_overlay(screen, window, control)?;
        let state = unsafe { overlay.state.as_ref() };

        let ime_context = || unsafe {
            use windows::Win32::UI::Input::Ime::{ImmGetContext, ImmReleaseContext};
            let context = ImmGetContext(overlay.hwnd());
            if !context.is_invalid() {
                let _ = ImmReleaseContext(overlay.hwnd(), context);
            }
            context
        };
        assert!(ime_context().is_invalid());
        // The default context can be absent on systems without IME support.
        set_ime(overlay.hwnd(), true);
        let default_ime = ime_context();
        set_ime(overlay.hwnd(), false);
        let shortcut = |key: VIRTUAL_KEY| {
            let mut msg = MSG {
                hwnd: overlay.hwnd(),
                message: WM_KEYDOWN,
                wParam: WPARAM(key.0 as usize),
                ..Default::default()
            };
            let direct = overlay.prepare_shortcut(&mut msg);
            unsafe {
                DispatchMessageW(&msg);
            }
            direct
        };
        assert!(!overlay.prepare_shortcut(&mut MSG {
            message: WM_KEYDOWN,
            wParam: WPARAM(VK_C.0 as usize),
            ..Default::default()
        }));
        assert!(shortcut(VK_M));
        assert_eq!(state.editor.borrow().magnifier, Mode::Live);
        assert!(shortcut(VK_H));
        assert_eq!(state.editor.borrow().color_format, ColorFormat::Rgb);
        for _ in 0..3 {
            assert!(shortcut(VK_H));
        }
        assert!(shortcut(VK_M));
        assert_eq!(state.editor.borrow().magnifier, Mode::Off);

        send_mouse(&overlay, WM_MOUSEMOVE, 45, 55);
        assert_eq!(state.selection.borrow().selected().unwrap().bounds, control);
        unsafe {
            SendMessageW(
                overlay.hwnd(),
                WM_KEYDOWN,
                Some(WPARAM(VK_TAB.0 as usize)),
                None,
            )
        };
        assert_eq!(state.selection.borrow().selected().unwrap().bounds, window);
        // Crossing a control boundary while staying in the window preserves the expanded level.
        send_mouse(&overlay, WM_MOUSEMOVE, 110, 95);
        assert_eq!(state.selection.borrow().selected().unwrap().bounds, window);
        send_mouse(&overlay, WM_LBUTTONDOWN, 110, 95);
        send_mouse(&overlay, WM_LBUTTONUP, 110, 95);
        send_mouse(&overlay, WM_MOUSEMOVE, 300, 80);
        assert_eq!(state.selection.borrow().selected().unwrap().bounds, window);
        assert!(state.selection.borrow_mut().cycle(true));
        assert_eq!(state.selection.borrow().selected().unwrap().bounds, screen);

        // Cross the compact panel's edge without changing the hovered window.
        state.selection.borrow_mut().mode = SelectionMode::Hover;
        assert!(state.move_to(POINT { x: 35, y: 160 }));
        assert!(state.move_to(POINT { x: 120, y: 100 }));
        let image = overlay.image()?.unwrap();
        assert_eq!(image.bounds, screen);
        assert!(std::sync::Arc::ptr_eq(&image, &state.frame));
        assert!(state.selection.borrow_mut().lock());

        send_mouse(&overlay, WM_LBUTTONDOWN, 120, 100);
        send_mouse(&overlay, WM_MOUSEMOVE, 50, 50);
        send_mouse(&overlay, WM_LBUTTONUP, 50, 50);
        let selected = state.selection.borrow().selected().unwrap();
        assert_eq!(
            selected,
            Region {
                kind: RegionKind::Manual,
                bounds: RECT {
                    left: 50,
                    top: 50,
                    right: 120,
                    bottom: 100
                },
            }
        );
        assert!(!state.selection.borrow_mut().cycle(false));
        send_mouse(&overlay, WM_LBUTTONDOWN, 120, 100);
        send_mouse(&overlay, WM_MOUSEMOVE, 136, 111);
        send_mouse(&overlay, WM_LBUTTONUP, 136, 111);
        let resized = state.selection.borrow().locked().unwrap().bounds;
        assert_eq!((resized.right, resized.bottom), (136, 111));

        let layout = state
            .layout(&state.selection.borrow(), &state.editor.borrow())
            .unwrap();
        let toolbar_y = (layout.bar.top + layout.bar.bottom) / 2;
        let click_tool = |action| {
            let x = (layout.bar.left..layout.bar.right)
                .find(|&x| layout.button_at(POINT { x, y: toolbar_y }) == Some(action))
                .unwrap() as u16;
            send_mouse(&overlay, WM_LBUTTONDOWN, x, toolbar_y as u16);
            send_mouse(&overlay, WM_LBUTTONUP, x, toolbar_y as u16);
        };
        click_tool(Action::Draw(Tool::Rectangle));
        send_mouse(&overlay, WM_LBUTTONDOWN, 65, 65);
        send_mouse(&overlay, WM_MOUSEMOVE, 115, 90);
        send_mouse(&overlay, WM_LBUTTONUP, 115, 90);
        assert_eq!(state.editor.borrow().marks.len(), 1);
        click_tool(Action::Undo);
        assert!(state.editor.borrow().marks.is_empty());
        state.activate(Action::Redo);
        assert_eq!(state.editor.borrow().marks.len(), 1);
        state.activate(Action::Clear);
        assert!(state.editor.borrow().marks.is_empty());
        click_tool(Action::Undo);
        assert_eq!(state.editor.borrow().marks.len(), 1);

        let click_option = |choice| {
            let row = state
                .layout(&state.selection.borrow(), &state.editor.borrow())
                .unwrap();
            let r = row.bounds();
            let p = (r.top..r.bottom)
                .flat_map(|y| (r.left..r.right).map(move |x| POINT { x, y }))
                .find(|&p| row.button_at(p) == Some(Action::Style(choice)))
                .unwrap();
            send_mouse(&overlay, WM_LBUTTONDOWN, p.x as u16, p.y as u16);
            send_mouse(&overlay, WM_LBUTTONUP, p.x as u16, p.y as u16);
        };
        // The very first press inside an unfilled shape must move it, even
        // while its drawing tool is still active.
        assert_eq!(state.editor.borrow().tool, Some(Tool::Rectangle));
        assert_eq!(state.cursor_at(POINT { x: 80, y: 75 })?, unsafe {
            LoadCursorW(None, IDC_SIZEALL)?
        });
        send_mouse(&overlay, WM_LBUTTONDOWN, 80, 75);
        send_mouse(&overlay, WM_MOUSEMOVE, 83, 78);
        send_mouse(&overlay, WM_LBUTTONUP, 83, 78);
        assert_eq!(state.editor.borrow().object, Some(0));
        assert!(state.editor.borrow().tool.is_none());
        click_option(Choice::Fill);
        assert!(state.editor.borrow().marks[0].style().fill);
        assert_eq!(state.editor.borrow().marks[0].bounds().left, 68);
        assert_eq!(state.cursor_at(POINT { x: 68, y: 68 })?, unsafe {
            LoadCursorW(None, IDC_SIZENWSE)?
        });
        send_mouse(&overlay, WM_LBUTTONDOWN, 68, 68);
        send_mouse(&overlay, WM_LBUTTONUP, 60, 61);
        let expanded = RECT {
            left: 60,
            top: 61,
            right: 118,
            bottom: 93,
        };
        assert_eq!(state.editor.borrow().marks[0].bounds(), expanded);
        send_mouse(&overlay, WM_LBUTTONDOWN, 89, 61);
        send_mouse(&overlay, WM_LBUTTONUP, 99, 65);
        assert_eq!(
            state.editor.borrow().marks[0].bounds(),
            RECT {
                top: 65,
                ..expanded
            }
        );
        state.activate(Action::Undo);
        assert_eq!(state.editor.borrow().marks[0].bounds(), expanded);
        send_mouse(&overlay, WM_LBUTTONDOWN, 81, 74);
        send_mouse(&overlay, WM_LBUTTONUP, 81, 74);
        assert_eq!(state.editor.borrow().object, Some(0));
        send_mouse(&overlay, WM_LBUTTONDOWN, 125, 101);
        send_mouse(&overlay, WM_LBUTTONUP, 125, 101);
        assert_eq!(state.editor.borrow().object, None);
        assert_eq!(state.selection.borrow().locked().unwrap().bounds, resized);
        click_tool(Action::Draw(Tool::Arrow));
        click_option(Choice::Variant(Tool::Line));
        click_option(Choice::Width(6));
        click_option(Choice::Color(3));
        assert_eq!(state.editor.borrow().tool, Some(Tool::Line));
        assert_eq!(state.editor.borrow().style().width, 6);
        assert_eq!(state.editor.borrow().style().rgb, [55, 145, 255]);
        click_tool(Action::Draw(Tool::Pen));
        click_option(Choice::Variant(Tool::Highlighter));
        assert_eq!(state.editor.borrow().style(), Style::highlighter());
        click_tool(Action::Draw(Tool::Text));
        click_option(Choice::Font(32));
        assert_eq!(state.editor.borrow().style().font_size, 32);
        assert!(ime_context().is_invalid());
        send_mouse(&overlay, WM_LBUTTONDOWN, 89, 82);
        send_mouse(&overlay, WM_LBUTTONUP, 89, 82);
        assert_eq!(ime_context(), default_ime);
        for k in [VK_C, VK_M, VK_H, VK_PROCESSKEY] {
            assert!(!shortcut(k));
        }
        assert_eq!(state.editor.borrow().magnifier, Mode::Off);
        assert!(state.editor.borrow().text_draft().is_some());
        assert_eq!(state.editor.borrow().caret_visible, Some(true));
        let key = |message, key: VIRTUAL_KEY| unsafe {
            SendMessageW(overlay.hwnd(), message, Some(WPARAM(key.0 as usize)), None)
        };
        unsafe {
            SendMessageW(overlay.hwnd(), WM_TIMER, Some(WPARAM(CARET_TIMER)), None);
        }
        assert_eq!(state.editor.borrow().caret_visible, Some(false));
        key(WM_CHAR, VK_A);
        assert_eq!(state.editor.borrow().caret_visible, Some(true));
        key(WM_KEYDOWN, VK_ESCAPE);
        assert!(ime_context().is_invalid());
        assert!(state.editor.borrow().text_draft().is_none());
        assert_eq!(state.editor.borrow().caret_visible, None);
        send_mouse(&overlay, WM_LBUTTONDOWN, 89, 82);
        send_mouse(&overlay, WM_LBUTTONUP, 89, 82);
        key(WM_IME_CHAR, VIRTUAL_KEY('中' as u16));
        // DefWindowProc may queue the resulting Unicode character.
        unsafe {
            let mut msg = MSG::default();
            if PeekMessageW(&mut msg, Some(overlay.hwnd()), WM_CHAR, WM_CHAR, PM_REMOVE).as_bool() {
                assert_eq!(msg.wParam.0, '中' as usize);
                DispatchMessageW(&msg);
            }
        }
        assert!(state.editor.borrow().text_draft().unwrap().visible());
        key(WM_KEYDOWN, VK_RETURN);
        assert!(ime_context().is_invalid());
        assert_eq!(state.editor.borrow().marks.len(), 2);
        send_mouse(&overlay, WM_LBUTTONDOWN, 99, 73);
        send_mouse(&overlay, WM_LBUTTONUP, 99, 73);
        send_mouse(&overlay, WM_LBUTTONDBLCLK, 99, 73);
        send_mouse(&overlay, WM_LBUTTONUP, 99, 73);
        assert_eq!(ime_context(), default_ime);
        assert_eq!(
            state.editor.borrow().draft.as_ref().unwrap().replacement,
            Some(1)
        );
        key(WM_CHAR, VK_B);
        key(WM_KEYDOWN, VK_RETURN);
        assert!(ime_context().is_invalid());
        key(WM_KEYDOWN, VK_DELETE);
        assert_eq!(state.editor.borrow().marks.len(), 1);
        state.activate(Action::Undo);
        assert!(state.editor.borrow().marks[1].is_text());
        state.activate(Action::Redo);
        click_tool(Action::Draw(Tool::Mosaic));
        let inside = POINT { x: 82, y: 79 };
        let ring = state.cursor_at(inside)?;
        assert_eq!(Some(ring), state.mosaic_cursors.get(14));
        click_option(Choice::Tile(20));
        assert_eq!(state.editor.borrow().style().width, 20);
        assert_ne!(ring, state.cursor_at(inside)?);
        assert_eq!(Some(state.cursor_at(inside)?), state.mosaic_cursors.get(20));
        assert_eq!(
            state.cursor_at(POINT {
                x: layout.bar.left + 10,
                y: toolbar_y
            })?,
            unsafe { LoadCursorW(None, IDC_ARROW)? }
        );
        assert_ne!(
            state.cursor_at(POINT {
                x: resized.left,
                y: resized.top
            })?,
            state.cursor_at(inside)?
        );
        assert_eq!(state.cursor_at(POINT { x: 5, y: 5 })?, unsafe {
            LoadCursorW(None, IDC_CROSS)?
        });
        assert_eq!(state.editor.borrow().marks.len(), 1);
        send_mouse(&overlay, WM_LBUTTONDOWN, 82, 79);
        send_mouse(&overlay, WM_LBUTTONUP, 82, 79);
        assert!(state.editor.borrow().marks[1].is_dab());
        send_mouse(&overlay, WM_LBUTTONDBLCLK, 82, 79);
        send_mouse(&overlay, WM_LBUTTONUP, 112, 81);
        assert_eq!(state.editor.borrow().marks[2].tool(), Tool::Mosaic);
        assert!(!state.editor.borrow().marks[2].is_dab());
        click_option(Choice::Variant(Tool::MosaicRect));
        assert_eq!(state.cursor_at(inside)?, unsafe {
            LoadCursorW(None, IDC_CROSS)?
        });
        send_mouse(&overlay, WM_LBUTTONDOWN, 82, 79);
        send_mouse(&overlay, WM_LBUTTONUP, 110, 96);
        assert_eq!(state.editor.borrow().marks[3].tool(), Tool::MosaicRect);
        click_option(Choice::Variant(Tool::Mosaic));
        assert_eq!(Some(state.cursor_at(inside)?), state.mosaic_cursors.get(20));
        for _ in 0..3 {
            state.activate(Action::Undo);
        }
        assert_eq!(state.editor.borrow().marks.len(), 1);

        assert!(shortcut(VK_C));
        assert!(state.picking());
        assert_eq!(Some(state.cursor_at(inside)?), state.eyedropper);
        assert_eq!(
            state.selection.borrow().locked(),
            Some(state.regions.fullscreen())
        );
        assert_eq!(state.selection.borrow().level(), None);
        for k in [VK_TAB, VK_RIGHT, VK_H, VK_M, VK_C] {
            key(WM_KEYDOWN, k);
        }
        send_mouse(&overlay, WM_MOUSEMOVE, 45, 55);
        assert_eq!(state.editor.borrow().pointer, Some(POINT { x: 45, y: 55 }));
        assert_eq!(
            state.selection.borrow().locked(),
            Some(state.regions.fullscreen())
        );
        assert!(state.picking());
        assert_eq!(state.editor.borrow().color_format, ColorFormat::Hex);
        key(WM_KEYDOWN, VK_SHIFT);
        key(WM_KEYUP, VK_SHIFT);
        assert_eq!(state.editor.borrow().color_format, ColorFormat::Rgb);
        // The test overlay has a null host. Its close request goes to this thread.
        let take_close = || unsafe {
            let mut msg = MSG::default();
            if !PeekMessageW(&mut msg, None, WM_SNIP_DONE, WM_SNIP_DONE, PM_REMOVE).as_bool() {
                return false;
            }
            assert_eq!(msg.wParam.0, 0);
            assert_eq!(msg.lParam.0, overlay.hwnd().0 as isize);
            true
        };
        assert!(!take_close());
        let pixel = POINT { x: 45, y: 55 };
        assert!(
            state
                .copy_color_with(pixel, |_| Err(Error::from(E_FAIL)))
                .is_err()
        );
        assert!(!take_close());
        state.copy_color_with(pixel, |value| {
            assert_eq!(value, "RGB(255, 255, 255)");
            Ok(())
        })?;
        assert!(take_close());
        assert!(!take_close());
        send_mouse(&overlay, WM_RBUTTONUP, 45, 55);
        assert!(take_close());
        Ok(())
    }

    pub(super) fn send_mouse(overlay: &Overlay, message: u32, x: u16, y: u16) {
        let coordinates = (isize::from(y as i16) << 16) | isize::from(x as i16);
        unsafe {
            SendMessageW(overlay.hwnd(), message, None, Some(LPARAM(coordinates)));
        }
    }
}
