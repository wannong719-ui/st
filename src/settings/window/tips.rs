use super::*;
use crate::popup::hint::Bubble;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
pub(super) const TIP_TIMER: usize = 2;

#[derive(PartialEq)]
pub(super) struct Tip {
    id: usize,
    rect: Option<RECT>,
    text: String,
}

impl Tip {
    pub(super) fn button(id: usize, label: &str) -> Self {
        Self {
            id,
            rect: None,
            text: label.to_owned(),
        }
    }

    pub(super) fn description(index: usize, rect: RECT, label: &str) -> Self {
        Self {
            rect: Some(rect),
            ..Self::button(index + 1, label)
        }
    }
}

#[derive(Default)]
pub(super) struct Tips {
    items: Vec<Tip>,
    scale: f32,
    light: bool,
    current: Option<(usize, HWND)>,
    bubble: Option<Bubble>,
}

impl Tips {
    #[cfg(test)]
    pub(super) fn registered(&self) -> usize {
        self.items.len()
    }

    pub(super) fn clear(&mut self, hwnd: HWND) {
        if self.current.take().is_some() {
            unsafe {
                let _ = KillTimer(Some(hwnd), TIP_TIMER);
            }
        }
        self.bubble = None;
    }

    fn target(&self, state: &State, hwnd: HWND, mut point: POINT) -> Option<usize> {
        if !unsafe { ScreenToClient(state.hwnd, &mut point) }.as_bool() {
            return None;
        }
        self.items.iter().position(|t| match t.rect {
            Some(r) => {
                hwnd == state.hwnd
                    && point.x >= r.left
                    && point.x < r.right
                    && point.y >= r.top
                    && point.y < r.bottom
            }
            None => state.control(t.id) == hwnd,
        })
    }

    pub(super) fn event(&mut self, state: &State, msg: &MSG) {
        match msg.message {
            WM_MOUSEMOVE => {
                let next = self.target(state, msg.hwnd, msg.pt).map(|i| (i, msg.hwnd));
                if self.current == next {
                    return;
                }
                self.clear(state.hwnd);
                if next.is_some() {
                    self.current = next;
                    unsafe {
                        let _ = TrackMouseEvent(&mut TRACKMOUSEEVENT {
                            cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: msg.hwnd,
                            ..Default::default()
                        });
                        SetTimer(Some(state.hwnd), TIP_TIMER, 450, None);
                    }
                }
            }
            WM_MOUSELEAVE if self.current.is_some_and(|(_, h)| h == msg.hwnd) => {
                self.clear(state.hwnd)
            }
            WM_KEYDOWN | WM_SYSKEYDOWN | WM_HOTKEY | WM_LBUTTONDOWN | WM_RBUTTONDOWN
            | WM_MBUTTONDOWN | WM_MOUSEWHEEL | WM_NCMOUSEMOVE => self.clear(state.hwnd),
            _ => {}
        }
    }

    pub(super) fn timer(&mut self, state: &State) {
        unsafe {
            let _ = KillTimer(Some(state.hwnd), TIP_TIMER);
            let Some((i, hwnd)) = self.current else {
                return;
            };
            let mut point = POINT::default();
            if GetCursorPos(&mut point).is_err()
                || WindowFromPoint(point) != hwnd
                || GetForegroundWindow() != state.hwnd
                || self.target(state, hwnd, point) != Some(i)
            {
                self.clear(state.hwnd);
                return;
            }
            self.bubble = Bubble::hover(point, &self.items[i].text, self.light).ok();
        }
    }

    pub(super) fn sync(&mut self, state: &State, items: &mut Vec<Tip>, scale: f32) {
        if self.items == *items && self.scale == scale && self.light == state.theme.get().light {
            return;
        }
        self.clear(state.hwnd);
        self.light = state.theme.get().light;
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
        if state.prompt.borrow().is_some() {
            matches!(id, PROMPT_CANCEL | PROMPT_ACCEPT | PROMPT_CLOSE)
        } else {
            is_choice(id) || self.items.iter().any(|t| t.rect.is_none() && t.id == id)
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
            .borrow()
            .iter()
            .chain(self.choice_controls.borrow().iter())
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
