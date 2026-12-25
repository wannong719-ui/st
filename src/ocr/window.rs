use super::Frame;
use crate::{
    pin::Surface,
    popup::{self, Anchor, Font, Style},
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};
use windows::{
    Win32::{
        Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM},
        Graphics::Gdi::*,
        UI::{
            Controls::{
                DRAWITEMSTRUCT, EM_SETLIMITTEXT, EM_SETREADONLY, EM_SETSEL, ODS_DISABLED,
                ODS_FOCUS, ODS_NOFOCUSRECT, ODS_SELECTED, WM_MOUSELEAVE,
            },
            Input::KeyboardAndMouse::*,
            Shell::{DefSubclassProc, SetWindowSubclass},
            WindowsAndMessaging::*,
        },
    },
    core::{Error, PCWSTR, Result, w},
};

mod editor;
mod image;
use editor::ImageEditor;
pub use editor::edit_image;
mod layout;
mod selection;
mod translation;
use layout::{Layout, Mode};
pub(crate) use translation::{PickedTranslation, TranslationRequest};
use translation::{Status, Translation};
#[cfg(test)]
mod tests;
use image::Zoom;

const CLASS: PCWSTR = w!("StOcrResult");
thread_local! {
    static OPEN_RESULTS: Cell<usize> = const { Cell::new(0) };
}

pub(crate) fn has_results() -> bool {
    OPEN_RESULTS.get() != 0
}

const EDIT: usize = 10;
const COPY: usize = 11;
const SAVE: usize = 12;
const PIN: usize = 13;
const TRANSLATE: usize = 14;
const BACK: usize = 21;
const SOURCE: usize = 22;
const SWAP: usize = 23;
const TARGET: usize = 24;
const OUTPUT: usize = 25;
const CONFIGURE: usize = 26;
const RETRY: usize = 27;
const PIN_IMAGE: usize = 28;
const IMAGE_SETTINGS: usize = 29;
const REGENERATE: usize = 30;
const SHUFFLE: usize = 31;
const SETUP_MESSAGE: &str = "请先配置翻译扩展\r\n\r\n点击「去配置」，按扩展说明填写所需选项。\r\n\r\n保存后点击「重新翻译」，无需再次截图。";

const SMALLER: usize = 15;
const ACTUAL: usize = 16;
const LARGER: usize = 17;
const FIT: usize = 18;
const LAYOUT: usize = 20;
const HEADER: i32 = 56;
const FOOTER: i32 = 72;
const FEEDBACK: usize = 1;

struct ImageActions {
    variation: Option<u32>,
    output: Arc<Frame>,
    options: Rc<RefCell<crate::settings::Settings>>,
}

pub struct View {
    text_extensions: Vec<(String, String)>,
    translator: Option<String>,
    editor: Option<Box<ImageEditor>>,
    actions: Option<ImageActions>,
    pub image_source: Option<(String, Arc<Frame>)>,
    pub image: Option<Arc<Frame>>,
    translate: bool,
    image_translation: bool,
    label: &'static str,
    light: bool,
}

impl View {
    pub fn with_text_extensions(
        mut self,
        manager: &crate::plugins::Manager,
        settings: &crate::settings::Settings,
    ) -> Self {
        self.text_extensions = manager.text_extensions(settings);
        self.translator = manager.translator(settings);
        self
    }

    fn compact(&self) -> bool {
        self.image.is_none() && !self.translate
    }

    fn displayed(&self) -> Option<Arc<Frame>> {
        self.editor
            .as_ref()
            .and_then(|editor| editor.display())
            .or_else(|| self.image.clone())
    }

    pub fn recognition(light: bool, image: Arc<Frame>, translate: bool) -> Self {
        Self {
            image: Some(image),
            translate,
            ..Self::plain(light)
        }
    }

    pub fn plugin(
        manager: &crate::plugins::Manager,
        settings: &crate::settings::Settings,
        id: &str,
        image: Option<Arc<Frame>>,
    ) -> Self {
        let light = settings.appearance.light();
        let mut view = Self::plain(light);
        if manager.outputs_image(id) {
            view.label = "图片处理";
            view.image_source = image
                .filter(|_| manager.configurable(id))
                .map(|src| (id.to_owned(), src));
        } else if manager.is(id, crate::plugins::Capability::Translate) {
            view.translator = Some(id.into());
            view.label = "翻译结果";
            view.image_translation = image.is_some() && manager.configurable(id);
            view.translate = view.image_translation;
            view.image = image;
        } else if let Some(frame) = image
            && (manager.is(id, crate::plugins::Capability::Textpick) || manager.is_engine(id))
        {
            return Self::recognition(light, frame, manager.can_translate(settings))
                .with_text_extensions(manager, settings);
        }
        view
    }

    pub fn plain(light: bool) -> Self {
        Self {
            image: None,
            text_extensions: Vec::new(),
            translator: None,
            actions: None,
            editor: None,
            image_source: None,
            translate: false,
            image_translation: false,
            label: "识别结果",
            light,
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Pending,
    Setup,
    Ready,
    Failed,
}

struct State {
    view: View,
    style: RefCell<Style>,
    phase: Cell<Phase>,
    translation: Translation,
    selection: selection::Selection,
    output_selection: selection::Selection,
    pinned: Cell<bool>,
    copied: Cell<bool>,
    hover: Cell<usize>,
    count: Cell<usize>,
    zoom: Zoom,
    mode: Cell<Mode>,
    ratio: Cell<Option<f32>>,
    divider_drag: Cell<Option<i32>>,
    buffer: RefCell<Option<Surface>>,
}

impl State {
    fn layout(&self, hwnd: HWND) -> Layout {
        let mut r = RECT::default();
        unsafe {
            let _ = GetClientRect(hwnd, &mut r);
        }
        let style = self.style.borrow();
        let dip = |v: i32| (v as f32 / style.scale).round() as i32;
        let width = dip(r.right);
        let height = dip(r.bottom);
        if self.view.actions.is_some() {
            return Layout {
                width,
                height,
                x: 0,
                y: 0,
                viewport: RECT {
                    left: 0,
                    top: style.px(HEADER),
                    right: r.right
                        - style.px(if self.view.editor.is_some() {
                            editor::WIDTH
                        } else {
                            0
                        }),
                    bottom: r.bottom - style.px(FOOTER),
                },
            };
        }
        Layout::new(
            width,
            height,
            style.scale,
            self.view.image.as_deref(),
            if self.translation.active() {
                Mode::Text
            } else {
                self.mode.get()
            },
            self.ratio.get(),
        )
    }

    fn set_mode(&self, hwnd: HWND, mode: Mode) -> Result<()> {
        self.mode.set(mode);
        self.ratio.set(None);
        self.divider_drag.set(None);
        self.position(hwnd)
    }

    fn position(&self, hwnd: HWND) -> Result<()> {
        let layout = self.layout(hwnd);
        let Layout {
            width: w,
            height: h,
            x,
            y,
            viewport,
        } = layout;
        let scale = self.style.borrow().scale;
        let px = |v: i32| (v as f32 * scale).round() as i32;
        let comparing = self.translation.active();
        let setup = self.phase.get() == Phase::Setup || self.translation.needs_setup();
        let show_image = self.view.image.is_some() && self.mode.get() != Mode::Text && !comparing;
        if show_image && let Some(img) = &self.view.displayed() {
            self.zoom.constrain(img, viewport, px(20));
        }
        let place = |id: usize, l: i32, t: i32, width: i32, height: i32| -> Result<()> {
            unsafe {
                if let Ok(child) = GetDlgItem(Some(hwnd), id as i32) {
                    let show = height > 0
                        && match id {
                            SMALLER..=FIT => show_image,
                            LAYOUT => !comparing,
                            BACK..=OUTPUT => comparing,
                            TRANSLATE if self.view.image_translation => {
                                self.phase.get() == Phase::Ready
                            }
                            CONFIGURE => setup,
                            RETRY => self.phase.get() == Phase::Setup,
                            COPY | SAVE => !setup,
                            _ => true,
                        };
                    let visible = GetWindowLongW(child, GWL_STYLE) as u32 & WS_VISIBLE.0 != 0;
                    if visible != show {
                        let _ = ShowWindow(child, if show { SW_SHOWNA } else { SW_HIDE });
                    }
                    if !show {
                        return Ok(());
                    }
                    MoveWindow(
                        child,
                        px(l),
                        px(t),
                        px(width.max(1)),
                        px(height.max(1)),
                        false,
                    )?;
                    let _ = InvalidateRect(Some(child), None, false);
                }
            }
            Ok(())
        };
        let mid = w / 2;
        let top = if comparing {
            HEADER + 60
        } else {
            y + HEADER + 16
        };
        let bottom = h - FOOTER - 16;
        place(
            EDIT,
            x + 22,
            top,
            if comparing { mid - 40 } else { w - x - 39 },
            bottom - top,
        )?;
        place(OUTPUT, mid + 22, top, w - mid - 39, bottom - top)?;
        place(BACK, 12, 11, 108, 34)?;
        place(SOURCE, mid - 214, 11, 182, 34)?;
        place(SWAP, mid - 18, 11, 36, 34)?;
        place(TARGET, mid + 32, 11, 182, 34)?;
        place(PIN, w - 49, 11, 34, 34)?;
        place(COPY, w - 134, h - 55, 114, 38)?;
        place(SAVE, w - 247, h - 55, 103, 38)?;
        if self.view.actions.is_some() {
            place(PIN_IMAGE, w - 343, h - 55, 86, 38)?;
            place(IMAGE_SETTINGS, 16, h - 55, 106, 38)?;
            place(REGENERATE, 130, h - 55, 106, 38)?;
            place(SHUFFLE, 244, h - 55, 92, 38)?;
        }
        place(CONFIGURE, w - 126, h - 55, 106, 38)?;
        place(RETRY, w - 252, h - 55, 116, 38)?;
        place(
            TRANSLATE,
            x + 15,
            h - 55,
            if comparing || self.translation.has_preview() {
                116
            } else {
                88
            },
            38,
        )?;
        place(LAYOUT, w - 135, 11, 74, 34)?;
        let end = if self.view.actions.is_some() {
            w - 60
        } else {
            layout.toolbar_end()
        };
        place(SMALLER, end - 220, 11, 34, 34)?;
        place(ACTUAL, end - 185, 11, 59, 34)?;
        place(LARGER, end - 125, 11, 34, 34)?;
        place(FIT, end - 80, 11, 64, 34)?;
        if let Some(editor) = &self.view.editor {
            editor.position(w, h, place)?;
        }
        self.scrollbar(hwnd);
        refresh(hwnd);
        Ok(())
    }

    // A multiline EDIT reserves its native scrollbar even when the text fits.
    fn scrollbar(&self, hwnd: HWND) {
        unsafe {
            for id in [EDIT, OUTPUT] {
                if (id == EDIT || self.translation.active())
                    && let Ok(edit) = GetDlgItem(Some(hwnd), id as i32)
                {
                    popup::sync_scrollbar(edit, self.style.borrow().reading_font());
                }
            }
        }
    }

    fn sync_text(&self, hwnd: HWND) {
        let ready = self.phase.get() == Phase::Ready;
        let count = if ready {
            text_count(&result_text(hwnd).unwrap_or_default())
        } else {
            0
        };
        let previous = self.count.replace(count);
        if self.translation.active() {
            if self.translation.needs_setup() {
                self.sync_translation_controls(hwnd);
                return;
            }
            if self.translation.edited() && (previous == 0) == (count == 0) {
                self.scrollbar(hwnd);
                refresh(hwnd);
                return;
            }
            self.translation.invalidate();
            self.translation.display(
                hwnd,
                Status::Edited,
                if count == 0 {
                    "请在左侧输入原文。"
                } else {
                    "原文已修改，点击「重新翻译」查看新译文。"
                },
            );
            self.sync_translation_controls(hwnd);
            return;
        }
        self.scrollbar(hwnd);
        self.copied.set(false);
        unsafe {
            for id in [COPY, SAVE, TRANSLATE] {
                if let Ok(btn) = GetDlgItem(Some(hwnd), id as i32) {
                    let _ = EnableWindow(btn, ready && count != 0);
                    let _ = InvalidateRect(Some(btn), None, false);
                }
            }
            let layout = self.layout(hwnd);
            let style = self.style.borrow();
            let r = RECT {
                left: style.px(layout.x),
                top: style.px(layout.y),
                right: style.px(layout.width),
                bottom: style.px(layout.y + HEADER),
            };
            let _ = InvalidateRect(Some(hwnd), Some(&r), false);
        }
    }
}

fn refresh(hwnd: HWND) {
    unsafe {
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

pub fn register(instance: HINSTANCE) -> Result<()> {
    unsafe {
        let class = WNDCLASSW {
            style: CS_DBLCLKS,
            hInstance: instance,
            hIcon: crate::icon::application(instance)?,
            lpfnWndProc: Some(proc),
            lpszClassName: CLASS,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            ..Default::default()
        };
        if RegisterClassW(&class) == 0
            && windows::Win32::Foundation::GetLastError()
                != windows::Win32::Foundation::ERROR_CLASS_ALREADY_EXISTS
        {
            return Err(Error::from_thread());
        }
    }
    Ok(())
}

fn text_phase(text: &str) -> (&str, Phase) {
    if text.trim().is_empty() {
        (
            "未识别到内容。请框选清晰的文字或图案后重试。",
            Phase::Failed,
        )
    } else {
        (text, Phase::Ready)
    }
}

pub fn show_result(
    instance: HINSTANCE,
    owner: HWND,
    text: &str,
    light: bool,
    title: &str,
) -> Result<()> {
    let (text, phase) = text_phase(text);
    create(
        instance,
        owner,
        title,
        text,
        View::plain(light),
        phase,
        false,
    )
    .map(|_| ())
}

pub fn preview(
    instance: HINSTANCE,
    owner: HWND,
    text: &str,
    title: &str,
    light: bool,
) -> Result<()> {
    let mut view = View::plain(light);
    view.label = "划词翻译";
    create(instance, owner, title, text, view, Phase::Ready, true).map(|_| ())
}

// Dismissed pending windows stay hidden until their own worker completes.
// This keeps a stale result from being sent to a recycled handle.
pub struct PluginWindow(HWND);

impl PluginWindow {
    pub fn open(
        instance: HINSTANCE,
        owner: HWND,
        title: &str,
        text: &str,
        view: View,
    ) -> Result<Self> {
        create(instance, owner, title, text, view, Phase::Pending, false).map(Self)
    }

    pub(crate) fn translator(&self) -> Option<String> {
        unsafe { state(self.0) }?.view.translator.clone()
    }
    pub fn focus(&self) {
        unsafe {
            let _ = ShowWindow(self.0, SW_RESTORE);
            let _ = SetForegroundWindow(self.0);
        }
    }

    pub fn show_image(
        self,
        instance: HINSTANCE,
        owner: HWND,
        name: &str,
        image: Frame,
        options: Rc<RefCell<crate::settings::Settings>>,
        variation: Option<u32>,
    ) -> Result<()> {
        if !unsafe { IsWindowVisible(self.0) }.as_bool() {
            return Ok(());
        }
        let mut view = View::plain(options.borrow().appearance.light());
        view.image_source = unsafe { state(self.0) }.and_then(|s| s.view.image_source.clone());
        view.set_output(image, options, variation);
        create(instance, owner, name, "", view, Phase::Ready, false).map(|_| ())
    }

    pub fn complete(self, text: &str, ready: bool) -> Result<()> {
        self.finish(text, if ready { Phase::Ready } else { Phase::Failed })
    }

    pub fn text_result(self, text: &str) -> Result<()> {
        let (text, phase) = text_phase(text);
        self.finish(text, phase)
    }

    pub fn needs_setup(self, message: Option<&str>) -> Result<()> {
        self.finish(message.unwrap_or(SETUP_MESSAGE), Phase::Setup)
    }

    fn finish(mut self, text: &str, phase: Phase) -> Result<()> {
        unsafe {
            if !IsWindowVisible(self.0).as_bool() {
                return Ok(());
            }
            let state = state(self.0).ok_or_else(Error::from_thread)?;
            if state.view.actions.is_some() {
                // A failed retry must not discard the previous result or its source.
                state.image_busy(self.0, false);
                crate::report_error(
                    Some(self.0),
                    "无法重新生成图片",
                    &Error::new(windows::Win32::Foundation::E_FAIL, text),
                );
            } else {
                set_text(self.0, &state, text, phase)?;
                if phase == Phase::Ready && state.view.image_translation {
                    state.start_translation(self.0)?;
                }
            }
            self.0 = HWND::default();
        }
        Ok(())
    }
}

impl Drop for PluginWindow {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = DestroyWindow(self.0);
            }
        }
    }
}

// A message can re-enter the window procedure via a control or a save dialog.
unsafe fn state(hwnd: HWND) -> Option<Rc<State>> {
    unsafe {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const State;
        if ptr.is_null() {
            return None;
        }
        Rc::increment_strong_count(ptr);
        Some(Rc::from_raw(ptr))
    }
}

fn set_text(hwnd: HWND, state: &State, value: &str, phase: Phase) -> Result<()> {
    let value = edit_value(value);
    unsafe {
        let edit = GetDlgItem(Some(hwnd), EDIT as i32)?;
        let previous = state.phase.replace(phase);
        if previous != phase && state.view.image_translation {
            state.position(hwnd)?;
        }
        SendMessageW(
            edit,
            EM_SETREADONLY,
            Some(WPARAM(usize::from(phase != Phase::Ready))),
            None,
        );
        SetWindowTextW(edit, PCWSTR(value.as_ptr()))?;
        SendMessageW(edit, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(0)));
        state.sync_text(hwnd);
        refresh(hwnd);
    }
    Ok(())
}

fn text_count(value: &str) -> usize {
    value.chars().filter(|c| !c.is_whitespace()).count()
}

fn edit_value(value: &str) -> Vec<u16> {
    // Win32 multiline edits expect CRLF. Avoid allocating two intermediate strings.
    let mut wide = Vec::with_capacity(value.len() + 1);
    for c in value.encode_utf16() {
        if c == 10 && wide.last() != Some(&13) {
            wide.push(13);
        }
        wide.push(c);
    }
    wide.push(0);
    wide
}

fn create(
    instance: HINSTANCE,
    owner: HWND,
    title: &str,
    text: &str,
    view: View,
    phase: Phase,
    preview: bool,
) -> Result<HWND> {
    let anchor = Anchor::cursor()?;
    let work = anchor.work;
    let style = Style::new(anchor.scale, view.light)?;
    let (w, h) = if let Some(img) = &view.image {
        let wide = img.width >= img.height.saturating_mul(2);
        let width = if wide {
            (img.width as f32 / style.scale).ceil() as i32 + 60
        } else {
            1090
        };
        (width.clamp(840, 1090), 680)
    } else if view.translate {
        (840, 520)
    } else {
        (620, 430)
    };
    let (width, height) = (
        style.px(w).min(work.right - work.left),
        style.px(h).min(work.bottom - work.top),
    );
    let state = Rc::new(State {
        view,
        style: RefCell::new(style),
        phase: Cell::new(phase),
        translation: Translation::default(),
        selection: selection::Selection::default(),
        output_selection: selection::Selection::default(),
        pinned: Cell::new(true),
        copied: Cell::new(false),
        hover: Cell::new(0),
        count: Cell::new(0),
        zoom: Zoom::default(),
        mode: Cell::default(),
        ratio: Cell::default(),
        divider_drag: Cell::default(),
        buffer: RefCell::default(),
    });
    let title: Vec<_> = title.encode_utf16().chain(Some(0)).collect();
    unsafe {
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_CONTROLPARENT | WS_EX_APPWINDOW,
            CLASS,
            PCWSTR(title.as_ptr()),
            WS_CLIPCHILDREN | WS_OVERLAPPEDWINDOW,
            work.left + (work.right - work.left - width) / 2,
            work.top + (work.bottom - work.top - height) / 2,
            width,
            height,
            Some(owner),
            None,
            Some(instance),
            None,
        )?;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, Rc::into_raw(state.clone()) as isize);
        OPEN_RESULTS.set(OPEN_RESULTS.get() + 1);
        popup::frame(hwnd, popup::Theme::new(state.view.light));
        let setup = || -> Result<()> {
            let picture = state.view.actions.is_some();
            let configurable = picture && state.view.image_source.is_some();
            let shuffle = configurable
                && state
                    .view
                    .actions
                    .as_ref()
                    .is_some_and(|a| a.variation.is_some());
            for (id, label) in [
                (
                    BACK,
                    if state.view.image_translation {
                        "查看原图"
                    } else {
                        "返回识别"
                    },
                ),
                (SOURCE, "源语言"),
                (SWAP, "交换语言"),
                (TARGET, "目标语言"),
                (EDIT, ""),
                (OUTPUT, ""),
                (
                    TRANSLATE,
                    if state.view.text_extensions.is_empty() {
                        "翻译"
                    } else {
                        "文字扩展"
                    },
                ),
                (
                    SAVE,
                    if picture {
                        "保存图片"
                    } else {
                        "保存文本"
                    },
                ),
                (
                    COPY,
                    if picture {
                        "复制图片"
                    } else {
                        "复制全文"
                    },
                ),
                (PIN_IMAGE, "贴图"),
                (IMAGE_SETTINGS, "插件设置"),
                (REGENERATE, "重新生成"),
                (SHUFFLE, "换一组"),
                (CONFIGURE, "去配置"),
                (RETRY, "重新翻译"),
                (SMALLER, "缩小"),
                (ACTUAL, "原始大小"),
                (LARGER, "放大"),
                (FIT, "适应窗口"),
                (LAYOUT, "切换布局"),
                (PIN, "取消置顶"),
            ]
            .into_iter()
            .chain(
                state
                    .view
                    .editor
                    .iter()
                    .flat_map(|editor| editor.controls()),
            ) {
                if (picture && matches!(id, EDIT | LAYOUT))
                    || (id == SHUFFLE && !shuffle)
                    || (id == PIN_IMAGE && !picture)
                    || (matches!(id, IMAGE_SETTINGS | REGENERATE) && !configurable)
                    || ((BACK..=OUTPUT).contains(&id) && !state.view.translate)
                    || (id == BACK && state.view.image.is_none())
                    || (id == TRANSLATE
                        && !state.view.translate
                        && state.view.text_extensions.is_empty())
                    || (id == CONFIGURE && !state.view.translate)
                    || (id == RETRY && !state.view.image_translation)
                    || (((SMALLER..=FIT).contains(&id) || id == LAYOUT)
                        && state.view.image.is_none())
                {
                    continue;
                }
                let label: Vec<_> = label.encode_utf16().chain(Some(0)).collect();
                let (class, flags) = if editor::INPUTS.contains(&id) {
                    (w!("EDIT"), ES_AUTOHSCROLL as u32)
                } else if matches!(id, EDIT | OUTPUT) {
                    (
                        w!("EDIT"),
                        WS_VSCROLL.0
                            | if id == OUTPUT { ES_READONLY as u32 } else { 0 }
                            | (ES_MULTILINE | ES_AUTOVSCROLL | ES_WANTRETURN | ES_NOHIDESEL) as u32,
                    )
                } else {
                    (w!("BUTTON"), BS_OWNERDRAW as u32)
                };
                let child = CreateWindowExW(
                    WINDOW_EX_STYLE::default(),
                    class,
                    PCWSTR(label.as_ptr()),
                    WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(flags),
                    0,
                    0,
                    0,
                    0,
                    Some(hwnd),
                    Some(HMENU(id as _)),
                    Some(instance),
                    None,
                )?;
                SetWindowSubclass(child, Some(child_proc), id, 0).ok()?;
                if is_edit(id) {
                    popup::controls::edit(child)?;
                }
                if editor::INPUTS.contains(&id) {
                    SendMessageW(
                        child,
                        WM_SETFONT,
                        Some(WPARAM(state.style.borrow().body_font().0 as usize)),
                        None,
                    );
                    SendMessageW(child, EM_SETLIMITTEXT, Some(WPARAM(8192)), None);
                } else if matches!(id, EDIT | OUTPUT) {
                    SetWindowSubclass(child, Some(selection::proc), id, 0).ok()?;
                    popup::control_theme(child, state.view.light);
                    SendMessageW(child, EM_SETLIMITTEXT, Some(WPARAM(4 * 1024 * 1024)), None);
                    SendMessageW(
                        child,
                        WM_SETFONT,
                        Some(WPARAM(state.style.borrow().reading_font().0 as usize)),
                        None,
                    );
                }
            }
            if let Some(editor) = &state.view.editor {
                editor.dirty(hwnd, 1);
            }
            state.position(hwnd)?;
            if !picture {
                set_text(hwnd, &state, text, phase)?;
            }
            if state.view.translate && state.view.image.is_none() {
                state.start_translation(hwnd)?;
            }
            #[cfg(test)]
            if preview && !state.view.compact() {
                // Layout tests render the client into an offscreen bitmap.
                return Ok(());
            }
            if preview || cfg!(test) {
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            } else {
                let _ = ShowWindow(hwnd, SW_SHOW);
                let _ = SetForegroundWindow(hwnd);
                let focus = if let Some(editor) = &state.view.editor {
                    editor.focus()
                } else if picture {
                    COPY
                } else {
                    EDIT
                };
                let _ = SetFocus(Some(GetDlgItem(Some(hwnd), focus as i32)?));
            }
            Ok(())
        };
        if let Err(err) = setup() {
            let _ = DestroyWindow(hwnd);
            return Err(err);
        }
        Ok(hwnd)
    }
}

impl State {
    fn paint(&self, hwnd: HWND, dc: HDC, clip: RECT) -> Result<()> {
        let layout = self.layout(hwnd);
        let (w, h) = (layout.width, layout.height);
        let style = self.style.borrow();
        let t = style.theme;
        let mut size = RECT::default();
        unsafe {
            GetClientRect(hwnd, &mut size)?;
        }
        if size.right == 0 || size.bottom == 0 {
            return Ok(());
        }
        // Reuse the backing bitmap while typing, zooming or dragging the original.
        let mut cache = self.buffer.borrow_mut();
        if cache.is_none() {
            *cache = Some(Surface::new(SIZE {
                cx: size.right,
                cy: size.bottom,
            })?);
        }
        let c = style.draw(cache.as_ref().unwrap().dc);
        let saved = unsafe { SaveDC(c.dc) };
        unsafe {
            IntersectClipRect(c.dc, clip.left, clip.top, clip.right, clip.bottom);
        }
        c.fill([0, 0, w + 1, h + 1], 0, t.bg);
        if self.translation.active() {
            self.paint_translation(&c, w, h, t);
        } else {
            self.paint_result(&c, layout, clip, t);
        }
        unsafe {
            RestoreDC(c.dc, saved).ok()?;
            BitBlt(dc, 0, 0, size.right, size.bottom, Some(c.dc), 0, 0, SRCCOPY)?;
        }
        Ok(())
    }

    fn paint_result(&self, c: &popup::Canvas<'_>, layout: Layout, clip: RECT, t: popup::Theme) {
        let Layout {
            width: w,
            height: h,
            x,
            y,
            viewport,
        } = layout;
        if let Some(image) = self.view.displayed().as_ref()
            && self.mode.get() != Mode::Text
        {
            let picture = self.view.actions.is_some();
            let tools = if picture {
                w - 60
            } else {
                layout.toolbar_end()
            };
            c.text(
                "\u{eb9f}",
                Font::Icon,
                [15, 0, 28, HEADER],
                DT_CENTER,
                t.muted,
            );
            c.text(
                if picture { "预览" } else { "原图" },
                Font::Title,
                [48, 0, 46, HEADER],
                DT_LEFT,
                t.text,
            );
            if tools > 420 {
                c.text(
                    &format!("{} × {}", image.width, image.height),
                    Font::Small,
                    [93, 1, tools - 318, HEADER],
                    DT_LEFT,
                    t.muted,
                );
            }
            if clip.bottom > viewport.top
                && clip.top < viewport.bottom
                && clip.left < viewport.right
            {
                self.zoom
                    .draw(c.dc, image, viewport, self.style.borrow().px(20), t);
            }
            if picture {
                if let Some(editor) = &self.view.editor {
                    editor.paint(c, t, w, h);
                }
                c.fill([0, h - FOOTER, w, 1], 0, t.line);
                c.fill([w - 56, 18, 1, 20], 0, t.line);
                return;
            }
            let grip = if self.divider_drag.get().is_some() {
                t.accent
            } else {
                t.tone(0xaab5c8, 0x657089)
            };
            if y > 0 {
                c.fill([0, y, w + 1, 1], 0, t.line);
                c.fill([w / 2 - 19, y - 2, 38, 5], 2, grip);
                c.fill([w - 144, 18, 1, 20], 0, t.line);
            } else {
                c.fill([x, 0, 1, h + 1], 0, t.line);
                c.fill([x - 2, h / 2 - 19, 5, 38], 2, grip);
            }
            c.fill([tools - 86, 18, 1, 20], 0, t.line);
        }
        c.fill([0, HEADER - 1, w + 1, 1], 0, t.line);
        if y > 0 {
            c.fill([0, y + HEADER - 1, w + 1, 1], 0, t.line);
        }
        c.text(
            if self.view.label == "翻译结果" {
                "\u{f2b7}"
            } else {
                "\u{e8d2}"
            },
            Font::Icon,
            [x + 15, y, 28, HEADER],
            DT_CENTER,
            t.accent,
        );
        c.text(
            if self.view.image_translation && self.phase.get() == Phase::Ready {
                "识别原文"
            } else {
                self.view.label
            },
            Font::Title,
            [x + 48, y, 125, HEADER],
            DT_LEFT,
            t.text,
        );
        let (status, ink) = match self.phase.get() {
            Phase::Ready => (format!("{} 字", self.count.get()), t.muted),
            Phase::Pending => ("处理中…".into(), t.accent),
            Phase::Setup => ("待配置".into(), t.accent),
            Phase::Failed => ("未完成".into(), t.danger),
        };
        let status_right = if y > 0 {
            w - 22
        } else if self.view.image.is_some() {
            w - 148
        } else {
            w - 64
        };
        if !self.selection.paint(c, status_right, y, t) {
            c.text(
                &status,
                Font::Small,
                [status_right - 88, y, 88, HEADER],
                DT_RIGHT,
                ink,
            );
        }
        c.fill([w - 56, 18, 1, 20], 0, t.line);
        c.fill([x + 1, h - FOOTER, w - x, 1], 0, t.line);
    }

    fn button(&self, hwnd: HWND, item: &DRAWITEMSTRUCT) {
        let style = self.style.borrow();
        let c = style.draw(item.hDC);
        let t = style.theme;
        let id = item.CtlID as usize;
        let w = (item.rcItem.right as f32 / style.scale).round() as i32;
        let h = (item.rcItem.bottom as f32 / style.scale).round() as i32;
        let down = item.itemState.0 & ODS_SELECTED.0 != 0;
        let hot = self.hover.get() == id;
        let enabled = item.itemState.0 & ODS_DISABLED.0 == 0;
        let active = id == PIN && self.pinned.get();
        let primary = matches!(id, COPY | CONFIGURE) && enabled;
        let bg = if primary {
            if self.copied.get() {
                0x148367
            } else if down {
                0x3045b9
            } else if hot {
                0x5269ec
            } else {
                0x4057df
            }
        } else if down || active || matches!(id, SOURCE | TARGET) {
            t.tint
        } else if hot && enabled
            || matches!(id, SAVE | COPY | RETRY | PIN_IMAGE | REGENERATE | SHUFFLE)
        {
            t.hover
        } else {
            t.bg
        };
        let ink = if primary {
            0xffffff
        } else if !enabled {
            t.tone(0x98a4b8, 0x777e8d)
        } else if active || hot || matches!(id, TRANSLATE | SOURCE | TARGET | BACK) {
            t.accent
        } else {
            t.text
        };
        let focus =
            item.itemState.0 & ODS_FOCUS.0 != 0 && item.itemState.0 & ODS_NOFOCUSRECT.0 == 0;
        if let Some(editor) = &self.view.editor
            && editor::is_control(id)
        {
            editor.button(&c, t, item, (w, h), focus, hot || down);
            return;
        }
        c.button_face(item.rcItem, bg, focus, false);
        let (icon, label) = match id {
            CONFIGURE => ("\u{e713}", "去配置"),
            RETRY => ("\u{e8c1}", "重新翻译"),
            COPY if self.copied.get() => ("\u{e73e}", "已复制"),
            PIN_IMAGE => ("\u{e718}", "贴图"),
            IMAGE_SETTINGS => ("\u{e713}", "插件设置"),
            SHUFFLE => ("\u{e8b1}", "换一组"),
            REGENERATE if self.phase.get() == Phase::Pending => ("\u{e895}", "生成中…"),
            REGENERATE => ("\u{e72c}", "重新生成"),
            COPY if self.view.actions.is_some() => ("\u{e8c8}", "复制图片"),
            SAVE if self.view.actions.is_some() => ("\u{e74e}", "保存图片"),
            COPY if self.translation.active() => ("\u{e8c8}", "复制译文"),
            SAVE if self.translation.active() => ("\u{e74e}", "保存译文"),
            TRANSLATE if self.translation.active() => ("\u{e8c1}", "重新翻译"),
            BACK if self.view.image_translation => ("\u{e91b}", "查看原图"),
            BACK => ("\u{e72b}", "返回识别"),
            SWAP => ("\u{e8ab}", ""),
            COPY => ("\u{e8c8}", "复制全文"),
            SAVE => ("\u{e74e}", "保存文本"),
            TRANSLATE if self.translation.has_preview() => ("\u{e8c1}", "返回翻译"),
            TRANSLATE if !self.view.text_extensions.is_empty() => ("\u{e74c}", "扩展"),
            TRANSLATE => ("\u{e8c1}", "翻译"),
            PIN => (if active { "\u{e77a}" } else { "\u{e718}" }, ""),
            FIT => ("\u{e9a6}", "适应"),
            SMALLER => ("\u{e738}", ""),
            LARGER => ("\u{e710}", ""),
            _ => ("", ""),
        };
        if matches!(id, SOURCE | TARGET) {
            let language = self.translation.label(id);
            c.text(&language, Font::Body, [6, 0, w - 32, h], DT_CENTER, ink);
            c.text("\u{e70d}", Font::Icon, [w - 29, 0, 18, h], DT_CENTER, ink);
        } else if id == LAYOUT {
            c.text("布局", Font::Body, [9, 0, 36, h], DT_LEFT, ink);
            c.text("\u{e70d}", Font::Icon, [46, 0, 20, h], DT_CENTER, ink);
        } else if id == ACTUAL {
            if let Some(img) = &self.view.displayed() {
                let scale = self
                    .zoom
                    .scale(img, self.layout(hwnd).viewport, style.px(20));
                c.text(
                    &format!("{:.0}%", scale * 100.),
                    Font::Body,
                    [0, 0, w, h],
                    DT_CENTER,
                    ink,
                );
            }
        } else if label.is_empty() {
            c.text(icon, Font::Icon, [0, 0, w, h], DT_CENTER, ink);
        } else {
            let width = if matches!(id, CONFIGURE | SHUFFLE) {
                44
            } else if matches!(id, FIT | PIN_IMAGE)
                || (id == TRANSLATE
                    && !self.translation.active()
                    && !self.translation.has_preview())
            {
                30
            } else {
                58
            };
            let left = (w - width - 23) / 2;
            c.text(icon, Font::Icon, [left, 0, 18, h], DT_CENTER, ink);
            c.text(
                label,
                Font::Body,
                [left + 23, 0, width + 3, h],
                DT_LEFT,
                ink,
            );
        }
    }

    fn zoom(&self, hwnd: HWND, id: usize, p: Option<POINT>) {
        if let Some(img) = self.view.displayed().as_ref() {
            let r = self.layout(hwnd).viewport;
            self.zoom.change(img, r, self.style.borrow().px(20), id, p);
            unsafe {
                let _ = InvalidateRect(Some(hwnd), Some(&r), false);
                if let Ok(button) = GetDlgItem(Some(hwnd), ACTUAL as i32) {
                    refresh(button);
                }
            }
        }
    }

    fn choose_text_extension(self: &Rc<Self>, hwnd: HWND) -> Result<()> {
        use popup::menu::{self, Item};
        let button = unsafe { GetDlgItem(Some(hwnd), TRANSLATE as i32)? };
        let mut items = Vec::new();
        if self.view.translate {
            items.push(Item::new(1, "\u{e8c1}", "翻译"));
            items.push(Item::separator());
        }
        for (i, (_, name)) in self.view.text_extensions.iter().enumerate() {
            items.push(Item::new(i + 2, "\u{e74c}", name));
        }
        let picked = menu::below(hwnd, button, self.view.light, items)?;
        if picked == 1 && self.view.translate {
            return self.start_translation(hwnd);
        }
        let Some((id, name)) = picked
            .checked_sub(2)
            .and_then(|i| self.view.text_extensions.get(i))
        else {
            return Ok(());
        };
        let edit = unsafe { GetDlgItem(Some(hwnd), EDIT as i32)? };
        let (start, end) = selection::range(edit);
        let full = result_text(hwnd)?;
        let text = if start < end {
            let units: Vec<_> = full.encode_utf16().collect();
            String::from_utf16(units.get(start..end).unwrap_or_default()).unwrap_or_default()
        } else if popup::dialog::confirm(
            hwnd,
            "使用全部文字？",
            &format!("没有选中文字。将识别结果全文交给「{name}」处理？"),
            "使用全文",
            false,
        ) {
            full
        } else {
            return Ok(());
        };
        if !text.trim().is_empty() {
            crate::HOST_EVENTS
                .with_borrow_mut(|q| q.push_back(crate::HostEvent::LocalText(id.clone(), text)));
        }
        Ok(())
    }

    fn command(self: &Rc<Self>, hwnd: HWND, id: usize, code: u32) -> Result<()> {
        if let Some(editor) = &self.view.editor
            && editor::is_control(id)
        {
            return editor.command(self, hwnd, id, code);
        }
        if id == EDIT && code == EN_CHANGE {
            self.translation.clear_preview(hwnd);
            self.selection.changed();
            self.sync_text(hwnd);
        }
        if code != 0 {
            return Ok(());
        }
        unsafe {
            match id {
                PIN => {
                    let pinned = !self.pinned.get();
                    SetWindowPos(
                        hwnd,
                        Some(if pinned { HWND_TOPMOST } else { HWND_NOTOPMOST }),
                        0,
                        0,
                        0,
                        0,
                        SWP_NOSIZE | SWP_NOMOVE | SWP_NOACTIVATE,
                    )?;
                    self.pinned.set(pinned);
                    let button = GetDlgItem(Some(hwnd), PIN as i32)?;
                    SetWindowTextW(
                        button,
                        if pinned {
                            w!("取消置顶")
                        } else {
                            w!("窗口置顶")
                        },
                    )?;
                    refresh(button);
                }
                BACK if self.translation.active() && self.view.image.is_some() => {
                    self.back_to_ocr(hwnd)?
                }
                SOURCE | TARGET | SWAP if self.translation.active() => {
                    self.change_language(hwnd, id)?
                }
                COPY | SAVE if self.translation.active() && !self.translation.ready() => {}
                LAYOUT if self.view.image.is_some() && !self.translation.active() => {
                    if let Some(mode) = self.mode.get().choose(hwnd, self.view.light)? {
                        self.set_mode(hwnd, mode)?;
                    }
                }
                SMALLER | ACTUAL | LARGER | FIT => self.zoom(hwnd, id, None),
                CONFIGURE if self.phase.get() == Phase::Setup || self.translation.needs_setup() => {
                    crate::HOST_EVENTS.with_borrow_mut(|q| {
                        q.push_back(crate::HostEvent::ConfigurePlugin(
                            self.view.translator.clone().unwrap_or_default(),
                        ))
                    });
                }
                RETRY if self.phase.get() == Phase::Setup => {
                    if let Some(image) = self.view.image.clone() {
                        set_text(
                            hwnd,
                            self,
                            "正在识别选区文字并翻译，请稍候…",
                            Phase::Pending,
                        )?;
                        let _ = SetFocus(Some(GetDlgItem(Some(hwnd), EDIT as i32)?));
                        crate::HOST_EVENTS.with_borrow_mut(|q| {
                            q.push_back(crate::HostEvent::RetryTranslation(
                                PluginWindow(hwnd),
                                image,
                            ))
                        });
                    }
                }
                COPY | SAVE | PIN_IMAGE | IMAGE_SETTINGS | REGENERATE | SHUFFLE
                    if self.view.actions.is_some() =>
                {
                    self.image_action(hwnd, id)?;
                }
                _ if self.phase.get() != Phase::Ready || self.count.get() == 0 => {}
                COPY => {
                    crate::clipboard::copy_text(hwnd, &self.export_text(hwnd)?)?;
                    self.copied.set(true);
                    refresh(GetDlgItem(Some(hwnd), COPY as i32)?);
                    SetTimer(Some(hwnd), FEEDBACK, 1500, None);
                }
                SAVE => {
                    crate::output::save_text(hwnd, &self.export_text(hwnd)?)?;
                }
                TRANSLATE
                    if !self.view.text_extensions.is_empty()
                        && !self.translation.active()
                        && !self.translation.has_preview() =>
                {
                    self.choose_text_extension(hwnd)?;
                }
                TRANSLATE if self.view.translate => self.start_translation(hwnd)?,
                _ => {}
            }
        }
        Ok(())
    }
}

fn point(lp: LPARAM) -> POINT {
    POINT {
        x: lp.0 as i16 as i32,
        y: (lp.0 >> 16) as i16 as i32,
    }
}

fn is_edit(id: usize) -> bool {
    matches!(id, EDIT | OUTPUT) || editor::INPUTS.contains(&id)
}

unsafe extern "system" fn child_proc(
    child: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    id: usize,
    _: usize,
) -> LRESULT {
    unsafe {
        if let Ok(parent) = GetParent(child) {
            match msg {
                WM_MOUSEMOVE if !is_edit(id) => {
                    if let Some(s) = state(parent)
                        && s.hover.replace(id) != id
                    {
                        let _ = TrackMouseEvent(&mut TRACKMOUSEEVENT {
                            cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: child,
                            ..Default::default()
                        });
                        refresh(child);
                    }
                }
                WM_MOUSELEAVE if !is_edit(id) => {
                    if let Some(s) = state(parent)
                        && s.hover.get() == id
                    {
                        s.hover.set(0);
                    }
                    refresh(child);
                }
                WM_SETCURSOR if !is_edit(id) => {
                    if let Ok(cursor) = LoadCursorW(None, IDC_HAND) {
                        SetCursor(Some(cursor));
                        return LRESULT(1);
                    }
                }
                WM_MOUSEWHEEL => {
                    let mut p = point(lp);
                    let _ = ScreenToClient(parent, &mut p);
                    if let Some(s) = state(parent)
                        && PtInRect(&s.layout(parent).viewport, p).as_bool()
                    {
                        return SendMessageW(parent, msg, Some(wp), Some(lp));
                    }
                }
                WM_KEYDOWN => {
                    let key = VIRTUAL_KEY(wp.0 as u16);
                    let ctrl = GetKeyState(VK_CONTROL.0 as i32) < 0;
                    match key {
                        VK_ESCAPE => {
                            if state(parent)
                                .is_some_and(|s| s.translation.active() && s.view.image.is_some())
                            {
                                SendMessageW(parent, WM_COMMAND, Some(WPARAM(BACK)), None);
                            } else {
                                let _ = PostMessageW(Some(parent), WM_CLOSE, WPARAM(0), LPARAM(0));
                            }
                        }
                        VK_TAB => {
                            let prev = GetKeyState(VK_SHIFT.0 as i32) < 0;
                            if let Ok(next) = GetNextDlgTabItem(parent, Some(child), prev) {
                                let _ = SetFocus(Some(next));
                            }
                        }
                        VK_C if ctrl
                            && !editor::INPUTS.contains(&id)
                            && state(parent).is_some_and(|s| s.view.actions.is_some()) =>
                        {
                            SendMessageW(parent, WM_COMMAND, Some(WPARAM(COPY)), None);
                        }
                        VK_S if ctrl => {
                            SendMessageW(parent, WM_COMMAND, Some(WPARAM(SAVE)), None);
                        }
                        VK_RETURN if !is_edit(id) => {
                            SendMessageW(parent, WM_COMMAND, Some(WPARAM(id)), None);
                        }
                        _ => return DefSubclassProc(child, msg, wp, lp),
                    }
                    return LRESULT(0);
                }
                WM_CHAR if matches!(wp.0, 1 | 9 | 19 | 27) || (wp.0 == 13 && !is_edit(id)) => {
                    return LRESULT(0);
                }
                _ => {}
            }
        }
        DefSubclassProc(child, msg, wp, lp)
    }
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        if popup::menu::handle_message(msg, wp, lp) {
            return LRESULT(1);
        }
        if msg == WM_NCDESTROY {
            let ptr = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) as *const State;
            if !ptr.is_null() {
                OPEN_RESULTS.set(OPEN_RESULTS.get() - 1);
                let closing = Rc::from_raw(ptr);
                closing.translation.invalidate();
            }
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        let Some(s) = state(hwnd) else {
            return DefWindowProcW(hwnd, msg, wp, lp);
        };
        let result = match msg {
            WM_ERASEBKGND => return LRESULT(1),
            WM_GETMINMAXINFO => {
                let m = &mut *(lp.0 as *mut MINMAXINFO);
                let style = s.style.borrow();
                m.ptMinTrackSize = POINT {
                    x: style.px(if s.view.compact() { 398 } else { 710 }),
                    y: style.px(if s.view.editor.is_some() {
                        556
                    } else if !s.view.compact() {
                        420
                    } else {
                        314
                    }),
                };
                Ok(())
            }
            WM_SIZE if wp.0 == SIZE_MINIMIZED as usize => {
                s.buffer.take();
                Ok(())
            }
            WM_SIZE => {
                s.buffer.take();
                s.position(hwnd)
            }
            WM_DPICHANGED => {
                let rect = *(lp.0 as *const RECT);
                Style::new((wp.0 & 0xffff) as f32 / 96., s.view.light).and_then(|style| {
                    let old = s.style.replace(style);
                    for id in [EDIT, OUTPUT].into_iter().chain(editor::INPUTS) {
                        if let Ok(edit) = GetDlgItem(Some(hwnd), id as i32) {
                            SendMessageW(
                                edit,
                                WM_SETFONT,
                                Some(WPARAM(
                                    if editor::INPUTS.contains(&id) {
                                        s.style.borrow().body_font()
                                    } else {
                                        s.style.borrow().reading_font()
                                    }
                                    .0 as usize,
                                )),
                                Some(LPARAM(1)),
                            );
                        }
                    }
                    drop(old);
                    SetWindowPos(
                        hwnd,
                        None,
                        rect.left,
                        rect.top,
                        rect.right - rect.left,
                        rect.bottom - rect.top,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    )?;
                    s.position(hwnd)
                })
            }
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &mut ps);
                let result = s.paint(hwnd, dc, ps.rcPaint);
                let _ = EndPaint(hwnd, &ps);
                result
            }
            WM_PRINTCLIENT => {
                let mut r = RECT::default();
                let _ = GetClientRect(hwnd, &mut r);
                s.paint(hwnd, HDC(wp.0 as _), r)
            }
            WM_CTLCOLOREDIT | WM_CTLCOLORSTATIC => {
                let dc = HDC(wp.0 as _);
                let t = s.style.borrow().theme;
                let bg = popup::color(t.bg);
                SetTextColor(
                    dc,
                    popup::color(if GetDlgCtrlID(HWND(lp.0 as _)) == OUTPUT as i32 {
                        s.translation.color(t)
                    } else {
                        match s.phase.get() {
                            Phase::Ready | Phase::Setup => t.text,
                            Phase::Failed => t.danger,
                            Phase::Pending => t.muted,
                        }
                    }),
                );
                SetBkColor(dc, bg);
                SetDCBrushColor(dc, bg);
                return LRESULT(GetStockObject(DC_BRUSH).0 as isize);
            }
            WM_DRAWITEM => {
                s.button(hwnd, &*(lp.0 as *const DRAWITEMSTRUCT));
                return LRESULT(1);
            }
            WM_COMMAND => s.command(hwnd, wp.0 & 0xffff, (wp.0 >> 16) as u32),
            WM_TIMER
                if wp.0 == editor::TIMER
                    && let Some(editor) = &s.view.editor =>
            {
                editor.tick(&s, hwnd)
            }
            WM_TIMER if wp.0 == FEEDBACK => {
                let _ = KillTimer(Some(hwnd), FEEDBACK);
                s.copied.set(false);
                if let Ok(btn) = GetDlgItem(Some(hwnd), COPY as i32) {
                    refresh(btn);
                }
                Ok(())
            }
            WM_MOUSEWHEEL => {
                let mut p = point(lp);
                let _ = ScreenToClient(hwnd, &mut p);
                if PtInRect(&s.layout(hwnd).viewport, p).as_bool() {
                    s.zoom(
                        hwnd,
                        if (wp.0 >> 16) as i16 > 0 {
                            LARGER
                        } else {
                            SMALLER
                        },
                        Some(p),
                    );
                }
                Ok(())
            }
            WM_SETCURSOR if wp.0 == hwnd.0 as usize && lp.0 as u32 & 0xffff == HTCLIENT => {
                let mut p = POINT::default();
                if GetCursorPos(&mut p).is_ok() && ScreenToClient(hwnd, &mut p).as_bool() {
                    let layout = s.layout(hwnd);
                    let cursor = if layout.divider(p, s.style.borrow().px(6)) {
                        if layout.y > 0 { IDC_SIZENS } else { IDC_SIZEWE }
                    } else if PtInRect(&layout.viewport, p).as_bool() {
                        IDC_HAND
                    } else {
                        IDC_ARROW
                    };
                    if let Ok(cursor) = LoadCursorW(None, cursor) {
                        SetCursor(Some(cursor));
                        return LRESULT(1);
                    }
                }
                return DefWindowProcW(hwnd, msg, wp, lp);
            }
            WM_LBUTTONDBLCLK | WM_LBUTTONDOWN
                if s.layout(hwnd).divider(point(lp), s.style.borrow().px(6)) =>
            {
                if msg == WM_LBUTTONDBLCLK {
                    s.ratio.set(None);
                    s.position(hwnd)
                } else {
                    let layout = s.layout(hwnd);
                    let p = point(lp);
                    let offset = if layout.y > 0 {
                        p.y - layout.viewport.bottom
                    } else {
                        p.x - layout.viewport.right
                    };
                    s.divider_drag.set(Some(offset));
                    SetCapture(hwnd);
                    refresh(hwnd);
                    Ok(())
                }
            }
            WM_MOUSEMOVE if let Some(offset) = s.divider_drag.get() => {
                let layout = s.layout(hwnd);
                let p = point(lp);
                let (pos, size) = if layout.y > 0 {
                    (p.y, layout.height)
                } else {
                    (p.x, layout.width)
                };
                let extent = s.style.borrow().px(size).max(1);
                s.ratio
                    .set(Some(((pos - offset) as f32 / extent as f32).clamp(0., 1.)));
                s.position(hwnd)
            }
            WM_LBUTTONUP if s.divider_drag.take().is_some() => {
                refresh(hwnd);
                ReleaseCapture()
            }
            WM_LBUTTONDBLCLK | WM_LBUTTONDOWN
                if PtInRect(&s.layout(hwnd).viewport, point(lp)).as_bool() =>
            {
                if msg == WM_LBUTTONDBLCLK {
                    let action = if s.zoom.fitted() { ACTUAL } else { FIT };
                    s.zoom(hwnd, action, Some(point(lp)));
                } else {
                    s.zoom.begin(point(lp));
                    SetCapture(hwnd);
                }
                Ok(())
            }
            WM_MOUSEMOVE if s.zoom.panning() => {
                if let Some(img) = &s.view.displayed() {
                    let r = s.layout(hwnd).viewport;
                    s.zoom.pan(point(lp), img, r, s.style.borrow().px(20));
                    let _ = InvalidateRect(Some(hwnd), Some(&r), false);
                }
                Ok(())
            }
            WM_LBUTTONUP if s.zoom.panning() => {
                s.zoom.end();
                ReleaseCapture()
            }
            WM_CAPTURECHANGED => {
                if s.divider_drag.take().is_some() {
                    refresh(hwnd);
                }
                s.zoom.end();
                Ok(())
            }
            WM_CLOSE if s.phase.get() == Phase::Pending => {
                s.buffer.take();
                let _ = ShowWindow(hwnd, SW_HIDE);
                Ok(())
            }
            _ => return DefWindowProcW(hwnd, msg, wp, lp),
        };
        if let Err(err) = result {
            crate::report_error(
                Some(hwnd),
                if s.view.actions.is_some() {
                    "图片操作失败"
                } else {
                    "识别结果操作失败"
                },
                &err,
            );
        }
        LRESULT(0)
    }
}

fn result_text(hwnd: HWND) -> Result<String> {
    edit_text(hwnd, EDIT)
}

fn edit_text(hwnd: HWND, id: usize) -> Result<String> {
    let edit = unsafe { GetDlgItem(Some(hwnd), id as i32)? };
    Ok(popup::control_text(edit))
}
