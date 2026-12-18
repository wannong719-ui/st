//! A single user-initiated translation. UI Automation objects stay on the
//! worker's MTA thread. The UI thread only owns the non-activating status tip.
use std::{
    cell::RefCell,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use windows::{
    Win32::{
        Foundation::{E_FAIL, HINSTANCE, HWND, LPARAM, POINT, WPARAM},
        Graphics::Gdi::{
            ClientToScreen, GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO,
            MonitorFromPoint,
        },
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
        },
        UI::{Accessibility::*, Controls::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
    core::{Error, Interface, Result, w},
};

const MAX_TEXT: usize = 48 * 1024;
fn error(message: &str) -> Error {
    Error::new(E_FAIL, message)
}

#[derive(Clone, Copy, PartialEq)]
struct Focus {
    window: isize,
    control: isize,
    thread: u32,
    process: u32,
}

impl Focus {
    fn current() -> Result<(Self, GUITHREADINFO)> {
        unsafe {
            let hwnd = GetForegroundWindow();
            let mut gui = GUITHREADINFO {
                cbSize: size_of::<GUITHREADINFO>() as u32,
                ..Default::default()
            };
            let mut process = 0;
            let thread = GetWindowThreadProcessId(hwnd, Some(&mut process));
            if thread == 0 || process == std::process::id() {
                return Err(error("请在其他应用中选中文字后再翻译"));
            }
            GetGUIThreadInfo(thread, &mut gui)?;
            if gui.hwndActive != hwnd
                || gui.hwndFocus.is_invalid()
                || gui.flags.0 & !GUI_CARETBLINKING.0 != 0
            {
                return Err(error("请先在输入框或文档中选中文字"));
            }
            Ok((
                Self {
                    window: hwnd.0 as isize,
                    control: gui.hwndFocus.0 as isize,
                    thread,
                    process,
                },
                gui,
            ))
        }
    }

    fn hwnd(self) -> HWND {
        HWND(self.control as _)
    }
}

thread_local! {
    static ACTIVE: RefCell<Option<Arc<AtomicBool>>> = const {RefCell::new(None)};
}

unsafe extern "system" fn foreground_changed(
    _: HWINEVENTHOOK,
    _: u32,
    _: HWND,
    _: i32,
    _: i32,
    _: u32,
    _: u32,
) {
    ACTIVE.with_borrow(|flag| {
        if let Some(flag) = flag {
            flag.store(false, Ordering::Release);
        }
    });
}

pub struct Progress {
    tip: HWND,
    hook: HWINEVENTHOOK,
}

pub struct Request {
    focus: Focus,
    active: Arc<AtomicBool>,
    guarded: bool,
}

impl Progress {
    pub fn start(instance: HINSTANCE) -> Result<(Self, Request)> {
        let (focus, gui) = Focus::current()?;
        let active = Arc::new(AtomicBool::new(true));
        unsafe {
            let mut point = POINT {
                x: gui.rcCaret.left,
                y: gui.rcCaret.bottom,
            };
            if gui.hwndCaret.is_invalid() || !ClientToScreen(gui.hwndCaret, &mut point).as_bool() {
                GetCursorPos(&mut point)?;
            }
            let mut monitor = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(
                MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST),
                &mut monitor,
            )
            .as_bool()
            {
                let area = monitor.rcWork;
                point.x = point.x.min(area.right - 168).max(area.left);
                point.y = (point.y + 12).min(area.bottom - 40).max(area.top);
            }
            let tip = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT,
                w!("STATIC"),
                w!("正在翻译…"),
                WS_POPUP | WS_BORDER | WINDOW_STYLE(0x201), // SS_CENTER | SS_CENTERIMAGE
                point.x,
                point.y,
                160,
                36,
                None,
                None,
                Some(instance),
                None,
            )?;
            let _ = ShowWindow(tip, SW_SHOWNOACTIVATE);
            ACTIVE.with_borrow_mut(|slot| *slot = Some(active.clone()));
            let hook = SetWinEventHook(
                EVENT_SYSTEM_FOREGROUND,
                EVENT_SYSTEM_FOREGROUND,
                None,
                Some(foreground_changed),
                0,
                0,
                WINEVENT_OUTOFCONTEXT,
            );
            Ok((
                Self { tip, hook },
                Request {
                    focus,
                    active,
                    guarded: !hook.is_invalid(),
                },
            ))
        }
    }
}

impl Drop for Progress {
    fn drop(&mut self) {
        if let Some(active) = ACTIVE.take() {
            active.store(false, Ordering::Release);
        }
        unsafe {
            if !self.hook.is_invalid() {
                let _ = UnhookWinEvent(self.hook);
            }
            let _ = DestroyWindow(self.tip);
        }
    }
}

struct Selection {
    element: IUIAutomationElement,
    range: IUIAutomationTextRange,
    original: String,
    editable: bool,
}

impl Selection {
    fn read(api: &IUIAutomation) -> Result<Self> {
        unsafe {
            let mut element = api.GetFocusedElement()?;
            let mut depth = 0;
            let pattern: IUIAutomationTextPattern = loop {
                if element.CurrentIsPassword()?.as_bool() {
                    return Err(error("密码框不支持翻译"));
                }
                if let Ok(pattern) = element.GetCurrentPatternAs(UIA_TextPatternId) {
                    break pattern;
                }
                if depth == 4 {
                    return Err(error("应用未提供可读取的选区，请使用截图翻译"));
                }
                element = api
                    .ControlViewWalker()?
                    .GetParentElement(&element)
                    .map_err(|_| error("应用未提供可读取的选区，请使用截图翻译"))?;
                depth += 1;
            };
            let ranges = pattern
                .GetSelection()
                .map_err(|_| error("应用不支持读取选中文字，请使用截图翻译"))?;
            if ranges.Length()? != 1 {
                return Err(error("请只选中一段文字"));
            }
            let range = ranges.GetElement(0)?;
            let raw = range.GetText((MAX_TEXT + 1) as i32)?;
            let original = String::from_utf16(&raw).map_err(|_| error("选区文字无法读取"))?;
            if original.trim().is_empty() || original.contains('\0') {
                return Err(error("请先选中需要翻译的文字"));
            }
            if original.len() > MAX_TEXT {
                return Err(error("选区文字超过 48 KiB，请缩小范围"));
            }
            let kind = element.CurrentControlType()?;
            let read_only = range
                .GetAttributeValue(UIA_IsReadOnlyAttributeId)
                .and_then(|v| bool::try_from(&v))
                .ok();
            let value_read_only = element
                .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                .and_then(|p| p.CurrentIsReadOnly())
                .ok()
                .map(|v| v.as_bool());
            // A parent document may expose text even if its focused child
            // cannot be edited. In that case allow a preview only.
            let editable = depth == 0
                && (kind == UIA_EditControlTypeId || kind == UIA_DocumentControlTypeId)
                && element.CurrentIsEnabled()?.as_bool()
                && element.CurrentHasKeyboardFocus()?.as_bool()
                && matches!(
                    (read_only, value_read_only),
                    (Some(false), None | Some(false)) | (None, Some(false))
                );
            Ok(Self {
                element,
                range,
                original,
                editable,
            })
        }
    }

    fn unchanged(&self, api: &IUIAutomation) -> Result<bool> {
        let current = Self::read(api)?;
        unsafe {
            Ok(current.editable
                && current.original == self.original
                && api
                    .CompareElements(&self.element, &current.element)?
                    .as_bool()
                && self.range.Compare(&current.range)?.as_bool())
        }
    }
}

impl Request {
    fn current(&self) -> bool {
        self.active.load(Ordering::Acquire)
            && Focus::current().is_ok_and(|(current, _)| current == self.focus)
    }

    pub fn translate(
        self,
        replace: bool,
        run: impl FnOnce(&str, bool) -> Result<String>,
    ) -> Result<Option<String>> {
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        }
        let _com = crate::ComApartment;
        let api: IUIAutomation = unsafe {
            let api: IUIAutomation = CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)?;
            let options: IUIAutomation2 = api.cast()?;
            options.SetConnectionTimeout(500)?;
            options.SetTransactionTimeout(750)?;
            api
        };
        if !self.current() {
            return Err(error("焦点已变化，请重新选中文字"));
        }
        let selection = Selection::read(&api)?;
        if !self.current() {
            return Err(error("焦点已变化，请重新选中文字"));
        }
        let text = run(&selection.original, selection.editable)?;
        if text.trim().is_empty() {
            return Err(error("没有收到有效译文，已保留原文"));
        }
        if replace
            && self.guarded
            && selection.editable
            && self.current()
            && crate::plugins::can_replace_in(self.focus.process)
        {
            // A fast local model can finish before the shortcut is released.
            for _ in 0..30 {
                if !modifiers_down() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(15));
            }
            if !modifiers_down()
                && self.current()
                && selection.unchanged(&api).unwrap_or(false)
                && self.replace(&text, &selection, &api)
            {
                return Ok(None);
            }
        }
        Ok(Some(text))
    }

    fn replace(&self, text: &str, selection: &Selection, api: &IUIAutomation) -> bool {
        let hwnd = self.focus.hwnd();
        let mut class = [0u16; 80];
        let len = unsafe { GetClassNameW(hwnd, &mut class) };
        let name = String::from_utf16_lossy(&class[..len as usize]).to_ascii_lowercase();
        if matches!(
            name.as_str(),
            "edit" | "richedit20w" | "richedit50w" | "richeditd2dpt"
        ) {
            let style = unsafe { GetWindowLongW(hwnd, GWL_STYLE) };
            if style & (ES_PASSWORD | ES_READONLY) != 0
                || style & ES_MULTILINE == 0 && text.contains(['\r', '\n'])
            {
                return false;
            }
            let wide: Vec<_> = text.encode_utf16().chain(Some(0)).collect();
            if !fits_native_control(hwnd, wide.len() - 1) {
                return false;
            }
            return self.current()
                && unsafe {
                    SendMessageTimeoutW(
                        hwnd,
                        EM_REPLACESEL,
                        WPARAM(1),
                        LPARAM(wide.as_ptr() as _),
                        SMTO_ABORTIFHUNG | SMTO_BLOCK,
                        750,
                        None,
                    )
                    .0 != 0
                };
        }
        // VK_PACKET writes literal Unicode, never Enter, Tab or a paste command.
        // Keep multiline/long output in the preview for non-native controls.
        if text.chars().any(char::is_control) || text.len() > 4096 {
            return false;
        }
        let mut keys = Vec::new();
        for unit in text.encode_utf16() {
            for flags in [KEYEVENTF_UNICODE, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP] {
                keys.push(INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: INPUT_0 {
                        ki: KEYBDINPUT {
                            wScan: unit,
                            dwFlags: flags,
                            ..Default::default()
                        },
                    },
                });
            }
        }
        if modifiers_down()
            || !self.current()
            || unsafe { SendInput(&keys, size_of::<INPUT>() as i32) } != keys.len() as u32
        {
            return false;
        }
        // Some custom controls silently ignore VK_PACKET. In that case offer
        // the translation for manual copy, without injecting a second time.
        std::thread::sleep(std::time::Duration::from_millis(120));
        !self.current() || !selection.unchanged(api).unwrap_or(false)
    }
}

fn fits_native_control(hwnd: HWND, units: usize) -> bool {
    let query = |message| unsafe {
        let mut value = 0;
        (SendMessageTimeoutW(
            hwnd,
            message,
            WPARAM(0),
            LPARAM(0),
            SMTO_ABORTIFHUNG | SMTO_BLOCK,
            200,
            Some(&mut value),
        )
        .0 != 0)
            .then_some(value)
    };
    let (Some(limit), Some(length), Some(range)) = (
        query(EM_GETLIMITTEXT),
        query(WM_GETTEXTLENGTH),
        query(EM_GETSEL),
    ) else {
        return false;
    };
    // EM_GETSEL packs two 16-bit offsets. Avoid a partial or truncated write.
    let start = range & 0xffff;
    let end = (range >> 16) & 0xffff;
    end > start && end <= length && units <= limit.saturating_sub(length - (end - start))
}

fn modifiers_down() -> bool {
    [
        VK_CONTROL, VK_MENU, VK_SHIFT, VK_LWIN, VK_RWIN, VK_LBUTTON, VK_RBUTTON,
    ]
    .into_iter()
    .any(|vk| unsafe { GetAsyncKeyState(i32::from(vk.0)) < 0 })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edit_limit_counts_only_replaced_utf16_units() -> Result<()> {
        unsafe {
            // A hidden control, never focus or send input to another app.
            let edit = CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("EDIT"),
                w!("A你好B"),
                WS_POPUP,
                0,
                0,
                200,
                30,
                None,
                None,
                None,
                None,
            )?;
            SendMessageW(edit, EM_SETLIMITTEXT, Some(WPARAM(7)), None);
            SendMessageW(edit, EM_SETSEL, Some(WPARAM(1)), Some(LPARAM(3)));
            assert!(fits_native_control(edit, 5));
            assert!(!fits_native_control(edit, 6));
            SendMessageW(edit, EM_SETSEL, Some(WPARAM(1)), Some(LPARAM(1)));
            assert!(!fits_native_control(edit, 1));
            DestroyWindow(edit)?;
        }
        Ok(())
    }
}
