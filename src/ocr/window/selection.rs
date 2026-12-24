use super::*;
use std::ops::Range;
use windows::{
    Data::Text::WordsSegmenter,
    Win32::UI::{
        Controls::{
            EM_CHARFROMPOS, EM_GETFIRSTVISIBLELINE, EM_GETSEL, EM_LINEINDEX, EM_POSFROMCHAR,
        },
        HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi},
    },
    core::HSTRING,
};

// Observe the native selection after normal editing and dragging. Only the
// double and third presses replace the edit control's mouse handling.
pub(super) unsafe extern "system" fn proc(
    edit: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    id: usize,
    _: usize,
) -> LRESULT {
    unsafe {
        let Ok(parent) = GetParent(edit) else {
            return DefSubclassProc(edit, msg, wp, lp);
        };
        let Some(state) = state(parent) else {
            return DefSubclassProc(edit, msg, wp, lp);
        };
        let (selection, other) = if id == EDIT {
            (&state.selection, OUTPUT)
        } else {
            (&state.output_selection, EDIT)
        };
        match msg {
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK if selection.click(edit, msg, wp, lp) => {
                return LRESULT(0);
            }
            WM_SETFOCUS if state.translation.active() => {
                if let Ok(peer) = GetDlgItem(Some(parent), other as i32) {
                    SendMessageW(peer, EM_SETSEL, Some(WPARAM(usize::MAX)), None);
                }
            }
            WM_SETTEXT => selection.changed(),
            WM_KILLFOCUS | WM_MOUSEWHEEL | WM_KEYDOWN => selection.double.set(None),
            _ => {}
        }
        let result = DefSubclassProc(edit, msg, wp, lp);
        if matches!(
            msg,
            WM_LBUTTONDOWN
                | WM_LBUTTONDBLCLK
                | WM_LBUTTONUP
                | EM_SETSEL
                | WM_KEYDOWN
                | WM_TIMER
                | WM_CHAR
                | WM_UNDO
        ) || msg == WM_MOUSEMOVE && wp.0 & 1 != 0
        {
            selection.update(edit, parent, &state);
        }
        result
    }
}

#[derive(Default)]
pub(super) struct Selection {
    double: Cell<Option<(u32, POINT)>>,
    span: Cell<(usize, usize)>,
    count: Cell<usize>,
    text: RefCell<Option<Rc<Vec<u16>>>>,
}

pub(super) fn range(edit: HWND) -> (usize, usize) {
    let (mut start, mut end) = (0u32, 0u32);
    unsafe {
        SendMessageW(
            edit,
            EM_GETSEL,
            Some(WPARAM((&raw mut start) as usize)),
            Some(LPARAM((&raw mut end) as isize)),
        );
    }
    (start as usize, end as usize)
}

fn line(text: &[u16], at: usize) -> Range<usize> {
    let newline = |c: &u16| matches!(*c, 10 | 13);
    let start = text[..at].iter().rposition(newline).map_or(0, |n| n + 1);
    let end = text[at..]
        .iter()
        .position(newline)
        .map_or(text.len(), |n| n + at);
    start..end
}

fn word(text: &[u16], at: usize) -> Range<usize> {
    let is_low = |c: u16| (0xdc00..=0xdfff).contains(&c);
    let mut start = at;
    if start > 0 && is_low(text[start]) {
        start -= 1;
    }
    let mut end = start + 1;
    if end < text.len() && is_low(text[end]) {
        end += 1;
    }
    let ascii_word = |c: u16| c < 128 && ((c as u8).is_ascii_alphanumeric() || c == 95);
    let space = |c: u16| matches!(c, 9 | 32 | 0x3000);
    if ascii_word(text[start]) || space(text[start]) {
        let same = if space(text[start]) {
            space
        } else {
            ascii_word
        };
        while start > 0 && same(text[start - 1]) {
            start -= 1;
        }
        while end < text.len() && same(text[end]) {
            end += 1;
        }
    } else if text[start] >= 128 {
        // Keep the OS tokenizer local and bounded even on a long unbroken OCR line.
        let mut left = start.saturating_sub(128);
        let mut right = (end + 128).min(text.len());
        if left > 0 && is_low(text[left]) {
            left += 1;
        }
        if right < text.len() && is_low(text[right]) {
            right -= 1;
        }
        let context = HSTRING::from_wide(&text[left..right]);
        if let Ok(token) = WordsSegmenter::CreateWithLanguage(&HSTRING::from("zh-Hans"))
            .and_then(|s| s.GetTokenAt(&context, (start - left) as u32))
            .and_then(|w| w.SourceTextSegment())
        {
            let from = left + token.StartPosition as usize;
            let to = from + token.Length as usize;
            if from <= start && end <= to && to <= right {
                return from..to;
            }
        }
    }
    start..end
}

// EDIT returns the closest insertion point, including on the right half of a
// glyph. Recover the full index from its visual line for documents past 64 Ki.
fn hit(edit: HWND, lp: LPARAM) -> Option<usize> {
    unsafe {
        let raw = SendMessageW(edit, EM_CHARFROMPOS, None, Some(lp)).0 as u32;
        if raw == u32::MAX {
            return None;
        }
        let first = SendMessageW(edit, EM_GETFIRSTVISIBLELINE, None, None).0 as usize;
        let row = first + ((raw >> 16) as u16).wrapping_sub(first as u16) as usize;
        let base = SendMessageW(edit, EM_LINEINDEX, Some(WPARAM(row)), None).0;
        if base < 0 {
            return None;
        }
        let mut at = base as usize + (raw as u16).wrapping_sub(base as u16) as usize;
        let pos = SendMessageW(edit, EM_POSFROMCHAR, Some(WPARAM(at)), None).0;
        if at > base as usize && (pos == -1 || pos as i16 > lp.0 as i16) {
            at -= 1;
        }
        Some(at)
    }
}

impl Selection {
    pub fn changed(&self) {
        self.text.take();
        self.double.set(None);
        self.span.set((0, 0));
        self.count.set(0);
    }

    fn text(&self, edit: HWND) -> Rc<Vec<u16>> {
        if let Some(text) = self.text.borrow().as_ref() {
            return text.clone();
        }
        let text = Rc::new(popup::read_edit(edit));
        self.text.replace(Some(text.clone()));
        text
    }

    fn click(&self, edit: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> bool {
        let previous = self.double.take();
        // MK_SHIFT and MK_CONTROL keep native selection semantics.
        if wp.0 & 0x000c != 0 {
            return false;
        }
        let p = point(lp);
        let now = unsafe { GetMessageTime() as u32 };
        let triple = previous.is_some_and(|(time, last)| unsafe {
            let dpi = GetDpiForWindow(edit);
            now.wrapping_sub(time) <= GetDoubleClickTime()
                && (p.x - last.x).abs() * 2 <= GetSystemMetricsForDpi(SM_CXDOUBLECLK, dpi)
                && (p.y - last.y).abs() * 2 <= GetSystemMetricsForDpi(SM_CYDOUBLECLK, dpi)
        });
        if !triple && msg != WM_LBUTTONDBLCLK {
            return false;
        }
        let Some(at) = hit(edit, lp) else {
            return false;
        };
        let selected = {
            let text = self.text(edit);
            if at >= text.len() {
                return false;
            }
            let row = line(&text, at);
            if row.is_empty() {
                return false;
            }
            if triple {
                row
            } else {
                self.double.set(Some((now, p)));
                let token = word(&text[row.clone()], (at - row.start).min(row.len() - 1));
                row.start + token.start..row.start + token.end
            }
        };
        unsafe {
            let _ = SetFocus(Some(edit));
            SendMessageW(
                edit,
                EM_SETSEL,
                Some(WPARAM(selected.start)),
                Some(LPARAM(selected.end as isize)),
            );
        }
        true
    }

    fn update(&self, edit: HWND, parent: HWND, state: &State) {
        let (start, end) = range(edit);
        let span = if start == end { (0, 0) } else { (start, end) };
        let (old_start, old_end) = self.span.replace(span);
        if (old_start, old_end) == span {
            return;
        }
        let count = if start == end {
            self.text.take();
            0
        } else {
            let text = self.text(edit);
            let count = |a, b| {
                let slice = text.get(a..b).unwrap_or_default();
                char::decode_utf16(slice.iter().copied())
                    .filter(|c| !c.as_ref().is_ok_and(|c| c.is_whitespace()))
                    .count()
            };
            // Dragging one end shouldn't rescan the whole selected document.
            let old = self.count.get();
            if old_start == start && old_end != 0 {
                old.saturating_sub(count(end, old_end)) + count(old_end, end)
            } else if old_end == end {
                old.saturating_sub(count(old_start, start)) + count(start, old_start)
            } else {
                count(start, end)
            }
        };
        self.count.set(count);
        let layout = state.layout(parent);
        let style = state.style.borrow();
        let top = if state.translation.active() {
            HEADER
        } else {
            layout.y
        };
        let rect = RECT {
            left: style.px(layout.x),
            top: style.px(top),
            right: style.px(layout.width),
            bottom: style.px(top + HEADER),
        };
        unsafe {
            let _ = InvalidateRect(Some(parent), Some(&rect), false);
        }
    }

    pub fn paint(&self, c: &popup::Canvas<'_>, right: i32, y: i32, t: popup::Theme) -> bool {
        let n = self.count.get();
        if n == 0 {
            return false;
        }
        let width = 72 + n.ilog10() as i32 * 8;
        c.fill([right - width, y + 15, width, 26], 7, t.tint);
        c.text(
            &format!("已选 {n} 字"),
            Font::Small,
            [right - width, y, width, HEADER],
            DT_CENTER,
            t.accent,
        );
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::{
        Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize},
        LibraryLoader::GetModuleHandleW,
    };

    #[test]
    fn result_selection_click_word_line_and_drag() -> Result<()> {
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
            let instance = HINSTANCE(GetModuleHandleW(None)?.0);
            register(instance)?;
            for light in [true, false] {
                let mut view = View::plain(light);
                view.image = Some(Arc::new(Frame {
                    width: 320,
                    height: 240,
                    pixels: vec![240; 320 * 240 * 4],
                    bounds: RECT::default(),
                }));
                view.translate = true;
                let row = "双击选择文字，三击选择整行。";
                let text = format!(
                    "ST screenshot_02\r\n{row}\r\n\r\n{}",
                    "在原文上直接校对，再切换到翻译即可查看对照结果。即使当前窗口宽度有限，较长的原文自动显示成多行，连续三次点击其中任意一行，仍然可以一次选中这段文字。"
                );
                let hwnd = create(
                    instance,
                    HWND::default(),
                    "文字识别",
                    &text,
                    view,
                    Phase::Ready,
                    true,
                )?;
                let s = state(hwnd).unwrap();
                s.set_mode(hwnd, Mode::Text)?;
                let edit = GetDlgItem(Some(hwnd), EDIT as i32)?;
                assert_ne!(GetClassLongW(edit, GCL_STYLE) & CS_DBLCLKS.0, 0);
                let pos = |child, at| {
                    let n = SendMessageW(child, EM_POSFROMCHAR, Some(WPARAM(at)), None).0;
                    assert_ne!(n, -1);
                    LPARAM(n + (4 << 16) + 1)
                };
                let click = |child, at, msg| {
                    let p = pos(child, at);
                    SendMessageW(child, msg, Some(WPARAM(1)), Some(p));
                    SendMessageW(child, WM_LBUTTONUP, None, Some(p));
                    range(child)
                };
                assert_eq!(click(edit, 6, WM_LBUTTONDOWN), (6, 6));
                assert_eq!(click(edit, 6, WM_LBUTTONDBLCLK), (3, 16));
                assert_eq!(s.selection.count.get(), 13);
                assert_eq!(click(edit, 6, WM_LBUTTONDOWN), (0, 16));
                assert_eq!(s.selection.count.get(), 15);
                assert_eq!(click(edit, 22, WM_LBUTTONDOWN), (22, 22));
                assert_eq!(s.selection.count.get(), 0);
                let edge = LPARAM(pos(edit, 24).0 - 2);
                assert_eq!(hit(edit, edge), Some(23));
                // Windows can split “文字” into individual characters depending
                // on the installed language resources. Check the actual OS token
                // and require exactly one character when no tokenizer is available.
                let expected = WordsSegmenter::CreateWithLanguage(&HSTRING::from("zh-Hans"))
                    .and_then(|s| s.GetTokenAt(&HSTRING::from(row), 4))
                    .and_then(|w| w.Text())
                    .map_or_else(|_| "文".to_owned(), |w| w.to_string_lossy());
                assert!(matches!(expected.as_str(), "文" | "文字"), "{expected:?}");
                let len = expected.encode_utf16().count();
                assert_eq!(click(edit, 22, WM_LBUTTONDBLCLK), (22, 22 + len));
                assert_eq!(s.selection.count.get(), len);
                assert_eq!(
                    click(edit, 22, WM_LBUTTONDOWN),
                    (18, 18 + row.encode_utf16().count())
                );
                super::super::tests::export_result(hwnd, "selection", light, "")?;
                let start = text
                    .find("在原文")
                    .map(|n| text[..n].encode_utf16().count())
                    .unwrap();
                click(edit, start + 58, WM_LBUTTONDOWN);
                click(edit, start + 58, WM_LBUTTONDBLCLK);
                assert_eq!(
                    click(edit, start + 58, WM_LBUTTONDOWN),
                    (start, text.encode_utf16().count())
                );
                let p = pos(edit, 0);
                let q = pos(edit, 2);
                SendMessageW(edit, WM_LBUTTONDOWN, Some(WPARAM(1)), Some(p));
                SendMessageW(edit, WM_MOUSEMOVE, Some(WPARAM(1)), Some(q));
                SendMessageW(edit, WM_LBUTTONUP, None, Some(q));
                assert_eq!(range(edit), (0, 2));
                assert_eq!(s.selection.count.get(), 2);
                s.translation
                    .display(hwnd, Status::Ready, "Translate result");
                s.position(hwnd)?;
                let output = GetDlgItem(Some(hwnd), OUTPUT as i32)?;
                click(output, 3, WM_LBUTTONDOWN);
                assert_eq!(click(output, 3, WM_LBUTTONDBLCLK), (0, 9));
                assert_eq!(s.output_selection.count.get(), 9);
                assert_eq!(s.selection.count.get(), 0);
                assert_eq!(click(output, 3, WM_LBUTTONDOWN), (0, 16));
                assert_eq!(result_text(hwnd)?, text);
                s.back_to_ocr(hwnd)?;
                let prefix = "0123456789abcdef\r\n".repeat(3700);
                let at = prefix.len();
                let long = format!("{prefix}final test 🙂");
                set_text(hwnd, &s, &long, Phase::Ready)?;
                SendMessageW(
                    edit,
                    windows::Win32::UI::Controls::EM_LINESCROLL,
                    None,
                    Some(LPARAM(3700)),
                );
                assert_eq!(click(edit, at + 1, WM_LBUTTONDOWN), (at + 1, at + 1));
                assert_eq!(click(edit, at + 1, WM_LBUTTONDBLCLK), (at, at + 5));
                assert_eq!(click(edit, at + 1, WM_LBUTTONDOWN), (at, at + 13));
                assert_eq!(s.selection.count.get(), 10);
                SendMessageW(
                    edit,
                    EM_SETSEL,
                    Some(WPARAM(at)),
                    Some(LPARAM((at + 5) as isize)),
                );
                assert_eq!(s.selection.count.get(), 5);
                SendMessageW(
                    edit,
                    EM_SETSEL,
                    Some(WPARAM(at)),
                    Some(LPARAM((at + 13) as isize)),
                );
                assert_eq!(s.selection.count.get(), 10);
                DestroyWindow(hwnd)?;
            }
            CoUninitialize();
        }
        Ok(())
    }
}
