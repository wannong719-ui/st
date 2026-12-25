use super::*;
mod bar;
mod scan;
#[cfg(test)]
mod tests;
use crate::plugins::{LayoutReply, Recognition, configuration};
use bar::Bar;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Instant;

static NEXT_ID: AtomicUsize = AtomicUsize::new(1);

struct Word {
    rect: RECT,
    line: usize,
    space: bool,
    text: String,
    count: usize,
    breaks: Vec<i32>,
}

impl Word {
    fn from_layout(reply: LayoutReply, area: RECT, frame: &Frame) -> Vec<Self> {
        let mut words = Vec::new();
        let mut budget = frame.pixels.len() / 4;
        for (line, row) in reply.lines.into_iter().enumerate() {
            for (l, t, r, b, space, text) in row {
                let rect = RECT {
                    left: area.left + l,
                    top: area.top + t,
                    right: area.left + r,
                    bottom: area.top + b,
                };
                let breaks = if text.is_ascii() && text.len() > 1 {
                    glyph_breaks(frame, rect, text.len(), &mut budget)
                } else {
                    Vec::new()
                };
                words.push(Self {
                    rect,
                    breaks,
                    line,
                    space,
                    count: text.chars().count(),
                    text,
                });
            }
        }
        words
    }

    fn offset(&self, x: i32) -> usize {
        if !self.breaks.is_empty() {
            return self.breaks.partition_point(|&edge| edge <= x);
        }
        let width = self.rect.right - self.rect.left;
        (x - self.rect.left).clamp(0, width - 1) as usize * self.count / width as usize
    }

    fn edge(&self, offset: usize) -> i32 {
        if !self.breaks.is_empty() && (1..self.count).contains(&offset) {
            return self.breaks[offset - 1];
        }
        self.rect.left + ((self.rect.right - self.rect.left) as usize * offset / self.count) as i32
    }
}

// Windows supplies one box per word. Use the actual spaces between glyphs
// only when the image agrees with the character count. Limit total pixel
// reads even if a plugin returns many overlapping boxes.
fn glyph_breaks(frame: &Frame, rect: RECT, count: usize, budget: &mut usize) -> Vec<i32> {
    let width = (rect.right - rect.left) as usize;
    let height = (rect.bottom - rect.top) as usize;
    if width < count * 2 || height < 4 || width * height > *budget {
        return Vec::new();
    }
    *budget -= width * height;
    let mut contrast = Vec::with_capacity(width);
    for x in rect.left..rect.right {
        let (mut low, mut high) = (255, 0);
        for y in rect.top..rect.bottom {
            let index = y as usize * frame.width as usize + x as usize;
            let g = frame.pixels[4 * index + 1];
            low = low.min(g);
            high = high.max(g);
        }
        contrast.push(high - low);
    }
    let peak = contrast.iter().copied().max().unwrap_or(0);
    if peak < 24 {
        return Vec::new();
    }
    let mut edges = Vec::new();
    let mut last = None;
    for (x, &value) in (rect.left..rect.right).zip(&contrast) {
        if value > peak / 4 {
            if let Some(prev) = last
                && x > prev + 1
            {
                edges.push((prev + x + 1) / 2);
            }
            last = Some(x);
        }
    }
    if edges.len() == count - 1 {
        edges
    } else {
        Vec::new()
    }
}

type Position = (usize, usize);
type Span = (Position, Position);
const NOTICE_TIMER: usize = 2;
const SCAN_TIMER: usize = 3;
const TIP_TIMER: usize = 4;
static INTRO_SHOWN: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CopyMode {
    Copy,
    Append,
    Exit,
    Auto,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Button {
    Copy,
    Append,
    Translate,
    All,
    Back,
    Handle,
    Auto,
    Exit,
}

#[derive(Default)]
enum Gesture {
    #[default]
    Idle,
    Select {
        origin: POINT,
        anchor: Position,
        previous: Vec<Span>,
    },
    Line,
    Button(Button),
    Move(POINT),
}

struct Options {
    auto_copy: bool,
    multi_pick: bool,
    underline: bool,
    notify: bool,
    separator: &'static str,
}

impl Options {
    fn from_values(values: configuration::Values) -> Self {
        let get = |key: &str| values.get(key).map(String::as_str);
        Self {
            auto_copy: get("auto_copy") == Some("true"),
            multi_pick: get("multi_pick") == Some("true"),
            underline: get("underline") != Some("false"),
            notify: get("notify") != Some("false"),
            separator: match get("separator") {
                Some("空格") => " ",
                Some("无") => "",
                Some("逗号") => "，",
                _ => "\r\n",
            },
        }
    }
}

#[derive(PartialEq)]
struct Source {
    provider: String,
    engine: Recognition,
}

// Owned by one frozen overlay. Move words between views, never clone the image
// or carry a selection, copied text or button state over to a new interaction.
pub(super) struct Saved {
    source: Source,
    area: RECT,
    words: Vec<Word>,
}

fn scan_interval(area: RECT, monitor: RECT) -> u32 {
    if area == monitor { 33 } else { 16 }
}

pub(super) struct Pick {
    source: Option<Source>,
    id: usize,
    area: RECT,
    scanning_since: Option<Instant>,
    words: Vec<Word>,
    status: String,
    intro: bool,
    pointer: POINT,
    gesture: Gesture,
    ranges: Vec<Span>,
    options: Options,
    copied: String,
    notice: Option<(POINT, String)>,
    translation: Option<String>,
    bar: Bar,
}
impl Overlay {
    pub fn take_picked_translation(&self) -> Option<String> {
        unsafe { self.state.as_ref() }
            .text_pick
            .borrow_mut()
            .as_mut()?
            .translation
            .take()
    }

    pub fn clear_pick_cache(&self) {
        let state = unsafe { self.state.as_ref() };
        state.last_pick.take();
        if let Some(pick) = state.text_pick.borrow_mut().as_mut() {
            pick.source = None;
        }
    }

    pub fn scanning(&self, id: usize) -> bool {
        unsafe { self.state.as_ref() }
            .text_pick
            .borrow()
            .as_ref()
            .is_some_and(|p| p.id == id && p.scanning_since.is_some())
    }

    pub fn start_text_pick(
        &self,
        provider: &str,
        engine: &Recognition,
    ) -> Result<Option<(usize, Frame)>> {
        let source = (!crate::plugins::development()).then(|| Source {
            provider: provider.into(),
            engine: engine.clone(),
        });
        self.begin_pick(source, || configuration::load(provider))
    }

    #[cfg(test)]
    pub(super) fn start_text_pick_with(
        &self,
        load: impl FnOnce() -> Result<Option<configuration::Values>>,
    ) -> Result<(usize, Frame)> {
        Ok(self.begin_pick(None, load)?.unwrap())
    }

    fn begin_pick(
        &self,
        source: Option<Source>,
        load: impl FnOnce() -> Result<Option<configuration::Values>>,
    ) -> Result<Option<(usize, Frame)>> {
        let state = unsafe { self.state.as_ref() };
        if state.presentation.is_some() || !state.actions.borrow().text_pick() {
            return Err(Error::new(E_FAIL, "请先启用截图取词插件"));
        }
        let options = Options::from_values(load()?.unwrap_or_default());
        let pointer = state.editor.borrow().pointer.unwrap_or_default();
        let area = state
            .selection
            .borrow()
            .locked()
            .map(|region| region.bounds)
            .unwrap_or_else(|| {
                state
                    .regions
                    .monitor_for(RECT {
                        left: pointer.x,
                        top: pointer.y,
                        right: pointer.x + 1,
                        bottom: pointer.y + 1,
                    })
                    .bounds
            });
        let cached = state
            .last_pick
            .take()
            .filter(|s| s.area == area && Some(&s.source) == source.as_ref());
        let image = if cached.is_none() {
            Some(output::compose_on(&state.frame, area, &[], false)?)
        } else {
            None
        };
        let monitor = state.regions.monitor_for(area);
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let mut pick = Pick {
            source,
            id,
            area,
            scanning_since: Some(Instant::now()),
            words: vec![],
            status: String::new(),
            intro: false,
            pointer,
            gesture: Gesture::Idle,
            ranges: vec![],
            notice: None,
            translation: None,
            copied: String::new(),
            bar: Bar::new(
                monitor.work,
                area,
                monitor.dpi,
                state.actions.borrow().translate_available(),
                options.multi_pick,
            ),
            options,
        };
        if let Some(saved) = cached {
            pick.scanning_since = None;
            pick.show_words(state.hwnd, saved.words);
        } else {
            unsafe {
                SetTimer(
                    Some(state.hwnd),
                    SCAN_TIMER,
                    scan_interval(area, monitor.bounds),
                    None,
                );
            }
        }
        state.text_pick.replace(Some(pick));
        state.repaint();
        Ok(image.map(|frame| (id, frame)))
    }

    pub fn text_pick_ready(&self, id: usize, result: Result<LayoutReply>) {
        let state = unsafe { self.state.as_ref() };
        let mut slot = state.text_pick.borrow_mut();
        let Some(pick) = slot
            .as_mut()
            .filter(|pick| pick.id == id && pick.scanning_since.is_some())
        else {
            return;
        };
        pick.stop_scan(state.hwnd);
        if result.as_ref().is_ok_and(|reply| reply.fallback) {
            pick.source = None;
        }
        match result.map(|reply| Word::from_layout(reply, pick.area, &state.frame)) {
            Ok(words) if words.is_empty() => {
                pick.status = "未识别到文字，请框选更清晰的区域".into()
            }
            Ok(words) => pick.show_words(state.hwnd, words),
            Err(e) => pick.status = crate::user_message(&e),
        }
        state.repaint();
    }
}

impl Pick {
    fn show_words(&mut self, hwnd: HWND, words: Vec<Word>) {
        self.words = words;
        if !INTRO_SHOWN.swap(true, Ordering::Relaxed) {
            self.intro = unsafe { SetTimer(Some(hwnd), NOTICE_TIMER, 2600, None) != 0 };
        }
        self.status = if self.options.multi_pick {
            "Ctrl 多选  ·  双击选行  ·  Ctrl+A 全选"
        } else if self.options.auto_copy {
            "拖选文字  ·  松开鼠标自动复制并退出"
        } else {
            "单击选词  ·  双击选行  ·  Ctrl+A 全选"
        }
        .into();
    }

    fn stop_scan(&mut self, hwnd: HWND) {
        if self.scanning_since.take().is_some() {
            unsafe {
                let _ = KillTimer(Some(hwnd), SCAN_TIMER);
            }
        }
    }

    fn hit(&self, point: POINT, dragging: bool) -> Option<Position> {
        self.words
            .iter()
            .enumerate()
            .filter_map(|(i, w)| {
                let r = w.rect;
                let dx = point.x - point.x.clamp(r.left, r.right - 1);
                let dy = point.y - point.y.clamp(r.top, r.bottom - 1);
                let margin = ((r.bottom - r.top) / 2).clamp(4, 15);
                if dy.abs() > margin || (!dragging && dx.abs() > margin) {
                    return None;
                }
                // A drag past the end of a short row should stop at its last
                // glyph, even when a longer neighboring row is closer in X.
                let row_gap = if dragging { dy.abs() } else { 0 };
                let distance = i64::from(dx).pow(2) + 4 * i64::from(dy).pow(2);
                Some(((row_gap, distance), (i, w.offset(point.x))))
            })
            .min_by_key(|item| item.0)
            .map(|item| item.1)
    }

    fn select_all(&mut self) {
        if let Some(last) = self.words.last() {
            self.ranges = vec![((0, 0), (self.words.len() - 1, last.count - 1))];
        }
    }

    fn combine(&mut self, previous: &[Span], span: Span) {
        self.ranges.clear();
        self.ranges.extend_from_slice(previous);
        self.ranges.push(span);
        self.ranges.sort_unstable();
        // The same characters should never be copied twice, even on reverse drags.
        self.ranges.dedup_by(|next, last| {
            if next.0 <= last.1 {
                last.1 = last.1.max(next.1);
                true
            } else {
                false
            }
        });
    }

    fn press(&mut self, p: POINT, double: bool, ctrl: bool) {
        self.pointer = p;
        self.intro = false;
        self.bar.tip = None;
        self.notice = None;
        self.gesture = Gesture::Idle;
        if let Some(button) = self.bar.at(p) {
            self.gesture = if button == Button::Handle {
                Gesture::Move(POINT {
                    x: p.x - self.bar.rect.left,
                    y: p.y - self.bar.rect.top,
                })
            } else {
                Gesture::Button(button)
            };
            return;
        }
        if !self.options.multi_pick || !ctrl {
            self.ranges.clear();
        }
        if let Some(pos @ (i, _)) = self.hit(p, false) {
            let previous = std::mem::take(&mut self.ranges);
            if double {
                let line = self.words[i].line;
                let start = self.words.partition_point(|w| w.line < line);
                let end = self.words.partition_point(|w| w.line <= line) - 1;
                self.combine(&previous, ((start, 0), (end, self.words[end].count - 1)));
                self.gesture = Gesture::Line;
            } else {
                self.combine(&previous, ((i, 0), (i, self.words[i].count - 1)));
                self.gesture = Gesture::Select {
                    origin: p,
                    anchor: pos,
                    previous,
                };
            }
        }
    }

    fn move_to(&mut self, p: POINT) {
        if self.pointer == p {
            return;
        }
        self.pointer = p;
        let gesture = std::mem::take(&mut self.gesture);
        match &gesture {
            Gesture::Move(delta) => self.bar.move_to(p.x - delta.x, p.y - delta.y),
            Gesture::Select {
                origin,
                anchor,
                previous,
            } if (p.x - origin.x).abs() > 2 || (p.y - origin.y).abs() > 2 => {
                if let Some(end) = self.hit(p, true) {
                    self.combine(previous, ((*anchor).min(end), (*anchor).max(end)));
                }
            }
            _ => {}
        }
        self.gesture = gesture;
    }

    fn release(&mut self, p: POINT) -> Option<Button> {
        self.move_to(p);
        match std::mem::take(&mut self.gesture) {
            Gesture::Button(b) if self.bar.at(p) == Some(b) => Some(b),
            Gesture::Select { .. } | Gesture::Line if self.options.auto_copy => Some(Button::Auto),
            _ => None,
        }
    }

    fn parts(&self, i: usize) -> impl Iterator<Item = (std::ops::Range<usize>, bool)> + '_ {
        let offset = self.ranges.partition_point(|span| span.1.0 < i);
        self.ranges[offset..]
            .iter()
            .take_while(move |span| span.0.0 <= i)
            .map(move |&((start, a), (end, b))| {
                let first = if i == start { a } else { 0 };
                let last = if i == end { b + 1 } else { self.words[i].count };
                (first..last, i < end)
            })
    }

    pub(super) fn text(&self) -> String {
        let mut text = String::new();
        for &((start, a), (end, b)) in &self.ranges {
            if !text.is_empty() {
                text.push_str(self.options.separator);
            }
            for i in start..=end {
                let word = &self.words[i];
                if i > start {
                    if word.line != self.words[i - 1].line {
                        text.push_str("\r\n");
                    } else if word.space {
                        text.push(' ');
                    }
                }
                let first = if i == start { a } else { 0 };
                let last = if i == end { b + 1 } else { word.count };
                text.extend(word.text.chars().skip(first).take(last - first));
            }
        }
        text
    }

    fn selected_count(&self) -> usize {
        self.ranges
            .iter()
            .map(|&((start, a), (end, b))| {
                self.words[start..=end]
                    .iter()
                    .map(|w| w.count)
                    .sum::<usize>()
                    - a
                    - (self.words[end].count - b - 1)
            })
            .sum()
    }
    pub(super) fn draw(&self, renderer: &Renderer, regions: &RegionSnapshot) -> Result<()> {
        self.draw_at(renderer, regions, Instant::now())
    }

    fn draw_at(&self, renderer: &Renderer, regions: &RegionSnapshot, now: Instant) -> Result<()> {
        let target = &renderer.target;
        let canvas = regions.bounds();
        let monitor = regions.monitor_for(self.area);
        let scale = monitor.dpi as f32 / 96.;
        let brush = &renderer.chrome;
        let bar_text = renderer.text_format((self.bar.scale * 96.).round().max(1.) as u32)?;
        unsafe {
            target.BeginDraw();
            output::draw_bitmap(target, &renderer.bitmap, canvas, canvas);
            if self.area != canvas {
                target.FillRectangle(&toolbar::rect_f(canvas), &renderer.shade);
                output::draw_bitmap(target, &renderer.bitmap, self.area, self.area);
            }
            let hover = self.hit(self.pointer, false).map(|p| p.0);
            for (i, word) in self.words.iter().enumerate() {
                let mut r = toolbar::rect_f(word.rect);
                let mut parts = self.parts(i).peekable();
                if parts.peek().is_some() {
                    for (part, continues) in parts {
                        let mut r = r;
                        r.left = word.edge(part.start) as f32;
                        r.right = (word.edge(part.end) as f32).max(r.left + 1.);
                        // Keep highlights continuous across spaces, without bridging columns.
                        if let Some(next) = self.words.get(i + 1)
                            && continues
                            && word.line == next.line
                            && next.rect.left > word.rect.left
                            && next.rect.left - word.rect.right <= word.rect.bottom - word.rect.top
                        {
                            r.right = next.rect.left as f32;
                        }
                        r.top -= scale;
                        r.bottom += scale;
                        brush.SetColor(&D2D1_COLOR_F {
                            a: 0.46,
                            ..toolbar::color(44, 139, 255)
                        });
                        target.FillRectangle(&r, brush);
                    }
                } else if self.options.underline || hover == Some(i) {
                    r.top = r.bottom;
                    r.bottom += if hover == Some(i) { 2. * scale } else { scale };
                    brush.SetColor(&D2D1_COLOR_F {
                        a: 0.72,
                        ..toolbar::color(0, 201, 155)
                    });
                    target.FillRectangle(&r, brush);
                }
            }
        }

        self.draw_boundary(renderer, scale, now);
        self.bar.draw(self, renderer, &bar_text);
        if let Some((point, message)) = &self.notice {
            if contains(self.bar.rect, *point) {
                self.bar.hint(self, renderer, &bar_text, message);
            } else {
                renderer.draw_label(
                    monitor.work,
                    RECT {
                        left: point.x,
                        top: point.y,
                        ..self.bar.rect
                    },
                    message,
                    self.bar.scale,
                    &bar_text,
                );
            }
        } else if let Some(tip) = self.bar.tip_text(self) {
            self.bar.hint(self, renderer, &bar_text, tip);
        } else if (self.words.is_empty() || self.intro) && !self.status.is_empty() {
            self.bar.hint(self, renderer, &bar_text, &self.status);
        }
        unsafe { target.EndDraw(None, None) }
    }
}

impl OverlayState {
    pub(super) fn copy_picked_text(
        &self,
        mode: CopyMode,
        write: impl FnOnce(&str) -> Result<()>,
    ) -> Result<()> {
        // Never read the system clipboard. Only successful manual writes seed this session's append buffer.
        let (id, text) = {
            let slot = self.text_pick.borrow();
            let Some(pick) = slot.as_ref() else {
                return Ok(());
            };
            if mode == CopyMode::Append && !pick.options.multi_pick {
                return Ok(());
            }
            let mut text = pick.text();
            if text.is_empty() {
                return Ok(());
            }
            if mode == CopyMode::Append && !pick.copied.is_empty() {
                text = format!("{}{}{text}", pick.copied, pick.options.separator);
            }
            if text.len() > 4 * 1024 * 1024 {
                return Err(Error::new(E_FAIL, "累计文字过多，请先普通复制再追加"));
            }
            (pick.id, text)
        };
        write(&text)?;
        let mut slot = self.text_pick.borrow_mut();
        let Some(pick) = slot.as_mut().filter(|p| p.id == id) else {
            return Ok(());
        };
        if mode == CopyMode::Exit || !pick.options.multi_pick {
            drop(slot);
            self.finish(0);
            return Ok(());
        }
        if pick.options.notify {
            let message = if mode == CopyMode::Append {
                format!(
                    "已追加 · 共 {} 字",
                    text.chars().filter(|c| !c.is_control()).count()
                )
            } else {
                "已复制".into()
            };
            pick.notice = Some((pick.pointer, message));
            unsafe {
                SetTimer(Some(self.hwnd), NOTICE_TIMER, 1250, None);
            }
        }
        if mode != CopyMode::Auto {
            pick.copied = text;
        }
        self.repaint();
        Ok(())
    }

    fn pick_action(&self, button: Button, write: impl FnOnce(&str) -> Result<()>) {
        use Button::*;
        let mut slot = self.text_pick.borrow_mut();
        let Some(pick) = slot.as_mut() else { return };
        let mode = match button {
            Back => {
                pick.stop_scan(self.hwnd);
                if !pick.words.is_empty()
                    && let Some(source) = pick.source.take()
                {
                    self.last_pick.replace(Some(Saved {
                        source,
                        area: pick.area,
                        words: std::mem::take(&mut pick.words),
                    }));
                }
                *slot = None;
                drop(slot);
                unsafe {
                    let _ = KillTimer(Some(self.hwnd), NOTICE_TIMER);
                    let _ = KillTimer(Some(self.hwnd), TIP_TIMER);
                    if GetCapture() == self.hwnd {
                        let _ = ReleaseCapture();
                    }
                }
                self.repaint();
                return;
            }
            All => {
                pick.gesture = Gesture::Idle;
                pick.select_all();
                pick.intro = false;
                pick.notice = None;
                self.repaint();
                if !pick.options.auto_copy {
                    return;
                }
                CopyMode::Auto
            }
            Translate => {
                if !pick.ranges.is_empty() && self.actions.borrow().translate_available() {
                    pick.translation = Some(pick.text());
                    drop(slot);
                    self.finish(TRANSLATE_PICKED);
                }
                return;
            }
            Copy => CopyMode::Copy,
            Append => CopyMode::Append,
            Auto => CopyMode::Auto,
            Exit => CopyMode::Exit,
            Handle => return,
        };
        drop(slot);
        if let Err(e) = self.copy_picked_text(mode, write) {
            crate::report_error(Some(self.hwnd), "无法复制文字", &e);
        }
    }

    pub(super) fn pick_message(&self, msg: u32, w: WPARAM, l: LPARAM) -> bool {
        if !matches!(
            msg,
            WM_LBUTTONDOWN
                | WM_LBUTTONDBLCLK
                | WM_MOUSEMOVE
                | WM_LBUTTONUP
                | WM_CAPTURECHANGED
                | WM_SETCURSOR
                | WM_RBUTTONUP
                | WM_KEYDOWN
                | WM_KEYUP
                | WM_CHAR
                | WM_TIMER
        ) {
            return false;
        }
        if msg == WM_TIMER && w.0 == SCAN_TIMER {
            // A queued timer message can still arrive after KillTimer.
            if self
                .text_pick
                .borrow()
                .as_ref()
                .is_some_and(|pick| pick.scanning_since.is_some())
            {
                self.repaint();
            }
            return true;
        }
        let p = self.point(l);
        let key = w.0 as u16;
        let ctrl = unsafe { GetKeyState(VK_CONTROL.0.into()) < 0 };
        let mut action = None;
        {
            let mut slot = self.text_pick.borrow_mut();
            let Some(pick) = slot.as_mut() else {
                return false;
            };
            match msg {
                WM_TIMER if w.0 == NOTICE_TIMER => {
                    unsafe {
                        let _ = KillTimer(Some(self.hwnd), NOTICE_TIMER);
                    }
                    pick.intro = false;
                    pick.notice = None;
                }
                WM_TIMER if w.0 == TIP_TIMER => {
                    unsafe {
                        let _ = KillTimer(Some(self.hwnd), TIP_TIMER);
                    }
                    if matches!(pick.gesture, Gesture::Idle) {
                        pick.bar.tip = pick.bar.at(pick.pointer);
                    }
                }
                WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                    unsafe {
                        let _ = KillTimer(Some(self.hwnd), TIP_TIMER);
                    }
                    pick.press(p, msg == WM_LBUTTONDBLCLK, ctrl);
                    drop(slot);
                    unsafe {
                        let _ = SetCapture(self.hwnd);
                    }
                }
                WM_MOUSEMOVE => {
                    if matches!(pick.gesture, Gesture::Idle) {
                        let over = pick.bar.at(p);
                        if over != pick.bar.at(pick.pointer) {
                            pick.bar.tip = None;
                            unsafe {
                                if over.is_some() {
                                    SetTimer(Some(self.hwnd), TIP_TIMER, 420, None);
                                } else {
                                    let _ = KillTimer(Some(self.hwnd), TIP_TIMER);
                                }
                            }
                        }
                    }
                    pick.move_to(p);
                }
                WM_LBUTTONUP => {
                    action = pick.release(p);
                    drop(slot);
                    unsafe {
                        let _ = ReleaseCapture();
                    }
                }
                WM_CAPTURECHANGED => pick.gesture = Gesture::Idle,
                WM_SETCURSOR => {
                    let cursor = match pick.bar.at(pick.pointer) {
                        Some(Button::Handle) => IDC_SIZEALL,
                        Some(_) => IDC_HAND,
                        None if pick.words.is_empty() => IDC_ARROW,
                        None => IDC_IBEAM,
                    };
                    drop(slot);
                    unsafe {
                        let _ = SetCursor(LoadCursorW(None, cursor).ok());
                    }
                    return true;
                }
                WM_RBUTTONUP => action = Some(Button::Back),
                WM_KEYDOWN if l.0 & (1 << 30) == 0 => {
                    let shift = unsafe { GetKeyState(VK_SHIFT.0.into()) < 0 };
                    action = match VIRTUAL_KEY(key) {
                        VK_ESCAPE => Some(Button::Back),
                        VK_A if ctrl => Some(Button::All),
                        VK_C if ctrl && shift => Some(Button::Append),
                        VK_C if ctrl => Some(Button::Copy),
                        VK_RETURN => Some(Button::Exit),
                        _ => None,
                    }
                }
                WM_KEYDOWN | WM_KEYUP | WM_CHAR => return true,
                _ => return false,
            }
        }
        // Release the mutable borrow before calling Win32 or dispatching a command.
        self.repaint();
        if let Some(button) = action {
            self.pick_action(button, |text| clipboard::copy_text(self.host, text));
        }
        true
    }
}
