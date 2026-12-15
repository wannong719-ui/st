use crate::capture::Frame;
use std::cell::RefCell;
use windows::Win32::{
    Foundation::{POINT, RECT},
    Graphics::{
        Direct2D::{Common::*, *},
        DirectWrite::*,
    },
};
use windows_numerics::{Matrix3x2, Vector2};

pub const MOSAIC_SIZES: [u8; 4] = [8, 14, 20, 28];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    Rectangle,
    Ellipse,
    Line,
    Arrow,
    Pen,
    Highlighter,
    Mosaic,
    MosaicRect,
    Text,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Style {
    pub rgb: [u8; 3],
    pub width: u8,
    pub opacity: u8,
    pub fill: bool,
    pub font_size: u8,
}

impl Default for Style {
    fn default() -> Self {
        Self {
            rgb: [255, 64, 74],
            width: 3,
            opacity: 255,
            fill: false,
            font_size: 22,
        }
    }
}

impl Style {
    pub fn highlighter() -> Self {
        Self {
            rgb: [255, 222, 51],
            width: 3,
            opacity: 92,
            ..Self::default()
        }
    }

    fn color(self) -> D2D1_COLOR_F {
        D2D1_COLOR_F {
            r: self.rgb[0] as f32 / 255.0,
            g: self.rgb[1] as f32 / 255.0,
            b: self.rgb[2] as f32 / 255.0,
            a: self.opacity as f32 / 255.0,
        }
    }
}

#[derive(Clone)]
pub struct Mark {
    tool: Tool,
    start: POINT,
    end: POINT,
    points: Vec<POINT>,
    text: Vec<u16>,
    style: Style,
}

pub struct TextInput {
    pub bounds: D2D_RECT_F,
    pub caret: D2D_RECT_F,
    content: RECT,
}

impl Mark {
    pub fn tool(&self) -> Tool {
        self.tool
    }

    pub fn style(&self) -> Style {
        self.style
    }
    pub fn set_style(&mut self, style: Style) {
        self.style = style;
    }
    pub fn is_text(&self) -> bool {
        self.tool == Tool::Text
    }
    pub fn clear_text(&mut self) {
        if self.is_text() {
            self.text.clear();
        }
    }

    pub fn bounds(&self) -> RECT {
        if self.is_text() {
            let width = (self.text.iter().filter(|unit| **unit < 128).count() as i32 * 3 / 5
                + self.text.iter().filter(|unit| **unit >= 128).count() as i32)
                .max(1)
                * i32::from(self.style.font_size);
            return RECT {
                left: self.start.x,
                top: self.start.y,
                right: self.start.x + width.max(1),
                bottom: self.start.y + i32::from(self.style.font_size) * 3 / 2,
            };
        }
        let mut rect = RECT {
            left: self.start.x.min(self.end.x),
            top: self.start.y.min(self.end.y),
            right: self.start.x.max(self.end.x),
            bottom: self.start.y.max(self.end.y),
        };
        for point in &self.points {
            rect.left = rect.left.min(point.x);
            rect.top = rect.top.min(point.y);
            rect.right = rect.right.max(point.x);
            rect.bottom = rect.bottom.max(point.y);
        }
        rect.right = rect.right.max(rect.left + 1);
        rect.bottom = rect.bottom.max(rect.top + 1);
        rect
    }

    fn stroke_radius(&self) -> i32 {
        match self.tool {
            Tool::Highlighter => (i32::from(self.style.width) * 5 + 1) / 2,
            Tool::Pen | Tool::Mosaic => (i32::from(self.style.width) + 1) / 2,
            _ => 0,
        }
    }

    pub fn object_bounds(&self, resources: &MarkResources, region: RECT) -> RECT {
        if self.is_text()
            && let Ok(input) = self.text_input_area(resources, region, 1.)
        {
            return input.content;
        }
        let mut rect = self.bounds();
        let pad = self.stroke_radius();
        rect.left -= pad;
        rect.top -= pad;
        rect.right += pad;
        rect.bottom += pad;
        rect
    }

    pub fn hit(&self, point: POINT, bounds: RECT) -> bool {
        let radius = match self.tool {
            Tool::MosaicRect | Tool::Text => 3,
            Tool::Highlighter => i32::from(self.style.width) * 5 / 2 + 3,
            _ => i32::from(self.style.width) / 2 + 4,
        };
        if point.x < bounds.left - radius
            || point.x > bounds.right + radius
            || point.y < bounds.top - radius
            || point.y > bounds.bottom + radius
        {
            return false;
        }
        // Thin strokes should not intercept clicks on the empty space around them.
        let near = |a: POINT, b: POINT| {
            let (dx, dy) = ((b.x - a.x) as f32, (b.y - a.y) as f32);
            let (x, y) = ((point.x - a.x) as f32, (point.y - a.y) as f32);
            let t = ((x * dx + y * dy) / (dx * dx + dy * dy).max(1.)).clamp(0., 1.);
            (x - dx * t).powi(2) + (y - dy * t).powi(2) <= (radius * radius) as f32
        };
        match self.tool {
            Tool::Line | Tool::Arrow => near(self.start, self.end),
            Tool::Pen | Tool::Highlighter | Tool::Mosaic => {
                if self.points.len() == 1 {
                    near(self.start, self.start)
                } else {
                    self.points.windows(2).any(|pair| near(pair[0], pair[1]))
                }
            }
            Tool::Ellipse => {
                let x = (bounds.right + bounds.left - 2 * point.x) as f32;
                let y = (bounds.bottom + bounds.top - 2 * point.y) as f32;
                (x / (bounds.right - bounds.left + 2 * radius) as f32)
                    .hypot(y / (bounds.bottom - bounds.top + 2 * radius) as f32)
                    <= 1.
            }
            _ => true,
        }
    }

    pub fn is_dab(&self) -> bool {
        self.points.len() == 1
    }

    pub fn endpoints(&self) -> Option<[POINT; 2]> {
        matches!(self.tool, Tool::Arrow | Tool::Line).then_some([self.start, self.end])
    }

    pub fn move_endpoint(&mut self, first: bool, point: POINT) {
        if first && point != self.end {
            self.start = point;
        } else if !first && point != self.start {
            self.end = point;
        }
    }

    pub fn translate(&mut self, dx: i32, dy: i32) {
        for point in [&mut self.start, &mut self.end]
            .into_iter()
            .chain(self.points.iter_mut())
        {
            point.x += dx;
            point.y += dy;
        }
    }

    pub fn resize(&mut self, bounds: RECT, target: RECT) {
        let width = (bounds.right - bounds.left).max(1);
        let height = (bounds.bottom - bounds.top).max(1);
        let new_width = target.right - target.left;
        let new_height = target.bottom - target.top;
        if self.is_text() {
            let sx = new_width as f32 / width as f32;
            let sy = new_height as f32 / height as f32;
            let ratio = if (sx - 1.).abs() > (sy - 1.).abs() {
                sx
            } else {
                sy
            };
            let size = self.style.font_size as f32;
            self.style.font_size = (size * ratio).round().clamp(8., 96.) as u8;
            let scale = self.style.font_size as f32 / size;
            let dx = if target.left != bounds.left {
                width - (width as f32 * scale).round() as i32
            } else {
                0
            };
            let dy = if target.top != bounds.top {
                height - (height as f32 * scale).round() as i32
            } else {
                0
            };
            self.translate(dx, dy);
            return;
        }
        let pad = self.stroke_radius();
        let axis = |p: i32, from: i32, to: i32, old: i32, new: i32| {
            if pad > 0 && (old <= 2 * pad + 1 || new <= 2 * pad) {
                return to + new / 2;
            }
            to + pad
                + (f64::from(p - from - pad) * f64::from(new - 2 * pad) / f64::from(old - 2 * pad))
                    .round() as i32
        };
        for point in [&mut self.start, &mut self.end]
            .into_iter()
            .chain(self.points.iter_mut())
        {
            point.x = axis(point.x, bounds.left, target.left, width, new_width);
            point.y = axis(point.y, bounds.top, target.top, height, new_height);
        }
    }
    #[cfg(test)]
    pub fn new(tool: Tool, point: POINT) -> Self {
        Self::styled(tool, point, Style::default())
    }

    pub fn styled(tool: Tool, point: POINT, style: Style) -> Self {
        Self {
            tool,
            start: point,
            end: point,
            points: if matches!(tool, Tool::Pen | Tool::Highlighter | Tool::Mosaic) {
                vec![point]
            } else {
                Vec::new()
            },
            text: Vec::new(),
            style,
        }
    }

    pub fn text_input(&mut self, character: u16) -> bool {
        if self.tool != Tool::Text {
            return false;
        }
        match character {
            8 => {
                if self
                    .text
                    .pop()
                    .is_some_and(|last| (0xdc00..=0xdfff).contains(&last))
                    && self
                        .text
                        .last()
                        .is_some_and(|last| (0xd800..=0xdbff).contains(last))
                {
                    self.text.pop();
                }
            }
            0x20..=0xffff => self.text.push(character),
            _ => return false,
        }
        true
    }

    // Use DirectWrite's insertion position, including trailing spaces and
    // wrapped lines. The padding and minimum width belong only to the overlay.
    pub fn text_input_area(
        &self,
        resources: &MarkResources,
        region: RECT,
        scale: f32,
    ) -> windows::core::Result<TextInput> {
        let start = vector(self.start, POINT::default());
        let mut metrics = DWRITE_TEXT_METRICS::default();
        let mut hit = DWRITE_HIT_TEST_METRICS::default();
        let (mut x, mut y) = (0., 0.);
        unsafe {
            let layout = resources.write.CreateTextLayout(
                &self.text,
                &resources.text_format(self.style.font_size),
                (region.right - self.start.x).max(1) as f32,
                (region.bottom - self.start.y).max(1) as f32,
            )?;
            layout.GetMetrics(&mut metrics)?;
            layout.HitTestTextPosition(self.text.len() as u32, false, &mut x, &mut y, &mut hit)?;
        }
        let pad = (5. * scale).round();
        let line = hit.height.max(f32::from(self.style.font_size));
        let height = metrics.height.max(y + line);
        let width = metrics
            .widthIncludingTrailingWhitespace
            .max(x + 3. * scale)
            .max(120. * scale);
        let bounds = D2D_RECT_F {
            left: (start.X - pad).max(region.left as f32 + scale),
            top: (start.Y - pad).max(region.top as f32 + scale),
            right: (start.X + width + pad).min(region.right as f32 - scale),
            bottom: (start.Y + height + pad).min(region.bottom as f32 - scale),
        };
        let left = (start.X + x).round().min(bounds.right - 3. * scale);
        let top = (start.Y + y + line * 0.08).round();
        let caret = D2D_RECT_F {
            left,
            top,
            right: left + (2. * scale).round(),
            bottom: (start.Y + y + line * 0.92)
                .round()
                .min(bounds.bottom - scale),
        };
        let content = RECT {
            left: self.start.x,
            top: self.start.y,
            right: self.start.x + metrics.widthIncludingTrailingWhitespace.ceil().max(1.) as i32,
            bottom: self.start.y + height.ceil() as i32,
        };
        Ok(TextInput {
            bounds,
            caret,
            content,
        })
    }

    pub fn extend(&mut self, point: POINT) {
        if point != self.end && !self.points.is_empty() {
            self.points.push(point);
        }
        self.end = point;
    }

    pub fn visible(&self) -> bool {
        match self.tool {
            Tool::Pen | Tool::Highlighter | Tool::Mosaic => true,
            Tool::Text => !self.text.is_empty(),
            Tool::Arrow | Tool::Line => self.start != self.end,
            _ => self.start.x != self.end.x && self.start.y != self.end.y,
        }
    }

    pub fn draw(
        &self,
        target: &ID2D1RenderTarget,
        resources: &MarkResources,
        frame: &Frame,
        region: RECT,
        origin: POINT,
    ) {
        if !self.visible() {
            return;
        }
        let start = vector(self.start, origin);
        let end = vector(self.end, origin);
        let rect = D2D_RECT_F {
            left: start.X.min(end.X),
            top: start.Y.min(end.Y),
            right: start.X.max(end.X),
            bottom: start.Y.max(end.Y),
        };
        let ink = &resources.ink;
        let width = self.style.width as f32;
        unsafe {
            ink.SetColor(&self.style.color());
            match self.tool {
                Tool::Rectangle => {
                    if self.style.fill {
                        target.FillRectangle(&rect, ink)
                    } else {
                        target.DrawRectangle(&rect, ink, width, None)
                    }
                }
                Tool::Ellipse => {
                    let ellipse = D2D1_ELLIPSE {
                        point: Vector2 {
                            X: (start.X + end.X) * 0.5,
                            Y: (start.Y + end.Y) * 0.5,
                        },
                        radiusX: (end.X - start.X).abs() * 0.5,
                        radiusY: (end.Y - start.Y).abs() * 0.5,
                    };
                    if self.style.fill {
                        target.FillEllipse(&ellipse, ink)
                    } else {
                        target.DrawEllipse(&ellipse, ink, width, None)
                    }
                }
                Tool::Line => target.DrawLine(start, end, ink, width, None),
                Tool::Arrow => {
                    target.DrawLine(start, end, ink, width, None);
                    let dx = end.X - start.X;
                    let dy = end.Y - start.Y;
                    let length = dx.hypot(dy);
                    let head = (length * 0.35).min(8.0 + width * 2.0);
                    let along = Vector2 {
                        X: dx * head / length,
                        Y: dy * head / length,
                    };
                    for side in [-0.5, 0.5] {
                        target.DrawLine(
                            end,
                            Vector2 {
                                X: end.X - along.X + side * along.Y,
                                Y: end.Y - along.Y - side * along.X,
                            },
                            ink,
                            width,
                            None,
                        );
                    }
                }
                Tool::Pen | Tool::Highlighter => {
                    let width = if self.tool == Tool::Highlighter {
                        width * 5.0
                    } else {
                        width
                    };
                    resources.draw_path(target, &self.points, origin, width, ink);
                }
                Tool::Mosaic => {
                    // Paint a continuous, round-ended path with a pixelated copy
                    // of the source. A single click produces a circular dab.
                    let tile = (self.style.width / 2).max(4);
                    if let Ok(brush) = resources.mosaic_brush(target, frame, region, origin, tile) {
                        resources.draw_path(target, &self.points, origin, width, &brush);
                    } else {
                        ink.SetColor(&D2D1_COLOR_F {
                            a: 1.,
                            ..Default::default()
                        });
                        resources.draw_path(target, &self.points, origin, width, ink);
                    }
                }
                Tool::MosaicRect => draw_mosaic(
                    target,
                    &resources.pixels,
                    frame,
                    origin,
                    self.start,
                    self.end,
                    self.style.width,
                ),
                Tool::Text => target.DrawText(
                    &self.text,
                    &resources.text_format(self.style.font_size),
                    &D2D_RECT_F {
                        left: start.X,
                        top: start.Y,
                        right: (region.right - origin.x) as f32,
                        bottom: (region.bottom - origin.y) as f32,
                    },
                    ink,
                    D2D1_DRAW_TEXT_OPTIONS_CLIP,
                    DWRITE_MEASURING_MODE_NATURAL,
                ),
            }
        }
    }
}

fn vector(point: POINT, origin: POINT) -> Vector2 {
    Vector2 {
        X: (point.x - origin.x) as f32,
        Y: (point.y - origin.y) as f32,
    }
}

fn draw_mosaic(
    target: &ID2D1RenderTarget,
    brush: &ID2D1SolidColorBrush,
    frame: &Frame,
    origin: POINT,
    start: POINT,
    end: POINT,
    tile: u8,
) {
    let tile = i32::from(tile.max(1));
    let right = start.x.max(end.x).min(frame.width as i32);
    let bottom = start.y.max(end.y).min(frame.height as i32);
    for top in (start.y.min(end.y).max(0)..bottom).step_by(tile as usize) {
        for left in (start.x.min(end.x).max(0)..right).step_by(tile as usize) {
            let tile_right = (left + tile).min(right);
            let tile_bottom = (top + tile).min(bottom);
            let center_x = ((left + tile_right) / 2) as usize;
            let center_y = ((top + tile_bottom) / 2) as usize;
            let offset = (center_y * frame.width as usize + center_x) * 4;
            let color = &frame.pixels[offset..offset + 4];
            unsafe {
                brush.SetColor(&D2D1_COLOR_F {
                    r: f32::from(color[2]) / 255.0,
                    g: f32::from(color[1]) / 255.0,
                    b: f32::from(color[0]) / 255.0,
                    a: 1.0,
                });
                target.FillRectangle(
                    &D2D_RECT_F {
                        left: (left - origin.x) as f32,
                        top: (top - origin.y) as f32,
                        right: (tile_right - origin.x) as f32,
                        bottom: (tile_bottom - origin.y) as f32,
                    },
                    brush,
                );
            }
        }
    }
}

pub const INK: D2D1_COLOR_F = D2D1_COLOR_F {
    r: 1.0,
    g: 0.25,
    b: 0.29,
    a: 1.0,
};

pub struct MarkResources {
    pub ink: ID2D1SolidColorBrush,
    pub pixels: ID2D1SolidColorBrush,
    factory: ID2D1Factory,
    round: ID2D1StrokeStyle,
    write: IDWriteFactory,
    text: IDWriteTextFormat,
    formats: RefCell<Vec<(u8, IDWriteTextFormat)>>,
    mosaic: RefCell<Vec<MosaicBrush>>,
}

struct MosaicBrush {
    region: RECT,
    tile: u8,
    brush: ID2D1BitmapBrush,
}

impl MarkResources {
    pub fn new(target: &ID2D1RenderTarget) -> windows::core::Result<Self> {
        unsafe {
            let factory = target.GetFactory()?;
            let round = factory.CreateStrokeStyle(
                &D2D1_STROKE_STYLE_PROPERTIES {
                    startCap: D2D1_CAP_STYLE_ROUND,
                    endCap: D2D1_CAP_STYLE_ROUND,
                    dashCap: D2D1_CAP_STYLE_ROUND,
                    lineJoin: D2D1_LINE_JOIN_ROUND,
                    miterLimit: 10.0,
                    dashStyle: D2D1_DASH_STYLE_SOLID,
                    dashOffset: 0.0,
                },
                None,
            )?;
            let write: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let text = write.CreateTextFormat(
                windows::core::w!("Microsoft YaHei UI"),
                None,
                DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                22.0,
                windows::core::w!("zh-CN"),
            )?;
            Ok(Self {
                ink: target.CreateSolidColorBrush(&INK, None)?,
                pixels: target.CreateSolidColorBrush(&INK, None)?,
                factory,
                round,
                write,
                text,
                formats: RefCell::new(Vec::new()),
                mosaic: RefCell::new(Vec::new()),
            })
        }
    }

    fn text_format(&self, size: u8) -> IDWriteTextFormat {
        if size == 22 {
            return self.text.clone();
        }
        let mut formats = self.formats.borrow_mut();
        if let Some((_, format)) = formats.iter().find(|(old, _)| *old == size) {
            return format.clone();
        }
        let result = unsafe {
            self.write.CreateTextFormat(
                windows::core::w!("Microsoft YaHei UI"),
                None,
                DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size as f32,
                windows::core::w!("zh-CN"),
            )
        };
        let format = result.unwrap_or_else(|_| self.text.clone());
        formats.push((size, format.clone()));
        format
    }

    fn mosaic_brush(
        &self,
        target: &ID2D1RenderTarget,
        frame: &Frame,
        region: RECT,
        origin: POINT,
        tile: u8,
    ) -> windows::core::Result<ID2D1BitmapBrush> {
        // Resources belong to one frozen frame and one render target. Reuse the
        // small texture per size until the selection moves or changes size.
        let mut cache = self.mosaic.borrow_mut();
        cache.retain(|entry| entry.region == region);
        if let Some(entry) = cache.iter().find(|entry| entry.tile == tile) {
            return Ok(entry.brush.clone());
        }
        let step = i32::from(tile);
        let width = (region.right - region.left) as u32;
        let height = (region.bottom - region.top) as u32;
        let mut small = Frame {
            bounds: region,
            width: width.div_ceil(tile.into()),
            height: height.div_ceil(tile.into()),
            pixels: Vec::new(),
        };
        small
            .pixels
            .reserve(small.width as usize * small.height as usize * 4);
        for y in (region.top..region.bottom).step_by(step as usize) {
            let sy = (y + step / 2).min(region.bottom - 1) as usize;
            for x in (region.left..region.right).step_by(step as usize) {
                let sx = (x + step / 2).min(region.right - 1) as usize;
                let offset = (sy * frame.width as usize + sx) * 4;
                small
                    .pixels
                    .extend_from_slice(&frame.pixels[offset..offset + 4]);
            }
        }
        let bitmap = crate::output::load_bitmap(target, &small)?;
        let properties = D2D1_BITMAP_BRUSH_PROPERTIES {
            interpolationMode: D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
            ..Default::default()
        };
        let transform = Matrix3x2::scale(step as f32, step as f32)
            * Matrix3x2::translation(
                (region.left - origin.x) as f32,
                (region.top - origin.y) as f32,
            );
        let brush = unsafe {
            target.CreateBitmapBrush(
                &bitmap,
                Some(&properties),
                Some(&D2D1_BRUSH_PROPERTIES {
                    opacity: 1.,
                    transform,
                }),
            )?
        };
        cache.push(MosaicBrush {
            region,
            tile,
            brush: brush.clone(),
        });
        Ok(brush)
    }

    fn draw_path(
        &self,
        target: &ID2D1RenderTarget,
        points: &[POINT],
        origin: POINT,
        width: f32,
        brush: &ID2D1Brush,
    ) {
        let [first, rest @ ..] = points else {
            return;
        };
        unsafe {
            if rest.is_empty() {
                target.FillEllipse(
                    &D2D1_ELLIPSE {
                        point: vector(*first, origin),
                        radiusX: width / 2.0,
                        radiusY: width / 2.0,
                    },
                    brush,
                );
                return;
            }
            let path = self.factory.CreatePathGeometry().and_then(|path| {
                let sink = path.Open()?;
                sink.BeginFigure(vector(*first, origin), D2D1_FIGURE_BEGIN_HOLLOW);
                let points: Vec<_> = rest.iter().map(|&point| vector(point, origin)).collect();
                sink.AddLines(&points);
                sink.EndFigure(D2D1_FIGURE_END_OPEN);
                sink.Close()?;
                Ok(path)
            });
            if let Ok(path) = path {
                target.DrawGeometry(&path, brush, width, &self.round);
            }
        }
    }
}

pub fn draw_marks<'a>(
    target: &ID2D1RenderTarget,
    resources: &MarkResources,
    frame: &Frame,
    region: RECT,
    marks: impl IntoIterator<Item = &'a Mark>,
    origin: POINT,
) {
    let clip = D2D_RECT_F {
        left: (region.left - origin.x) as f32,
        top: (region.top - origin.y) as f32,
        right: (region.right - origin.x) as f32,
        bottom: (region.bottom - origin.y) as f32,
    };
    unsafe {
        target.PushAxisAlignedClip(&clip, D2D1_ANTIALIAS_MODE_ALIASED);
    }
    for mark in marks {
        mark.draw(target, resources, frame, region, origin);
    }
    unsafe {
        target.PopAxisAlignedClip();
    }
}
