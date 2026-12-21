use super::*;
use std::time::{Duration, Instant};

pub(super) const GRIP: usize = 240;
pub(super) const WM_GRIP: u32 = WM_APP + 26;
pub(super) const TOP: f32 = 138.;
pub(super) const ROW: f32 = 58.;
pub(super) const SLIDE_TIMER: usize = 3;
const SLIDE: Duration = Duration::from_millis(150);
const DROP: Duration = Duration::from_millis(110);

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Drag {
    pub from: usize,
    pub target: Option<usize>,
    start: POINT,
    pub offset: Option<i32>,
    // All displacements refer to the snapshot taken before the drop.
    shifts: [f32; PER_PAGE],
    since: Option<Instant>,
    pub released: bool,
}

impl Drag {
    fn new(from: usize, start: POINT) -> Self {
        Self {
            from,
            start,
            target: Some(from),
            offset: None,
            shifts: [0.; PER_PAGE],
            since: None,
            released: false,
        }
    }

    fn destination(&self, row: usize) -> f32 {
        let from = self.from % PER_PAGE;
        let to = self.target.unwrap_or(self.from) % PER_PAGE;
        if row > from && row <= to {
            -ROW
        } else if row < from && row >= to {
            ROW
        } else {
            0.
        }
    }

    fn remaining(&self, now: Instant) -> f32 {
        let Some(start) = self.since else { return 0. };
        let duration = if self.released { DROP } else { SLIDE };
        let progress = now.saturating_duration_since(start).as_secs_f32() / duration.as_secs_f32();
        (1. - progress).max(0.).powi(3)
    }

    fn positions(&self, now: Instant) -> [f32; PER_PAGE] {
        let remaining = self.remaining(now);
        std::array::from_fn(|i| {
            let end = self.destination(i);
            end + (self.shifts[i] - end) * remaining
        })
    }

    fn retarget(&mut self, target: Option<usize>, released: bool, now: Instant) {
        // Interrupt from the currently visible positions, even on fast reversals.
        self.shifts = self.positions(now);
        self.target = target;
        self.released = released;
        self.since = Some(now);
    }

    pub(super) fn frame(&self, scale: f32, now: Instant) -> ([f32; PER_PAGE], f32) {
        let mut positions = self.positions(now);
        let from = self.from % PER_PAGE;
        let to = self.target.unwrap_or(self.from) % PER_PAGE;
        let lift = if self.released {
            self.remaining(now)
        } else {
            1.
        };
        let end = (to as f32 - from as f32) * ROW;
        positions[from] = end + (self.offset.unwrap_or_default() as f32 / scale - end) * lift;
        (positions, lift)
    }
}

fn mouse_point(lp: LPARAM) -> POINT {
    POINT {
        x: lp.0 as i16 as i32,
        y: (lp.0 >> 16) as i16 as i32,
    }
}

// Capture on the panel so releasing over another button never invokes it.
// Leave keyboard activation to the native button.
pub(super) unsafe extern "system" fn grip_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    id: usize,
    _: usize,
) -> LRESULT {
    unsafe {
        if msg == WM_LBUTTONDOWN
            && let Ok(parent) = GetParent(hwnd)
        {
            return SendMessageW(parent, WM_GRIP, Some(WPARAM(id)), Some(lp));
        }
        DefSubclassProc(hwnd, msg, wp, lp)
    }
}

impl State {
    // Without a search query the sortable rows form one continuous prefix on
    // both the All and Enabled tabs. Page offsets then match the full list.
    pub(super) fn sortable_count(&self, empty_query: bool) -> usize {
        if self.page.get() != Page::Extensions
            || self.filter.get() > 1
            || !empty_query
            || self.editor.borrow().is_some()
            || self.prompt.borrow().is_some()
        {
            return 0;
        }
        extensions::active_tools(&self.items.borrow()).count()
    }

    fn grip_position(&self, id: usize) -> Option<(usize, usize)> {
        let count = self.sortable_count(control_text(self.control(SEARCH)).is_empty());
        let from = self.plugin_page.get() * PER_PAGE + id.checked_sub(GRIP)?;
        (count > 1 && from < count).then_some((from, count))
    }

    pub(super) fn start_drag(&self, id: usize, lp: LPARAM) -> Result<()> {
        self.stop_drag();
        let Some((from, _)) = self.grip_position(id) else {
            return Ok(());
        };
        self.tips.borrow_mut().clear(self.hwnd);
        self.hovered.set(None);
        let mut start = [mouse_point(lp)];
        unsafe {
            MapWindowPoints(Some(self.control(id)), Some(self.hwnd), &mut start);
            SetCapture(self.hwnd);
            if GetCapture() != self.hwnd {
                return Ok(());
            }
            if let Ok(cursor) = LoadCursorW(None, IDC_SIZENS) {
                SetCursor(Some(cursor));
            }
        }
        self.drag.set(Some(Drag::new(from, start[0])));
        self.refresh()
    }

    pub(super) fn stop_drag(&self) -> bool {
        let Some(drag) = self.drag.take() else {
            return false;
        };
        unsafe {
            let _ = KillTimer(Some(self.hwnd), SLIDE_TIMER);
            if !drag.released && GetCapture() == self.hwnd {
                let _ = ReleaseCapture();
            }
        }
        true
    }

    fn animate(&self, drag: &mut Drag, target: Option<usize>, release: bool) {
        drag.retarget(target, release, Instant::now());
        if unsafe { SetTimer(Some(self.hwnd), SLIDE_TIMER, 15, None) } == 0 {
            drag.since = None;
        }
    }

    pub(super) fn slide_tick(&self, now: Instant) -> Result<()> {
        let Some(mut drag) = self.drag.get() else {
            return Ok(());
        };
        if drag.remaining(now) == 0. {
            if drag.released {
                self.stop_drag();
                return self.refresh();
            }
            unsafe {
                let _ = KillTimer(Some(self.hwnd), SLIDE_TIMER);
            }
            drag.since = None;
            self.drag.set(Some(drag));
        }
        self.repaint_drag(drag, now)
    }

    // Reuse the list snapshot between full refreshes. No native button
    // moves or changes its hit target while following the pointer.
    fn repaint_drag(&self, drag: Drag, now: Instant) -> Result<()> {
        let area = {
            let canvas = self.canvas.borrow();
            let surface = self.surface.borrow();
            match (canvas.as_ref(), surface.as_ref()) {
                (Some(c), Some(s)) => c.draw_drag(s.dc, drag, now)?,
                _ => None,
            }
        };
        let Some(area) = area else {
            return self.refresh();
        };
        unsafe {
            let _ = RedrawWindow(
                Some(self.hwnd),
                Some(&area),
                None,
                RDW_INVALIDATE | RDW_ALLCHILDREN,
            );
        }
        Ok(())
    }

    pub(super) fn move_drag(&self, lp: LPARAM, release: bool) -> Result<()> {
        let Some(mut drag) = self.drag.get() else {
            return Ok(());
        };
        if drag.released {
            return Ok(());
        }
        let mut rect = RECT::default();
        unsafe {
            GetClientRect(self.hwnd, &mut rect)?;
        }
        let scale = rect.right as f32 / WIDTH as f32;
        let pt = mouse_point(lp);
        let x = pt.x as f32 / scale;
        let y = pt.y as f32 / scale;
        let first = self.plugin_page.get() * PER_PAGE;
        let row = ((y - TOP) / ROW).floor() as usize;
        let target = (y >= TOP
            && (208.0..818.0).contains(&x)
            && row < PER_PAGE
            && first + row < self.sortable_count(true))
        .then_some(first + row);
        let dy = pt.y - drag.start.y;
        if drag.offset.is_some() || dy.abs().max((pt.x - drag.start.x).abs()) as f32 >= 4. * scale {
            drag.offset = Some(dy);
        }
        if !release {
            if drag.offset.is_some() && drag.target != target {
                self.animate(&mut drag, target, false);
            }
            let previous = self.drag.replace(Some(drag));
            if previous != Some(drag) && drag.offset.is_some() {
                return self.repaint_drag(drag, Instant::now());
            }
            return Ok(());
        }
        self.stop_drag();
        if drag.offset.is_none() {
            self.refresh()?;
            return self.order_menu(GRIP + drag.from % PER_PAGE);
        }
        if let Some(to) = target {
            self.move_tool(drag.from, to)?;
            // Commit immediately. Only the cached picture continues to move.
            if self
                .canvas
                .borrow()
                .as_ref()
                .is_some_and(paint::Canvas::has_drag_list)
            {
                self.animate(&mut drag, target, true);
                if drag.since.is_some() {
                    self.drag.set(Some(drag));
                    return self.repaint_drag(drag, Instant::now());
                }
            }
        }
        self.refresh()
    }

    fn move_tool(&self, from: usize, to: usize) -> Result<()> {
        if let Some(order) = extensions::reorder(
            &self.items.borrow(),
            &self.settings.borrow().toolbar_order,
            from,
            to,
        ) {
            self.send(Request::ToolbarOrder(order))?;
            self.plugin_page.set(to / PER_PAGE);
        }
        Ok(())
    }

    pub(super) fn order_menu(&self, id: usize) -> Result<()> {
        let Some((from, count)) = self.grip_position(id) else {
            return Ok(());
        };
        let button = self.control(id);
        let choice = menu::below(
            self.hwnd,
            button,
            self.theme.get().light,
            vec![
                Item::new(1, "\u{e70e}", "上移").enabled(from > 0),
                Item::new(2, "\u{e70d}", "下移").enabled(from + 1 < count),
                Item::separator(),
                Item::new(3, "", "移到最前").enabled(from > 0),
                Item::new(4, "", "移到最后").enabled(from + 1 < count),
            ],
        )?;
        let to = match choice {
            1 => from.saturating_sub(1),
            2 => from + 1,
            3 => 0,
            4 => count - 1,
            _ => return Ok(()),
        };
        self.move_tool(from, to)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_reverse_smoothly_and_land_in_the_previewed_slots() {
        let start = Instant::now();
        let mut d = Drag::new(PER_PAGE + 2, POINT::default());
        d.offset = Some(-100);
        d.retarget(Some(PER_PAGE), false, start);
        let mid = start + Duration::from_millis(45);
        let first = d.positions(mid);
        assert!(first[0] > 0. && first[0] < ROW);
        assert_eq!(first[0], first[1]);
        d.retarget(Some(PER_PAGE + 4), false, mid);
        assert_eq!(d.positions(mid), first);
        let end = mid + SLIDE;
        assert_eq!(d.positions(end), [0., 0., 0., -ROW, -ROW, 0., 0.]);
        d.offset = Some(140);
        d.retarget(Some(PER_PAGE + 4), true, end);
        assert_eq!(d.frame(1.25, end).0[2], 112.);
        assert_eq!(
            d.frame(1.25, end + DROP),
            ([0., 0., 2. * ROW, -ROW, -ROW, 0., 0.], 0.)
        );
    }
}
