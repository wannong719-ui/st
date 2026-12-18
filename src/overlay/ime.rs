use std::cell::Cell;
use windows::Win32::{
    Foundation::{HWND, POINT, RECT},
    Graphics::Direct2D::Common::D2D_RECT_F,
    UI::{
        Input::{Ime::*, KeyboardAndMouse::GetFocus},
        WindowsAndMessaging::{CreateCaret, DestroyCaret, SetCaretPos},
    },
};

// DirectWrite and IMM both use overlay client pixels, even when the virtual
// desktop starts at a negative coordinate. Keep clipped lines inside the crop.
pub(super) fn caret_rect(caret: D2D_RECT_F, bounds: RECT) -> RECT {
    let left = (caret.left.round() as i32).clamp(bounds.left, bounds.right - 1);
    let top = (caret.top.round() as i32).clamp(bounds.top, bounds.bottom - 1);
    RECT {
        left,
        top,
        right: (caret.right.round() as i32).clamp(left + 1, bounds.right),
        bottom: (caret.bottom.round() as i32).clamp(top + 1, bounds.bottom),
    }
}

#[derive(Default)]
pub(super) struct Anchor {
    rect: Cell<Option<RECT>>,
    owns_caret: Cell<bool>,
}

impl Anchor {
    pub(super) fn update(&self, hwnd: HWND, rect: Option<RECT>) {
        let previous = self.rect.replace(rect);
        if previous == rect {
            return;
        }
        // Some input methods query the system caret. Keep it hidden so only
        // the existing Direct2D caret blinks, including on transparent canvases.
        let size = |r: RECT| (r.right - r.left, r.bottom - r.top);
        unsafe {
            if previous.map(size) != rect.map(size) && self.owns_caret.replace(false) {
                let _ = DestroyCaret();
            }
            let Some(r) = rect else { return };
            if GetFocus() == hwnd {
                if !self.owns_caret.get() {
                    let (width, height) = size(r);
                    self.owns_caret
                        .set(CreateCaret(hwnd, None, width, height).is_ok());
                }
                if self.owns_caret.get() {
                    let _ = SetCaretPos(r.left, r.top);
                }
            }
        }
        self.place(hwnd);
    }

    pub(super) fn place(&self, hwnd: HWND) {
        let Some(rect) = self.rect.get() else { return };
        unsafe {
            let context = ImmGetContext(hwnd);
            if context.is_invalid() {
                return;
            }
            let _ = ImmSetCompositionWindow(
                context,
                &COMPOSITIONFORM {
                    dwStyle: CFS_POINT,
                    ptCurrentPos: POINT {
                        x: rect.left,
                        y: rect.top,
                    },
                    ..Default::default()
                },
            );
            // Prefer below the insertion point. Allow the IME to flip above
            // the line if there is not enough room at the monitor edge.
            let _ = ImmSetCandidateWindow(
                context,
                &CANDIDATEFORM {
                    dwIndex: 0,
                    dwStyle: CFS_EXCLUDE,
                    ptCurrentPos: POINT {
                        x: rect.left,
                        y: rect.bottom,
                    },
                    rcArea: rect,
                },
            );
            let _ = ImmReleaseContext(hwnd, context);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        capture::Monitor,
        overlay::{
            RegionSnapshot, SelectionMode, Tool,
            tests::{send_mouse, test_overlay_with_regions},
        },
    };
    use windows::{
        Win32::{
            Foundation::{LPARAM, WPARAM},
            UI::{
                Input::KeyboardAndMouse::{GetKeyboardLayout, VK_RETURN},
                WindowsAndMessaging::*,
            },
        },
        core::Result,
    };

    #[test]
    fn ime_tracks_the_annotation_in_client_pixels() -> Result<()> {
        let screen = RECT {
            left: -800,
            top: -100,
            right: 0,
            bottom: 400,
        };
        let regions = RegionSnapshot::for_monitors(
            screen,
            &[Monitor {
                bounds: screen,
                work: screen,
                dpi: 144,
            }],
        );
        let overlay = test_overlay_with_regions(screen, regions)?;
        let state = unsafe { overlay.state.as_ref() };
        state.selection.borrow_mut().mode = SelectionMode::Locked(state.regions.fullscreen());
        state.editor.borrow_mut().tool = Some(Tool::Text);
        let hwnd = overlay.hwnd();
        let send = |message, key| unsafe {
            SendMessageW(hwnd, message, Some(WPARAM(key)), None);
        };
        let check = || {
            let rect = state.ime.rect.get().unwrap();
            unsafe {
                let context = ImmGetContext(hwnd);
                // Windows installations without IME support still exercise layout.
                if context.is_invalid() {
                    eprintln!("No Windows IME context; checking layout only");
                } else {
                    let mut composition = COMPOSITIONFORM::default();
                    let mut candidate = CANDIDATEFORM::default();
                    let composed = ImmGetCompositionWindow(context, &mut composition);
                    let placed = ImmGetCandidateWindow(context, 0, &mut candidate);
                    let _ = ImmReleaseContext(hwnd, context);
                    assert!(composed.as_bool() && placed.as_bool());
                    assert_eq!(composition.dwStyle, CFS_POINT);
                    assert_eq!(composition.ptCurrentPos.x, rect.left);
                    assert_eq!(composition.ptCurrentPos.y, rect.top);
                    assert_eq!(candidate.dwStyle, CFS_EXCLUDE);
                    assert_eq!(candidate.ptCurrentPos.x, rect.left);
                    assert_eq!(candidate.ptCurrentPos.y, rect.bottom);
                    assert_eq!(candidate.rcArea, rect);
                }
            }
            rect
        };
        send_mouse(&overlay, WM_LBUTTONDOWN, 610, 180);
        send_mouse(&overlay, WM_LBUTTONUP, 610, 180);
        let initial = check();
        assert_eq!(initial.left, 610);
        assert_eq!(initial.right - initial.left, 3);
        unsafe {
            // A newly selected IME may have forgotten the previous position.
            let context = ImmGetContext(hwnd);
            if !context.is_invalid() {
                let _ = ImmSetCompositionWindow(context, &COMPOSITIONFORM::default());
                let _ = ImmReleaseContext(hwnd, context);
            }
            SendMessageW(
                hwnd,
                WM_INPUTLANGCHANGE,
                None,
                Some(LPARAM(GetKeyboardLayout(0).0 as isize)),
            );
        }
        assert_eq!(check(), initial);
        send(WM_CHAR, '中' as usize);
        assert!(check().left > initial.left);
        send(WM_CHAR, 8);
        assert_eq!(check(), initial);
        for ch in "中文输入自动换行后候选框跟随文字".chars() {
            send(WM_CHAR, ch as usize);
        }
        let wrapped = check();
        assert!(wrapped.top > initial.top);
        send(WM_KILLFOCUS, 0);
        assert!(state.ime.rect.get().is_none());
        send(WM_SETFOCUS, 0);
        assert_eq!(check(), wrapped);
        send(WM_KEYDOWN, VK_RETURN.0 as usize);
        assert!(state.ime.rect.get().is_none());
        Ok(())
    }
}
