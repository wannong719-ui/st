use crate::annotation::{Style, Tool};
use crate::popup::menu::{self, Item};
use windows::Win32::{
    Foundation::{HWND, POINT, RECT},
    Graphics::{
        Direct2D::{Common::*, *},
        DirectWrite::*,
    },
};
use windows::core::Result;
use windows_numerics::Vector2;

mod more;
pub use more::MorePanel;
mod palette;
use palette::Palette;
pub use palette::{Choice, choose_opacity};

pub fn primary(tool: Tool) -> Tool {
    match tool {
        Tool::Line => Tool::Arrow,
        Tool::Highlighter => Tool::Pen,
        Tool::MosaicRect => Tool::Mosaic,
        other => other,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Draw(Tool),
    Undo,
    Redo,
    Clear,
    Style(Choice),
    Recognize,
    Plugin(usize),
    TextPick,
    Translate,
    More,
    Through,
    Save,
    Pin,
    Cancel,
    Copy,
}

const ACTIONS: [Action; 12] = [
    Action::Draw(Tool::Rectangle),
    Action::Draw(Tool::Ellipse),
    Action::Draw(Tool::Arrow),
    Action::Draw(Tool::Pen),
    Action::Draw(Tool::Mosaic),
    Action::Draw(Tool::Text),
    Action::Recognize,
    Action::Undo,
    Action::Save,
    Action::Pin,
    Action::Cancel,
    Action::Copy,
];

impl Action {
    fn label(self) -> &'static str {
        match self {
            Self::Draw(Tool::Rectangle) => "矩形",
            Self::Draw(Tool::Ellipse) => "椭圆",
            Self::Draw(Tool::Line) => "直线",
            Self::Draw(Tool::Arrow) => "箭头 / 直线",
            Self::Draw(Tool::Pen) => "画笔 / 荧光笔",
            Self::Draw(Tool::Highlighter) => "荧光笔",
            Self::Draw(Tool::Mosaic | Tool::MosaicRect) => "马赛克 · 画笔 / 矩形",
            Self::Draw(Tool::Text) => "文字",
            Self::Undo => "撤销（Ctrl+Z）",
            Self::Redo => "重做（Ctrl+Y）",
            Self::Clear => "清空标注",
            Self::Style(choice) => choice.label(),
            Self::Plugin(_) => "图片插件",
            Self::TextPick => "截图取词（F6）",
            Self::Recognize => "文字识别（F7）",
            Self::Translate => "识别并打开翻译",
            Self::More => "更多扩展",
            Self::Through => "鼠标穿透（Ctrl+B，按截图快捷键恢复）",
            Self::Save => "保存图片（Ctrl+S）",
            Self::Pin => "贴到屏幕",
            Self::Cancel => "取消（Esc）",
            Self::Copy => "完成并复制（Enter）",
        }
    }
}

#[derive(Clone)]
pub struct Actions {
    visible: Vec<Action>,
    more: Vec<Action>,
    plugins: Vec<crate::plugins::Shortcut>,
}

impl Actions {
    pub fn new(prefs: crate::extensions::Preferences, canvas: Option<bool>) -> Self {
        Self::with_plugins(prefs, canvas, vec![], &[])
    }

    pub fn with_plugins(
        prefs: crate::extensions::Preferences,
        canvas: Option<bool>,
        plugins: Vec<crate::plugins::Shortcut>,
        order: &[String],
    ) -> Self {
        use crate::extensions::rank;
        let mut actions = Self {
            visible: Vec::with_capacity(ACTIONS.len() + 4),
            more: Vec::new(),
            plugins,
        };
        let mut tools = Vec::new();
        for action in ACTIONS {
            if canvas.is_some() && matches!(action, Action::Draw(Tool::Mosaic)) {
                continue;
            }
            if action == Action::Recognize {
                if prefs.ocr.enabled {
                    tools.push((rank(order, "ocr"), action, prefs.ocr.pinned));
                }
                continue;
            }
            if action == Action::Undo {
                if canvas.is_none() {
                    for (index, p) in actions.plugins.iter().enumerate() {
                        tools.push((rank(order, &p.id), Action::Plugin(index), p.pinned));
                    }
                }
                // Sort before splitting into toolbar and overflow. Plugin actions
                // retain their original indices for dispatch and keyboard shortcuts.
                tools.sort_by_key(|&(rank, _, _)| rank);
                for (_, action, pinned) in tools.drain(..) {
                    if pinned && actions.visible.len() < 15 {
                        actions.visible.push(action);
                    } else {
                        actions.more.push(action);
                    }
                }
                if !actions.more.is_empty() {
                    actions.visible.push(Action::More);
                }
            }
            actions.visible.push(action);
        }
        if canvas == Some(true) {
            actions.visible.push(Action::Through);
        }
        actions
    }

    fn visible(&self) -> &[Action] {
        &self.visible
    }

    pub fn available(&self, action: Action) -> bool {
        matches!(action, Action::Redo | Action::Clear | Action::Style(_))
            || self.visible.contains(&action)
            || self.more.contains(&action)
    }

    pub fn plugin_id(&self, index: usize) -> Option<&str> {
        self.plugins.get(index).map(|p| p.id.as_str())
    }

    pub fn translate_available(&self) -> bool {
        self.plugins
            .iter()
            .any(|p| p.capability == crate::plugins::Capability::Translate)
    }

    pub fn plugin_action(&self, id: &str) -> Option<Action> {
        self.plugins
            .iter()
            .position(|plugin| plugin.id == id)
            .map(Action::Plugin)
    }

    pub fn text_pick(&self) -> bool {
        self.plugins
            .iter()
            .any(|p| p.capability == crate::plugins::Capability::Textpick)
    }

    pub fn is_pick(&self, i: usize) -> bool {
        self.plugins
            .get(i)
            .is_some_and(|p| p.capability == crate::plugins::Capability::Textpick)
    }
    pub fn default_pick_hint(&self) -> bool {
        self.plugins
            .iter()
            .any(|p| p.capability == crate::plugins::Capability::Textpick && p.key == "F6")
    }
    pub fn bound(&self, key: crate::settings::Hotkey) -> Option<Action> {
        self.plugins
            .iter()
            .position(|p| crate::settings::parse_hotkey(&p.key).ok().flatten() == Some(key))
            .map(Action::Plugin)
    }
    fn icon(&self, action: Action) -> Action {
        match action {
            Action::Plugin(i) => match self.plugins.get(i).map(|p| p.icon) {
                Some(crate::plugins::Icon::Textpick) => Action::TextPick,
                Some(crate::plugins::Icon::Translate) => Action::Translate,
                Some(crate::plugins::Icon::Ocr) => Action::Recognize,
                _ => action,
            },
            _ => action,
        }
    }

    fn label(&self, a: Action) -> &str {
        if let Action::Plugin(index) = a
            && let Some(plugin) = self.plugins.get(index)
        {
            if plugin.id == "st.textpick" && plugin.key == "F6" {
                return Action::TextPick.label();
            }
            return &plugin.name;
        }
        a.label()
    }

    fn draw_icon(&self, icon: &Icon, action: Action) {
        if let Action::Plugin(i) = action {
            let plugin = &self.plugins[i];
            if let Some(bytes) = &plugin.bitmap
                && custom_icon(icon.target, bytes, icon.x, icon.y, 22. * icon.scale, 1.)
            {
                return;
            }
            if plugin.id == "st.scroll" {
                icon.scroll(color(9, 207, 133));
                return;
            }
            if plugin.id == "st.recording" {
                icon.recording(color(248, 88, 90));
                return;
            }
            if plugin.icon == crate::plugins::Icon::Extension {
                for (x, y) in [(-8., -8.), (2., -8.), (-8., 2.), (2., 2.)] {
                    icon.path(&[(x, y), (x + 6., y), (x + 6., y + 6.), (x, y + 6.), (x, y)]);
                }
                return;
            }
        }
        icon.draw(self.icon(action));
    }
}

pub struct Layout {
    pub bar: RECT,
    step: i32,
    padding: i32,
    scale: f32,
    actions: std::rc::Rc<Actions>,
    palette: Option<Palette>,
    more: Option<MorePanel>,
    work: RECT,
}

impl Layout {
    #[cfg(test)]
    pub fn near(region: RECT, width: i32, height: i32, dpi_scale: f32) -> Self {
        Self::within(
            region,
            RECT {
                left: 0,
                top: 0,
                right: width,
                bottom: height,
            },
            dpi_scale,
        )
    }

    #[cfg(test)]
    fn within(region: RECT, area: RECT, dpi_scale: f32) -> Self {
        Self::with_actions(
            region,
            area,
            dpi_scale,
            Actions::new(Default::default(), None).into(),
            None,
            None,
        )
    }

    pub fn with_actions(
        region: RECT,
        area: RECT,
        dpi_scale: f32,
        actions: std::rc::Rc<Actions>,
        options: Option<(Tool, bool)>,
        more: Option<MorePanel>,
    ) -> Self {
        let scale = dpi_scale.min(
            ((area.right - area.left).saturating_sub(16) as f32
                / (actions.visible.len() as f32 * 34.0 + 16.0))
                .max(0.2),
        );
        let step = ((34.0 * scale).round() as i32)
            .min((area.right - area.left - 24) / actions.visible.len() as i32)
            .max(1);
        let padding = (5.0 * scale).round() as i32;
        let w = actions.visible.len() as i32 * step + padding * 2;
        let h = (38.0 * scale).round() as i32;
        let gap = (8.0 * scale).round() as i32;
        let margin = (6.0 * scale).round() as i32;
        let left = (region.right - w).clamp(
            area.left + margin,
            (area.right - w - margin).max(area.left + margin),
        );
        let expanded = h + (38. * scale).round() as i32;
        let top = if region.bottom + gap + h <= area.bottom - margin
            && region.bottom + gap >= area.top + margin
            && (region.bottom + gap + expanded <= area.bottom - margin
                || region.top - gap - expanded < area.top + margin)
        {
            region.bottom + gap
        } else if region.top - gap - h >= area.top + margin
            && region.top - gap <= area.bottom - margin
        {
            region.top - gap - h
        } else {
            (region.bottom - gap - h).clamp(
                area.top + margin,
                (area.bottom - h - margin).max(area.top + margin),
            )
        };
        let mut layout = Self {
            bar: RECT {
                left,
                top,
                right: left + w,
                bottom: top + h,
            },
            step,
            padding,
            scale,
            actions,
            work: area,
            palette: None,
            more,
        };
        if let Some((tool, editing)) = options {
            layout.palette = Palette::new(&layout, region, tool, editing);
        }
        layout
    }

    pub fn covers(&self, point: POINT) -> bool {
        self.more.is_some_and(|panel| contains(panel.rect, point))
            || contains(self.bar, point)
            || self.palette.as_ref().is_some_and(|p| {
                // Treat the narrow gap between rows as padding, not a new crop.
                point.x >= p.rect.left
                    && point.x < p.rect.right
                    && point.y >= self.bar.top.min(p.rect.top)
                    && point.y < self.bar.bottom.max(p.rect.bottom)
            })
    }

    pub fn bounds(&self) -> RECT {
        let mut rect = self.bar;
        for p in self
            .palette
            .as_ref()
            .map(|p| p.rect)
            .into_iter()
            .chain(self.more.map(|m| m.rect))
        {
            rect.top = rect.top.min(p.top);
            rect.bottom = rect.bottom.max(p.bottom);
            rect.left = rect.left.min(p.left);
            rect.right = rect.right.max(p.right);
        }
        rect
    }

    pub fn button_at(&self, point: POINT) -> Option<Action> {
        if let Some(panel) = self.more
            && contains(panel.rect, point)
        {
            return panel.at(point, &self.actions);
        }
        if let Some(p) = &self.palette
            && contains(p.rect, point)
        {
            return p.choice_at(point).map(Action::Style);
        }
        if !contains(self.bar, point) || point.x < self.bar.left + self.padding {
            return None;
        }
        self.actions
            .visible()
            .get(((point.x - self.bar.left - self.padding) / self.step) as usize)
            .copied()
    }

    fn button(&self, index: usize) -> D2D_RECT_F {
        let left = self.bar.left + self.padding + index as i32 * self.step;
        let pad = self.padding as f32;
        D2D_RECT_F {
            left: left as f32 + 2.0 * self.scale,
            top: self.bar.top as f32 + pad,
            right: (left + self.step) as f32 - 2.0 * self.scale,
            bottom: self.bar.bottom as f32 - pad,
        }
    }
}

pub fn contains(rect: RECT, point: POINT) -> bool {
    point.x >= rect.left && point.x < rect.right && point.y >= rect.top && point.y < rect.bottom
}

#[derive(Clone, Copy, Default)]
pub struct Buttons {
    pub tool: Option<Tool>,
    pub hover: Option<Action>,
    pub pressed: Option<Action>,
    pub can_undo: bool,
    pub style: Style,
}

pub fn draw(
    target: &ID2D1RenderTarget,
    brush: &ID2D1SolidColorBrush,
    text: &IDWriteTextFormat,
    write: &IDWriteFactory,
    layout: &Layout,
    buttons: Buttons,
) {
    let scale = layout.scale;
    let dark = color(31, 31, 33);
    round_fill(target, brush, rect_f(layout.bar), scale * 8.0, dark);
    let actions = layout.actions.visible();
    for (index, &action) in actions.iter().enumerate() {
        let button = layout.button(index);
        let active = matches!(action, Action::Draw(tool) if buttons.tool.map(primary) == Some(tool))
            || (action == Action::More && layout.more.is_some());
        let enabled = action != Action::Undo || buttons.can_undo;
        if active
            || buttons.pressed == Some(action)
            || (enabled && buttons.hover == Some(action))
            || action == Action::Copy
        {
            let fill = if active {
                color(24, 63, 51)
            } else if buttons.pressed == Some(action) {
                color(60, 60, 63)
            } else {
                color(45, 45, 47)
            };
            round_fill(target, brush, button, scale * 5.0, fill);
        }
        if action == Action::Undo
            || index > 0 && matches!(actions[index - 1], Action::Draw(Tool::Text))
        {
            let x = button.left - 2.0 * scale;
            unsafe {
                brush.SetColor(&color(55, 55, 58));
                target.DrawLine(
                    Vector2 {
                        X: x,
                        Y: button.top + 3.0 * scale,
                    },
                    Vector2 {
                        X: x,
                        Y: button.bottom - 3.0 * scale,
                    },
                    brush,
                    scale,
                    None,
                );
            }
        }
        let icon_color = match action {
            Action::Copy => color(9, 207, 133),
            Action::Cancel => color(248, 88, 90),
            _ if active => color(9, 207, 133),
            _ if !enabled => color(107, 107, 111),
            _ => color(199, 199, 203),
        };
        unsafe { brush.SetColor(&icon_color) };
        let icon = Icon::new(
            target,
            brush,
            Vector2 {
                X: (button.left + button.right) * 0.5,
                Y: (button.top + button.bottom) * 0.5,
            },
            scale,
        );
        let shown = match (action, buttons.tool) {
            (Action::Draw(_), Some(tool)) if active => Action::Draw(tool),
            _ => action,
        };
        layout.actions.draw_icon(&icon, shown);
    }

    if let Some(palette) = &layout.palette {
        palette.draw(target, brush, text, buttons);
    }

    if let Some(panel) = layout.more {
        panel.draw(target, brush, text, write, &layout.actions, buttons);
        return;
    }

    if let Some(action) = buttons.hover
        && let Some(button) = match action {
            Action::Style(choice) => layout.palette.as_ref().and_then(|p| p.button(choice)),
            _ => actions
                .iter()
                .position(|&value| value == action)
                .map(|index| layout.button(index)),
        }
    {
        let label = layout.actions.label(action);
        let bounds = layout.bounds();
        let w = (label
            .chars()
            .map(|c| if c.is_ascii() { 8.5 } else { 14.0 })
            .sum::<f32>()
            + 16.0)
            * scale;
        let w = w.min((bounds.right - bounds.left) as f32);
        let x = ((button.left + button.right - w) * 0.5).clamp(
            bounds.left as f32,
            (bounds.right as f32 - w).max(bounds.left as f32),
        );
        let h = 27.0 * scale;
        let below_palette = matches!(action, Action::Style(_))
            && bounds.bottom > layout.bar.bottom
            && (layout.work.bottom - bounds.bottom) as f32 >= h + 5.0 * scale;
        let y = if !below_palette && (bounds.top - layout.work.top) as f32 >= h + 5.0 * scale {
            bounds.top as f32 - h - 5.0 * scale
        } else {
            bounds.bottom as f32 + 5.0 * scale
        };
        let tag = D2D_RECT_F {
            left: x,
            top: y,
            right: x + w,
            bottom: y + h,
        };
        round_fill(target, brush, tag, 4.0 * scale, dark);
        label_text(
            target,
            brush,
            text,
            label,
            D2D_RECT_F {
                left: tag.left + 7.0 * scale,
                top: tag.top + 3.0 * scale,
                ..tag
            },
        );
    }
}

pub fn label_text(
    target: &ID2D1RenderTarget,
    brush: &ID2D1SolidColorBrush,
    format: &IDWriteTextFormat,
    text: &str,
    bounds: D2D_RECT_F,
) {
    let text: Vec<u16> = text.encode_utf16().collect();
    unsafe {
        brush.SetColor(&color(246, 246, 247));
        target.DrawText(
            &text,
            format,
            &bounds,
            brush,
            D2D1_DRAW_TEXT_OPTIONS_CLIP,
            DWRITE_MEASURING_MODE_NATURAL,
        );
    }
}

pub fn round_fill(
    target: &ID2D1RenderTarget,
    brush: &ID2D1SolidColorBrush,
    rect: D2D_RECT_F,
    radius: f32,
    fill: D2D1_COLOR_F,
) {
    unsafe {
        brush.SetColor(&fill);
        target.FillRoundedRectangle(
            &D2D1_ROUNDED_RECT {
                rect,
                radiusX: radius,
                radiusY: radius,
            },
            brush,
        );
    }
}

pub fn rect_f(rect: RECT) -> D2D_RECT_F {
    D2D_RECT_F {
        left: rect.left as f32,
        top: rect.top as f32,
        right: rect.right as f32,
        bottom: rect.bottom as f32,
    }
}

pub const fn color(r: u8, g: u8, b: u8) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: r as f32 / 255.0,
        g: g as f32 / 255.0,
        b: b as f32 / 255.0,
        a: 1.0,
    }
}

pub(crate) fn custom_icon(
    target: &ID2D1RenderTarget,
    bytes: &[u8],
    x: f32,
    y: f32,
    size: f32,
    opacity: f32,
) -> bool {
    if bytes.len() != 32 * 32 * 4 {
        return false;
    }
    unsafe {
        let props = D2D1_BITMAP_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.,
            dpiY: 96.,
        };
        let Ok(bitmap) = target.CreateBitmap(
            D2D_SIZE_U {
                width: 32,
                height: 32,
            },
            Some(bytes.as_ptr().cast()),
            128,
            &props,
        ) else {
            return false;
        };
        let d = size / 2.;
        target.DrawBitmap(
            &bitmap,
            Some(&D2D_RECT_F {
                left: x - d,
                top: y - d,
                right: x + d,
                bottom: y + d,
            }),
            opacity,
            D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
            None,
        );
    }
    true
}

pub(crate) struct Icon<'a> {
    target: &'a ID2D1RenderTarget,
    brush: &'a ID2D1SolidColorBrush,
    x: f32,
    y: f32,
    scale: f32,
}

impl<'a> Icon<'a> {
    pub(crate) fn new(
        target: &'a ID2D1RenderTarget,
        brush: &'a ID2D1SolidColorBrush,
        center: Vector2,
        scale: f32,
    ) -> Self {
        Self {
            target,
            brush,
            x: center.X,
            y: center.Y,
            scale: scale * 0.875,
        }
    }

    fn point(&self, (x, y): (f32, f32)) -> Vector2 {
        Vector2 {
            X: self.x + x * self.scale,
            Y: self.y + y * self.scale,
        }
    }

    pub(crate) fn path(&self, points: &[(f32, f32)]) {
        for vertices in points.windows(2) {
            unsafe {
                self.target.DrawLine(
                    self.point(vertices[0]),
                    self.point(vertices[1]),
                    self.brush,
                    1.55 * self.scale,
                    None,
                );
            }
        }
    }

    pub(crate) fn scroll(&self, arrow: D2D1_COLOR_F) {
        for y in [-1., 1.] {
            self.path(&[
                (-8., y * 4.),
                (-8., y * 7.),
                (-7., y * 8.),
                (7., y * 8.),
                (8., y * 7.),
                (8., y * 4.),
            ]);
        }
        unsafe { self.brush.SetColor(&arrow) };
        self.path(&[(0., -5.), (0., 4.)]);
        self.path(&[(-4., 0.), (0., 4.), (4., 0.)]);
    }

    // ST's capture corners with a recording dot, shared by F1 and Extensions.
    pub(crate) fn recording(&self, dot: D2D1_COLOR_F) {
        for x in [-1., 1.] {
            for y in [-1., 1.] {
                self.path(&[
                    (x * 4., y * 8.),
                    (x * 7., y * 8.),
                    (x * 8., y * 7.),
                    (x * 8., y * 4.),
                ]);
            }
        }
        unsafe {
            self.brush.SetColor(&dot);
            self.target.FillEllipse(
                &D2D1_ELLIPSE {
                    point: self.point((0., 0.)),
                    radiusX: 4.3 * self.scale,
                    radiusY: 4.3 * self.scale,
                },
                self.brush,
            );
        }
    }

    fn outline(&self) {
        self.path(&[
            (-7.0, -7.0),
            (7.0, -7.0),
            (7.0, 7.0),
            (-7.0, 7.0),
            (-7.0, -7.0),
        ]);
    }

    pub(crate) fn draw(&self, action: Action) {
        match action {
            Action::Draw(Tool::Rectangle) => self.outline(),
            Action::Draw(Tool::Ellipse) => unsafe {
                self.target.DrawEllipse(
                    &D2D1_ELLIPSE {
                        point: self.point((0.0, 0.0)),
                        radiusX: 8.0 * self.scale,
                        radiusY: 8.0 * self.scale,
                    },
                    self.brush,
                    1.55 * self.scale,
                    None,
                );
            },
            Action::Draw(Tool::Arrow) => {
                self.path(&[(-7.0, 7.0), (7.0, -7.0)]);
                self.path(&[(-0.5, -7.0), (7.0, -7.0), (7.0, 0.5)]);
            }
            Action::Draw(Tool::Line) => self.path(&[(-7.0, 7.0), (7.0, -7.0)]),
            Action::Draw(Tool::Pen) => self.path(&[
                (-8.0, 8.0),
                (-7.0, 3.0),
                (4.0, -8.0),
                (8.0, -4.0),
                (-3.0, 7.0),
                (-8.0, 8.0),
            ]),
            Action::Draw(Tool::Highlighter) => {
                self.path(&[
                    (-8.0, 4.0),
                    (4.0, -8.0),
                    (9.0, -3.0),
                    (-2.0, 8.0),
                    (-5.0, 7.0),
                    (-8.0, 4.0),
                ]);
                self.path(&[(-5.0, 7.0), (-8.0, 10.0), (2.0, 10.0)]);
            }
            Action::Draw(Tool::Mosaic | Tool::MosaicRect) => {
                self.outline();
                for row in 0..3 {
                    for column in 0..3 {
                        if (row + column) % 2 == 0 {
                            let origin =
                                self.point((column as f32 * 4.0 - 6.0, row as f32 * 4.0 - 6.0));
                            unsafe {
                                self.target.FillRectangle(
                                    &D2D_RECT_F {
                                        left: origin.X,
                                        top: origin.Y,
                                        right: origin.X + 4.0 * self.scale,
                                        bottom: origin.Y + 4.0 * self.scale,
                                    },
                                    self.brush,
                                );
                            }
                        }
                    }
                }
            }
            Action::Draw(Tool::Text) => {
                self.outline();
                self.path(&[(-4.0, -3.5), (4.0, -3.5)]);
                self.path(&[(0.0, -3.5), (0.0, 4.0)]);
            }
            Action::Undo => {
                self.path(&[(-3.0, -7.0), (-8.0, -2.0), (-3.0, 3.0)]);
                self.path(&[
                    (-8.0, -2.0),
                    (3.0, -2.0),
                    (7.0, 0.0),
                    (7.0, 4.0),
                    (4.0, 7.0),
                    (-4.0, 7.0),
                ]);
            }
            Action::Redo | Action::Clear | Action::Style(_) => {}
            Action::TextPick => {
                self.path(&[(-8., -6.), (1., -6.)]);
                self.path(&[(-8., 0.), (1., 0.)]);
                self.path(&[(-8., 6.), (-2., 6.)]);
                self.path(&[(4., -8.), (9., -8.)]);
                self.path(&[(6.5, -8.), (6.5, 8.)]);
                self.path(&[(4., 8.), (9., 8.)]);
            }
            Action::Plugin(_) => {
                for (x, y) in [(-8., -8.), (2., -8.), (-8., 2.)] {
                    self.path(&[(x, y), (x + 6., y), (x + 6., y + 6.), (x, y + 6.), (x, y)]);
                }
                self.path(&[(2., 2.), (2., 5.), (5., 5.), (5., 8.), (8., 8.)]);
                self.path(&[(8., 2.), (8., 3.)]);
            }
            Action::Recognize => {
                self.path(&[(-8.0, -3.0), (-8.0, -8.0), (-3.0, -8.0)]);
                self.path(&[(3.0, -8.0), (8.0, -8.0), (8.0, -3.0)]);
                self.path(&[(-8.0, 3.0), (-8.0, 8.0), (-3.0, 8.0)]);
                self.path(&[(3.0, 8.0), (8.0, 8.0), (8.0, 3.0)]);
                self.path(&[(-4.0, -3.0), (4.0, -3.0)]);
                self.path(&[(0.0, -3.0), (0.0, 4.0)]);
            }
            Action::Translate => {
                self.path(&[(-9., -6.), (2., -6.)]);
                self.path(&[(-4., -9.), (-4., -6.)]);
                self.path(&[(-1., -6.), (-3., -1.), (-8., 3.)]);
                self.path(&[(-7., -4.), (-5., -1.), (-2., 1.)]);
                self.path(&[(0., 8.), (4.5, -3.), (9., 8.)]);
                self.path(&[(2., 4.), (7., 4.)]);
            }
            Action::More => {
                for x in [-6.0, 0.0, 6.0] {
                    unsafe {
                        self.target.FillEllipse(
                            &D2D1_ELLIPSE {
                                point: self.point((x, 0.0)),
                                radiusX: 1.6 * self.scale,
                                radiusY: 1.6 * self.scale,
                            },
                            self.brush,
                        );
                    }
                }
            }
            Action::Through => {
                self.path(&[
                    (-7.0, -8.0),
                    (-7.0, 6.0),
                    (-3.0, 3.0),
                    (1.0, 8.0),
                    (3.0, 7.0),
                    (0.0, 1.0),
                    (6.0, 1.0),
                    (-7.0, -8.0),
                ]);
            }
            Action::Save => {
                self.path(&[(-7.0, -1.0), (-7.0, 7.0), (7.0, 7.0), (7.0, -1.0)]);
                self.path(&[(0.0, -8.0), (0.0, 3.0)]);
                self.path(&[(-3.5, -0.5), (0.0, 3.0), (3.5, -0.5)]);
            }
            Action::Pin => {
                self.path(&[
                    (-4.0, -7.0),
                    (4.0, -7.0),
                    (3.0, -2.0),
                    (6.0, 2.0),
                    (-6.0, 2.0),
                    (-3.0, -2.0),
                    (-4.0, -7.0),
                ]);
                self.path(&[(0.0, 2.0), (0.0, 8.0)]);
            }
            Action::Cancel => {
                self.path(&[(-6.0, -6.0), (6.0, 6.0)]);
                self.path(&[(6.0, -6.0), (-6.0, 6.0)]);
            }
            Action::Copy => self.path(&[(-8.0, 0.0), (-2.0, 6.0), (8.0, -6.0)]),
        }
    }
}

pub fn context_menu(
    hwnd: HWND,
    light: bool,
    can_undo: bool,
    can_redo: bool,
    has_marks: bool,
) -> Result<Option<Action>> {
    let items = vec![
        Item::new(1, "\u{e7a7}", "撤销")
            .shortcut("Ctrl+Z")
            .enabled(can_undo),
        Item::new(2, "\u{e7a6}", "重做")
            .shortcut("Ctrl+Y")
            .enabled(can_redo),
        Item::new(3, "\u{e74d}", "清空标注")
            .danger()
            .enabled(has_marks),
        Item::separator(),
        Item::new(4, "\u{e711}", "取消").shortcut("Esc"),
    ];
    Ok(match menu::at_cursor(hwnd, light, items)? {
        1 => Some(Action::Undo),
        2 => Some(Action::Redo),
        3 => Some(Action::Clear),
        4 => Some(Action::Cancel),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toolbar_and_more_share_extension_order_without_remapping_commands() {
        let mut prefs = crate::extensions::Preferences::default();
        let mut plugins = ["st.qrcode", "st.textpick", "st.translate", "st.new"]
            .map(|id| crate::plugins::Shortcut {
                capability: crate::plugins::Capability::fixture(id),
                bitmap: None,
                key: crate::settings::Settings::default().binding(id).capture,
                id: id.into(),
                name: id.into(),
                icon: crate::plugins::Profile::fixture(id).icon,
                pinned: true,
            })
            .to_vec();
        use Action::{More, Plugin, Recognize, Undo};
        let default = Actions::with_plugins(prefs, None, plugins.clone(), &[]);
        assert_eq!(
            default.visible()[6..12],
            [Plugin(1), Recognize, Plugin(2), Plugin(0), Plugin(3), Undo]
        );
        let order = ["st.translate", "st.qrcode", "ocr", "st.textpick"].map(String::from);
        prefs.ocr.pinned = false;
        plugins[2].pinned = false;
        plugins[1].pinned = false;
        let custom = Actions::with_plugins(prefs, None, plugins.clone(), &order);
        assert_eq!(custom.visible()[6..10], [Plugin(0), Plugin(3), More, Undo]);
        assert_eq!(custom.more, [Plugin(2), Recognize, Plugin(1)]);
        assert!(custom.text_pick() && custom.translate_available());
        assert_eq!(custom.plugin_id(2), Some("st.translate"));
        prefs.ocr.enabled = false;
        plugins.retain(|p| p.id != "st.textpick");
        let reduced = Actions::with_plugins(prefs, None, plugins, &order);
        assert_eq!(reduced.more, [Plugin(1)]);
        assert!(!reduced.text_pick());
    }

    #[test]
    fn plugin_actions_keep_identity_across_pin_states() {
        let tools = vec![
            crate::plugins::Shortcut {
                capability: crate::plugins::Capability::fixture("st.a"),
                bitmap: None,
                key: crate::settings::Settings::default().binding("st.a").capture,
                icon: crate::plugins::Profile::fixture("st.a").icon,
                id: "st.a".into(),
                name: "插件 A".into(),
                pinned: false,
            },
            crate::plugins::Shortcut {
                capability: crate::plugins::Capability::fixture("st.translate"),
                bitmap: None,
                key: crate::settings::Settings::default()
                    .binding("st.translate")
                    .capture,
                icon: crate::plugins::Profile::fixture("st.translate").icon,
                id: "st.translate".into(),
                name: "插件 B".into(),
                pinned: true,
            },
        ];
        let actions = Actions::with_plugins(Default::default(), None, tools.clone(), &[]);
        assert!(actions.visible().contains(&Action::Plugin(1)));
        assert!(actions.more.contains(&Action::Plugin(0)));
        assert_eq!(actions.label(Action::Plugin(0)), "插件 A");
        assert_eq!(actions.plugin_id(1), Some("st.translate"));
        assert_eq!(actions.icon(Action::Plugin(1)), Action::Translate);
        assert!(
            !Actions::with_plugins(Default::default(), Some(true), tools, &[])
                .available(Action::Plugin(1))
        );
    }

    #[test]
    fn compact_toolbar_reserves_only_installed_extensions() {
        let mut prefs = crate::extensions::Preferences::default();
        let actions = Actions::new(prefs, None);
        assert_eq!(actions.visible.len(), 12);
        assert!(!actions.visible().contains(&Action::Redo));
        assert!(!actions.visible().contains(&Action::Clear));
        assert!(actions.available(Action::Redo) && actions.available(Action::Clear));
        assert_eq!(
            actions.visible()[..6],
            [
                Tool::Rectangle,
                Tool::Ellipse,
                Tool::Arrow,
                Tool::Pen,
                Tool::Mosaic,
                Tool::Text
            ]
            .map(Action::Draw)
        );
        assert_eq!(
            actions.visible()[actions.visible.len() - 5..],
            [
                Action::Undo,
                Action::Save,
                Action::Pin,
                Action::Cancel,
                Action::Copy,
            ]
        );
        prefs.ocr.pinned = false;
        let collapsed = Actions::new(prefs, None);
        assert_eq!(collapsed.visible.len(), 12);
        assert_eq!(collapsed.more.len(), 1);
    }

    #[test]
    fn style_rows_stay_on_the_monitor_and_use_their_drawn_hit_targets() {
        let actions = Actions::new(Default::default(), None);
        for dpi in [1., 1.25, 1.5, 2.] {
            for width in [320, 1280] {
                let work = RECT {
                    left: 900,
                    top: 40,
                    right: 900 + width,
                    bottom: 720,
                };
                for region in [
                    work,
                    RECT {
                        bottom: 190,
                        ..work
                    },
                    RECT { top: 550, ..work },
                ] {
                    for tool in [
                        Tool::Arrow,
                        Tool::Highlighter,
                        Tool::Ellipse,
                        Tool::Text,
                        Tool::Mosaic,
                    ] {
                        let layout = Layout::with_actions(
                            region,
                            work,
                            dpi,
                            actions.clone().into(),
                            Some((tool, false)),
                            None,
                        );
                        let panel = layout.palette.as_ref().unwrap();
                        let r = layout.bounds();
                        assert!(
                            r.left >= work.left
                                && r.right <= work.right
                                && r.top >= work.top
                                && r.bottom <= work.bottom
                        );
                        assert!(
                            panel.rect.top >= layout.bar.bottom
                                || panel.rect.bottom <= layout.bar.top
                        );
                        let y = (panel.rect.bottom + panel.rect.top) / 2;
                        let mut seen = Vec::new();
                        for x in panel.rect.left..panel.rect.right {
                            if let Some(Action::Style(choice)) = layout.button_at(POINT { x, y })
                                && seen.last() != Some(&choice)
                            {
                                let slot = panel.button(choice).unwrap();
                                let p = POINT {
                                    x: ((slot.left + slot.right) * 0.5) as i32,
                                    y,
                                };
                                assert!(layout.covers(p));
                                assert_eq!(layout.button_at(p), Some(Action::Style(choice)));
                                seen.push(choice);
                            }
                        }
                        assert_eq!(
                            seen.len(),
                            match tool {
                                Tool::Mosaic => 6,
                                Tool::Text => 11,
                                Tool::Ellipse => 12,
                                _ => 13,
                            }
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn extension_layout_matches_menu_and_shortcuts() {
        use crate::extensions::Preferences;
        let mut prefs = Preferences::default();
        prefs.ocr.pinned = false;
        let actions = Actions::new(prefs, None);
        assert_eq!(actions.visible.len(), 12);
        assert_eq!(actions.visible()[6], Action::More);
        assert!(actions.available(Action::Recognize));
        assert_eq!(actions.more[0], Action::Recognize);
        assert_eq!(actions.more.len(), 1);
        let canvas = Actions::new(prefs, Some(true));
        assert!(canvas.available(Action::Through));
        assert_eq!(canvas.more.len(), 1);
        prefs.ocr.enabled = false;
        let basic = Actions::new(prefs, None);
        assert_eq!(basic.visible.len(), 11);
        assert!(!basic.available(Action::More));
        assert_eq!(basic.visible().last(), Some(&Action::Copy));
    }

    #[test]
    fn aligns_to_right_and_flips_at_bottom() {
        let selection = RECT {
            left: 200,
            top: 500,
            right: 950,
            bottom: 590,
        };
        let layout = Layout::near(selection, 1000, 600, 1.0);
        assert_eq!(layout.bar.right, selection.right);
        assert!(layout.bar.bottom < selection.top);
        assert_eq!(
            layout.button_at(POINT {
                x: layout.bar.right - 19,
                y: layout.bar.top + 20
            }),
            Some(Action::Copy)
        );
        let layout = Layout::near(
            RECT {
                top: 100,
                bottom: 300,
                ..selection
            },
            1000,
            600,
            1.0,
        );
        assert!(layout.bar.top > 300);
    }

    #[test]
    fn toolbar_stays_in_the_secondary_monitors_work_area() {
        let work = RECT {
            left: 1920,
            top: 130,
            right: 3000,
            bottom: 1070,
        };
        let cross_screen = RECT {
            left: 1600,
            top: 175,
            right: 2070,
            bottom: 1052,
        };
        let toolbar = Layout::within(cross_screen, work, 1.5);
        assert!(toolbar.bar.left >= work.left);
        assert!(toolbar.bar.top >= work.top);
        assert!(toolbar.bar.right <= work.right);
        assert!(toolbar.bar.bottom <= work.bottom);
        assert!(toolbar.bar.bottom < cross_screen.top || toolbar.bar.bottom < cross_screen.bottom);
    }
}
