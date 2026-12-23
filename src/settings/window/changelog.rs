//! The changelog belongs to About. All distances are in settings canvas units.
use super::*;

pub(super) const TOP: f32 = 94.;
pub(super) const HEIGHT: f32 = 466.;
pub(super) const TRACK: f32 = 805.;

#[derive(Clone, Copy, Default)]
pub(super) struct Scroll {
    pub offset: f32,
    pub limit: f32,
    grab: Option<f32>,
}

impl Scroll {
    pub fn thumb(self) -> (f32, f32) {
        let height = (HEIGHT * HEIGHT / (HEIGHT + self.limit)).max(32.);
        (
            TOP + self.offset * (HEIGHT - height) / self.limit.max(1.),
            height,
        )
    }
}

impl State {
    pub(super) fn leave_changelog(&self) {
        self.stop_changelog_drag();
        self.changelog.set(None);
    }

    pub(super) fn show_changelog(&self, open: bool) -> Result<()> {
        self.leave_changelog();
        if open {
            self.changelog.set(Some(Scroll::default()));
        }
        self.refresh()?;
        unsafe {
            let _ = SetFocus(Some(self.control(if open { BACK } else { CHANGELOG })));
        }
        Ok(())
    }

    pub(super) fn scroll_notes(&self, delta: f32) -> Result<()> {
        let Some(mut scroll) = self.changelog.get() else {
            return Ok(());
        };
        let next = (scroll.offset + delta).clamp(0., scroll.limit);
        if next != scroll.offset {
            scroll.offset = next;
            self.changelog.set(Some(scroll));
            self.refresh()?;
        }
        Ok(())
    }

    pub(super) fn changelog_key(&self, key: VIRTUAL_KEY) -> Result<bool> {
        match key {
            VK_ESCAPE => self.show_changelog(false)?,
            VK_UP => self.scroll_notes(-26.)?,
            VK_DOWN => self.scroll_notes(26.)?,
            VK_PRIOR => self.scroll_notes(36. - HEIGHT)?,
            VK_NEXT => self.scroll_notes(HEIGHT - 36.)?,
            VK_HOME => self.scroll_notes(-f32::MAX)?,
            VK_END => self.scroll_notes(f32::MAX)?,
            _ => return Ok(false),
        }
        Ok(true)
    }

    pub(super) fn stop_changelog_drag(&self) {
        if let Some(mut scroll) = self.changelog.get()
            && scroll.grab.take().is_some()
        {
            self.changelog.set(Some(scroll));
            unsafe {
                if GetCapture() == self.hwnd {
                    let _ = ReleaseCapture();
                }
            }
        }
    }

    pub(super) fn changelog_pointer(&self, msg: u32, lp: LPARAM) -> Result<()> {
        let Some(mut scroll) = self.changelog.get() else {
            return Ok(());
        };
        if scroll.limit <= 0. || (msg != WM_LBUTTONDOWN && scroll.grab.is_none()) {
            return Ok(());
        }
        let mut area = RECT::default();
        unsafe {
            GetClientRect(self.hwnd, &mut area)?;
        }
        let units = WIDTH as f32 / area.right.max(1) as f32;
        let x = lp.0 as i16 as f32 * units;
        let y = (lp.0 >> 16) as i16 as f32 * units;
        let (top, height) = scroll.thumb();
        if msg == WM_LBUTTONDOWN {
            if (x - TRACK).abs() > 9. || !(TOP..=TOP + HEIGHT).contains(&y) {
                return Ok(());
            }
            if !(top..=top + height).contains(&y) {
                return self.scroll_notes(if y < top { 36. - HEIGHT } else { HEIGHT - 36. });
            }
            unsafe {
                SetCapture(self.hwnd);
                if GetCapture() == self.hwnd {
                    scroll.grab = Some(y - top);
                    self.changelog.set(Some(scroll));
                }
            }
        } else if let Some(grab) = scroll.grab {
            if msg == WM_LBUTTONUP {
                self.stop_changelog_drag();
            }
            let offset = (y - grab - TOP) * scroll.limit / (HEIGHT - height);
            self.scroll_notes(offset - scroll.offset)?;
        }
        Ok(())
    }
}
