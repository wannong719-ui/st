use super::*;
use windows::{
    Win32::UI::Controls::{
        ICC_BAR_CLASSES, INITCOMMONCONTROLSEX, InitCommonControlsEx, TOOLTIPS_CLASSW, TTF_IDISHWND,
        TTF_SUBCLASS, TTM_ADDTOOLW, TTM_DELTOOLW, TTM_SETMAXTIPWIDTH, TTS_NOPREFIX, TTTOOLINFOW,
    },
    core::PWSTR,
};

#[derive(PartialEq)]
pub(super) struct Tip {
    id: usize,
    rect: Option<RECT>,
    text: Vec<u16>,
}

impl Tip {
    pub(super) fn button(id: usize, label: &str) -> Self {
        Self {
            id,
            rect: None,
            text: label.encode_utf16().chain(Some(0)).collect(),
        }
    }

    pub(super) fn description(index: usize, rect: RECT, label: &str) -> Self {
        Self {
            rect: Some(rect),
            ..Self::button(index + 1, label)
        }
    }

    fn register(&mut self, state: &State, tooltip: HWND, message: u32) {
        let mut info = TTTOOLINFOW {
            // Use TTTOOLINFO_V2_SIZE for both classic and themed common controls.
            cbSize: std::mem::offset_of!(TTTOOLINFOW, lpReserved) as u32,
            hwnd: state.hwnd,
            uFlags: TTF_SUBCLASS,
            lpszText: PWSTR(self.text.as_mut_ptr()),
            ..Default::default()
        };
        if let Some(rect) = self.rect {
            info.rect = rect;
            info.uId = self.id;
        } else {
            info.uFlags |= TTF_IDISHWND;
            info.uId = state.control(self.id).0 as usize;
        }
        unsafe {
            SendMessageW(
                tooltip,
                message,
                None,
                Some(LPARAM((&raw const info) as isize)),
            );
        }
    }
}

pub(super) struct Tips {
    hwnd: HWND,
    items: Vec<Tip>,
    scale: f32,
}

impl Tips {
    pub(super) fn new(owner: HWND, instance: HINSTANCE) -> Self {
        // The owner destroys the tooltip together with its child controls.
        let hwnd = unsafe {
            let _ = InitCommonControlsEx(&INITCOMMONCONTROLSEX {
                dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
                dwICC: ICC_BAR_CLASSES,
            });
            CreateWindowExW(
                WS_EX_TOPMOST,
                TOOLTIPS_CLASSW,
                None,
                WS_POPUP | WINDOW_STYLE(TTS_NOPREFIX),
                0,
                0,
                0,
                0,
                Some(owner),
                None,
                Some(instance),
                None,
            )
            .unwrap_or_default()
        };
        Self {
            hwnd,
            items: Vec::new(),
            scale: 0.,
        }
    }

    #[cfg(test)]
    pub(super) fn registered(&self) -> usize {
        unsafe {
            SendMessageW(
                self.hwnd,
                windows::Win32::UI::Controls::TTM_GETTOOLCOUNT,
                None,
                None,
            )
            .0 as usize
        }
    }

    pub(super) fn sync(&mut self, state: &State, items: &mut Vec<Tip>, scale: f32) {
        // Keep native hover timers alive across repaints. Row IDs are reused
        // after searching, paging, or changing the enabled state.
        if self.items == *items && self.scale == scale {
            return;
        }
        if !self.hwnd.is_invalid() {
            unsafe {
                SendMessageW(
                    self.hwnd,
                    TTM_SETMAXTIPWIDTH,
                    None,
                    Some(LPARAM((420. * scale) as isize)),
                );
            }
            for tip in &mut self.items {
                tip.register(state, self.hwnd, TTM_DELTOOLW);
            }
            for tip in items.iter_mut() {
                tip.register(state, self.hwnd, TTM_ADDTOOLW);
            }
        }
        self.scale = scale;
        std::mem::swap(&mut self.items, items);
        if state
            .hovered
            .get()
            .is_some_and(|id| !self.tracks(state, id))
        {
            state.hovered.set(None);
        }
    }

    fn tracks(&self, state: &State, id: usize) -> bool {
        if state.download.borrow().is_some() {
            matches!(id, DOWNLOAD_CANCEL | DOWNLOAD_ACCEPT | DOWNLOAD_CLOSE)
        } else {
            self.items.iter().any(|t| t.rect.is_none() && t.id == id)
        }
    }
}

impl State {
    pub(super) fn track_action(&self, msg: &MSG) {
        let current = self.hovered.get();
        if msg.message != WM_MOUSEMOVE {
            if current.is_some_and(|id| self.control(id) == msg.hwnd) {
                self.hovered.set(None);
                let _ = self.refresh();
            }
            return;
        }
        let Some(id) = self
            .controls
            .iter()
            .find_map(|&(id, hwnd)| (hwnd == msg.hwnd).then_some(id))
        else {
            return;
        };
        if current == Some(id) || !self.tips.borrow().tracks(self, id) {
            return;
        }
        unsafe {
            let _ = TrackMouseEvent(&mut TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: msg.hwnd,
                ..Default::default()
            });
        }
        self.hovered.set(Some(id));
        let _ = self.refresh();
    }
}
