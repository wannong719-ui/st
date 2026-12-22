//! Modal prompts share ST painting while USER32 handles owner disabling,
//! keyboard traversal, accessibility and the nested message loop.
use super::{Anchor, Button, Font, Style};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Controls::{DRAWITEMSTRUCT, ODT_BUTTON},
            Input::KeyboardAndMouse::*,
            WindowsAndMessaging::*,
        },
    },
    core::{PCWSTR, Result, w},
};

const ACCEPT: usize = 10;
const CANCEL: usize = 2;
const CLOSE: usize = 11;
const BODY: usize = 12;

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Info,
    Changelog,
    Error,
    Confirm,
    Destructive,
}

pub(crate) fn confirm(
    owner: HWND,
    title: &str,
    message: &str,
    action: &str,
    destructive: bool,
) -> bool {
    show(
        Some(owner),
        title,
        message,
        action,
        if destructive {
            Kind::Destructive
        } else {
            Kind::Confirm
        },
    )
}

pub(crate) fn changelog(owner: HWND) {
    let notes = include_str!("../changelog.txt")
        .lines()
        .collect::<Vec<_>>()
        .join("\r\n");
    show(Some(owner), "更新日志", &notes, "关闭", Kind::Changelog);
}

pub(crate) fn clear_history(owner: HWND) -> bool {
    confirm(
        owner,
        "清空截图历史？",
        "所有截图历史记录都将被删除，此操作无法撤销。\r\n已单独保存的图片不受影响。",
        "清空",
        true,
    )
}

pub(crate) fn error(owner: Option<HWND>, title: &str, message: &str) {
    show(owner, title, message, "知道了", Kind::Error);
}

#[cfg(not(test))]
pub(crate) fn info(owner: HWND, title: &str, message: &str) {
    show(Some(owner), title, message, "知道了", Kind::Info);
}

struct Prompt<'a> {
    style: Style,
    title: &'a str,
    message: &'a str,
    action: &'a str,
    kind: Kind,
    rect: RECT,
    width: i32,
    height: i32,
    scroll: bool,
}

// Empty dialog resource: no menu, default dialog class, no resource title.
#[repr(C, align(4))]
struct Template {
    header: DLGTEMPLATE,
    fields: [u16; 3],
}

fn show(owner: Option<HWND>, title: &str, message: &str, action: &str, kind: Kind) -> bool {
    let result = (|| -> Result<bool> {
        let prompt = Prompt::new(owner, title, message, action, kind)?;
        let template = Template {
            header: DLGTEMPLATE {
                style: WS_POPUP.0 | WS_CLIPCHILDREN.0 | DS_SETFOREGROUND as u32,
                dwExtendedStyle: WS_EX_TOOLWINDOW.0,
                cx: 200,
                cy: 100,
                ..Default::default()
            },
            fields: [0; 3],
        };
        // DialogBox is synchronous. The borrowed strings remain valid until
        // all controls and the modal window have been destroyed.
        let answer = unsafe {
            DialogBoxIndirectParamW(
                Some(HINSTANCE(GetModuleHandleW(None)?.0)),
                &template.header,
                owner,
                Some(proc),
                LPARAM((&raw const prompt) as isize),
            )
        };
        if answer == -1 {
            return Err(windows::core::Error::from_thread());
        }
        Ok(answer == ACCEPT as isize)
    })();
    result.unwrap_or_else(|err| {
        crate::log_error("无法显示提示窗口", &err);
        false
    })
}

impl<'a> Prompt<'a> {
    fn new(
        owner: Option<HWND>,
        title: &'a str,
        message: &'a str,
        action: &'a str,
        kind: Kind,
    ) -> Result<Self> {
        let mut bounds = RECT::default();
        let visible = owner.is_some_and(|hwnd| unsafe {
            IsWindowVisible(hwnd).as_bool()
                && !IsIconic(hwnd).as_bool()
                && GetWindowRect(hwnd, &mut bounds).is_ok()
        });
        let center = |r: RECT| POINT {
            x: r.left + (r.right - r.left) / 2,
            y: r.top + (r.bottom - r.top) / 2,
        };
        let anchor = if visible {
            Anchor::at(center(bounds))?
        } else {
            Anchor::cursor()?
        };
        let work = anchor.work;
        let origin = center(if visible { bounds } else { work });
        let scale = anchor
            .scale
            .min((work.right - work.left) as f32 / 368.)
            .min((work.bottom - work.top) as f32 / 220.);
        let style = Style::new(scale, super::light())?;
        let (max_width, max_body) = if kind == Kind::Changelog {
            (560, 400)
        } else {
            (468, 320)
        };
        let width = max_width.min(((work.right - work.left) as f32 / scale) as i32);
        let scratch = crate::pin::Surface::new(SIZE { cx: 1, cy: 1 })?;
        let text_height =
            style.paragraph(scratch.dc, message, [0, 0, width - 52, 2000], 0, true) + 6;
        let max_height = max_body.min(((work.bottom - work.top) as f32 / scale) as i32 - 156);
        let height = 148 + text_height.clamp(42, max_height);
        let (w, h) = (style.px(width), style.px(height));
        let left = (origin.x - w / 2).clamp(work.left, (work.right - w).max(work.left));
        let top = (origin.y - h / 2).clamp(work.top, (work.bottom - h).max(work.top));
        Ok(Self {
            style,
            title,
            message,
            action,
            kind,
            rect: RECT {
                left,
                top,
                right: left + w,
                bottom: top + h,
            },
            width,
            height,
            scroll: text_height > max_height,
        })
    }

    fn confirm(&self) -> bool {
        matches!(self.kind, Kind::Confirm | Kind::Destructive)
    }

    fn init(&self, hwnd: HWND) -> Result<()> {
        let r = self.rect;
        let px = |x| self.style.px(x);
        let title: Vec<_> = self.title.encode_utf16().chain(Some(0)).collect();
        unsafe {
            SetWindowTextW(hwnd, PCWSTR(title.as_ptr()))?;
            SetWindowPos(
                hwnd,
                None,
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
                SWP_NOZORDER | SWP_NOACTIVATE,
            )?;
            super::frame(hwnd, self.style.theme);
            let child = |id: usize, label: &str, x, y, width, height| -> Result<HWND> {
                let text: Vec<_> = label.encode_utf16().chain(Some(0)).collect();
                let (class, flags) = if id == BODY {
                    (
                        w!("EDIT"),
                        WINDOW_STYLE((ES_READONLY | ES_MULTILINE | ES_AUTOVSCROLL) as u32)
                            | WS_TABSTOP
                            | if self.scroll {
                                WS_VSCROLL
                            } else {
                                WINDOW_STYLE(0)
                            },
                    )
                } else {
                    (w!("BUTTON"), WINDOW_STYLE(BS_OWNERDRAW as u32) | WS_TABSTOP)
                };
                let control = CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    class,
                    PCWSTR(text.as_ptr()),
                    WS_CHILD | WS_VISIBLE | flags,
                    px(x),
                    px(y),
                    px(width),
                    px(height),
                    Some(hwnd),
                    Some(HMENU(id as _)),
                    None,
                    None,
                )?;
                if id == BODY {
                    super::control_theme(control, self.style.theme.light);
                    SendMessageW(
                        control,
                        WM_SETFONT,
                        Some(WPARAM(self.style.body_font().0 as usize)),
                        Some(LPARAM(1)),
                    );
                    super::sync_scrollbar(control, self.style.body_font());
                } else {
                    super::track_button(control);
                }
                Ok(control)
            };
            let y = self.height - 60;
            let cancel = if self.confirm() {
                Some(child(CANCEL, "取消", self.width - 228, y, 90, 36)?)
            } else {
                None
            };
            let accept = child(ACCEPT, self.action, self.width - 128, y, 104, 36)?;
            child(CLOSE, "关闭", self.width - 48, 16, 32, 32)?;
            let body = child(
                BODY,
                self.message,
                24,
                70,
                self.width - 48,
                self.height - 148,
            )?;
            let _ = SetFocus(Some(if self.kind == Kind::Changelog {
                body
            } else {
                cancel.unwrap_or(accept)
            }));
        }
        Ok(())
    }

    fn paint(&self, dc: HDC) {
        let c = self.style.draw(dc);
        let t = self.style.theme;
        c.fill([0, 0, self.width, self.height], 0, t.line);
        c.fill([1, 1, self.width - 2, self.height - 2], 0, t.bg);
        let warn = matches!(self.kind, Kind::Error | Kind::Destructive);
        c.fill(
            [22, 18, 32, 32],
            10,
            if warn {
                t.tone(0xffebee, 0x512f39)
            } else {
                t.tint
            },
        );
        c.text(
            if warn {
                "\u{e7ba}"
            } else if self.kind == Kind::Changelog {
                "\u{e81c}"
            } else {
                "\u{e946}"
            },
            Font::Icon,
            [22, 18, 32, 32],
            DT_CENTER,
            if warn { t.danger } else { t.accent },
        );
        c.text(
            self.title,
            Font::Title,
            [65, 16, self.width - 124, 36],
            DT_LEFT,
            t.text,
        );
    }
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> isize {
    unsafe {
        if msg == WM_INITDIALOG {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, lp.0);
            let p = &*(lp.0 as *const Prompt<'_>);
            if let Err(err) = p.init(hwnd) {
                crate::log_error("初始化提示窗口失败", &err);
                let _ = EndDialog(hwnd, CANCEL as isize);
            }
            #[cfg(test)]
            tests::exercise(hwnd);
            return 0;
        }
        let Some(p) = (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Prompt<'_>).as_ref() else {
            return 0;
        };
        match msg {
            WM_CLOSE => {
                let _ = EndDialog(hwnd, CANCEL as isize);
            }
            WM_COMMAND if wp.0 >> 16 == 0 => {
                let id = wp.0 & 0xffff;
                let answer = match id {
                    CANCEL | CLOSE => CANCEL,
                    ACCEPT => ACCEPT,
                    1 if !p.confirm() || GetDlgCtrlID(GetFocus()) == ACCEPT as i32 => ACCEPT,
                    1 => CANCEL,
                    _ => return 0,
                };
                let _ = EndDialog(hwnd, answer as isize);
            }
            WM_DRAWITEM if lp.0 != 0 => {
                let item = &*(lp.0 as *const DRAWITEMSTRUCT);
                if item.CtlType != ODT_BUTTON {
                    return 0;
                }
                p.style.button(
                    item,
                    match item.CtlID as usize {
                        CLOSE => Button::Close,
                        CANCEL => Button::Normal,
                        _ if p.kind == Kind::Destructive => Button::Danger,
                        _ => Button::Primary,
                    },
                );
            }
            WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT | WM_CTLCOLORDLG => {
                return super::control_color(HDC(wp.0 as _), p.style.theme.muted, p.style.theme.bg);
            }
            WM_ERASEBKGND => return 1,
            WM_PRINTCLIENT => p.paint(HDC(wp.0 as _)),
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &mut ps);
                p.paint(dc);
                let _ = EndPaint(hwnd, &ps);
            }
            WM_LBUTTONDOWN if (lp.0 >> 16) < p.style.px(62) as isize => {
                let _ = ReleaseCapture();
                SendMessageW(
                    hwnd,
                    WM_NCLBUTTONDOWN,
                    Some(WPARAM(HTCAPTION as usize)),
                    None,
                );
            }
            WM_NCDESTROY => {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                return 0;
            }
            _ => return 0,
        }
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{popup, settings::Appearance};
    use std::cell::{Cell, RefCell};
    thread_local! {
        static SCROLL:Cell<bool>=const{Cell::new(false)};
        static INPUT:Cell<Option<u16>>=const{Cell::new(None)};
        static OUTPUT:RefCell<Option<(i32,crate::pin::Surface)>>=const{RefCell::new(None)};
    }

    // Exercise the real dialog manager before the modal window becomes visible.
    // All messages target the test's own controls and no OS input is injected.
    pub(super) fn exercise(hwnd: HWND) {
        let Some(key) = INPUT.take() else { return };
        unsafe {
            let control = GetFocus();
            if let Ok(edit) = GetDlgItem(Some(hwnd), BODY as i32) {
                SCROLL.set(GetWindowLongW(edit, GWL_STYLE) as u32 & WS_VSCROLL.0 != 0);
            }
            if let Ok(image) = popup::client_preview(hwnd) {
                OUTPUT.replace(Some((GetDlgCtrlID(control), image)));
            }
            if key == 0 {
                SendMessageW(hwnd, WM_COMMAND, Some(WPARAM(ACCEPT)), None);
            } else {
                let msg = MSG {
                    hwnd: control,
                    message: WM_KEYDOWN,
                    wParam: WPARAM(key as usize),
                    ..Default::default()
                };
                if !IsDialogMessageW(hwnd, &msg).as_bool() {
                    let _ = EndDialog(hwnd, 0);
                }
            }
        }
    }

    #[test]
    #[ignore = "requires Windows dialog manager"]
    fn prompt_controls() -> Result<()> {
        for (mode, key, kind, answer, name) in [
            (
                Appearance::Light,
                VK_RETURN.0,
                Kind::Destructive,
                false,
                "confirm-light.png",
            ),
            (
                Appearance::Dark,
                0,
                Kind::Destructive,
                true,
                "confirm-dark.png",
            ),
            (
                Appearance::Light,
                VK_ESCAPE.0,
                Kind::Info,
                false,
                "info-light.png",
            ),
            (
                Appearance::Dark,
                VK_RETURN.0,
                Kind::Error,
                true,
                "error-dark.png",
            ),
        ] {
            popup::set_appearance(mode);
            INPUT.set(Some(key));
            let (title, text, action) = match kind {
                Kind::Destructive => (
                    "清空截图历史？",
                    "所有截图历史记录都将被删除，此操作无法撤销。\r\n已单独保存的图片不受影响。",
                    "清空",
                ),
                Kind::Error => (
                    "下载失败",
                    "暂时无法连接到插件目录，请检查网络连接后再试。",
                    "知道了",
                ),
                _ => (
                    "打开链接",
                    "无法打开默认浏览器，请手动访问以下地址。\r\n\r\nhttps://github.com/wannong719-ui/st",
                    "知道了",
                ),
            };
            let result = show(None, title, text, action, kind);
            let (id, image) = OUTPUT.take().expect("dialog initialized");
            popup::preview(&image, name);
            assert_eq!(result, answer, "{name}");
            assert!(!SCROLL.get(), "{name}");
            assert_eq!(
                id as usize,
                if kind == Kind::Destructive {
                    CANCEL
                } else {
                    ACCEPT
                }
            );
        }
        INPUT.set(Some(VK_ESCAPE.0));
        changelog(HWND::default());
        let (id, image) = OUTPUT.take().expect("changelog initialized");
        popup::preview(&image, "changelog.png");
        assert_eq!(id as usize, BODY);
        assert!(SCROLL.get());
        let long = format!(
            "文件已存在，替换后原来的内容将丢失。\r\n\r\nD:\\{}截图.png",
            "FolderName\\".repeat(120)
        );
        INPUT.set(Some(VK_ESCAPE.0));
        assert!(!show(
            None,
            "替换已有文件？",
            &long,
            "替换",
            Kind::Destructive
        ));
        assert!(SCROLL.get(), "long paths must be scrollable");
        Ok(())
    }
}
