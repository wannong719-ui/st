use super::*;
use windows_numerics::Vector2;

const HEIGHT: f32 = 38.;

pub(super) struct Bar {
    work: RECT,
    pub(super) rect: RECT,
    pub(super) scale: f32,
    buttons: Vec<(Button, i32, i32)>,
    pub(super) tip: Option<Button>,
}

impl Bar {
    pub(super) fn new(work: RECT, area: RECT, dpi: u32, translate: bool, multi_pick: bool) -> Self {
        use Button::*;
        let mut buttons = vec![];
        let mut x = if multi_pick { 122 } else { 112 };
        for button in [All, Copy, Append, Translate, Back] {
            if button == Translate && !translate || button == Append && !multi_pick {
                continue;
            }
            if button == Back {
                x += 6;
            }
            buttons.push((button, x, x + 34));
            x += 34;
        }
        let full = x + 7;
        let scale = (dpi.max(1) as f32 / 96.)
            .min((work.right - work.left).max(1) as f32 / full as f32)
            .min((work.bottom - work.top).max(1) as f32 / HEIGHT);
        let width = (full as f32 * scale).round() as i32;
        let height = (HEIGHT * scale).round() as i32;
        let mut bar = Self {
            work,
            rect: RECT {
                right: width,
                bottom: height,
                ..Default::default()
            },
            scale,
            buttons,
            tip: None,
        };
        // Place once, on the part of the selection visible on this monitor.
        // Finishing OCR or changing the selection must not undo a manual drag.
        let gap = (8. * scale).round() as i32;
        let right = area.right.min(work.right);
        let y = if area.bottom + gap + height <= work.bottom {
            area.bottom + gap
        } else if area.top - gap - height >= work.top {
            area.top - gap - height
        } else {
            area.bottom.min(work.bottom) - height - 2 * gap
        };
        bar.move_to(right - width, y);
        bar
    }

    pub(super) fn move_to(&mut self, x: i32, y: i32) {
        let width = self.rect.right - self.rect.left;
        let height = self.rect.bottom - self.rect.top;
        let left = x.clamp(
            self.work.left,
            (self.work.right - width).max(self.work.left),
        );
        let top = y.clamp(
            self.work.top,
            (self.work.bottom - height).max(self.work.top),
        );
        self.rect = RECT {
            left,
            top,
            right: left + width,
            bottom: top + height,
        };
    }

    pub(super) fn at(&self, p: POINT) -> Option<Button> {
        if !contains(self.rect, p) {
            return None;
        }
        let x = (p.x - self.rect.left) as f32 / self.scale;
        Some(
            self.buttons
                .iter()
                .find(|(_, a, b)| x >= *a as f32 && x < *b as f32)
                .map_or(Button::Handle, |(b, _, _)| *b),
        )
    }

    pub(super) fn tip_text(&self, pick: &Pick) -> Option<&'static str> {
        use Button::*;
        Some(match self.tip? {
            Handle if pick.options.multi_pick => "拖动工具栏  ·  Ctrl 多选  ·  双击选行",
            Handle => "拖动工具栏  ·  双击选行",
            All if pick.options.auto_copy => "全选并复制  ·  Ctrl+A",
            All => "全选  ·  Ctrl+A",
            Copy if pick.options.multi_pick => "Ctrl+C 复制  ·  Enter 复制并退出",
            Copy => "复制并退出  ·  Ctrl+C 或 Enter",
            Append => "追加复制  ·  Ctrl+Shift+C",
            Translate => "翻译所选文字",
            Back => "返回截图  ·  Esc",
            _ => return None,
        })
    }

    pub(super) fn hint(
        &self,
        pick: &Pick,
        renderer: &Renderer,
        format: &IDWriteTextFormat,
        text: &str,
    ) {
        let s = self.scale;
        let bar = self.rect;
        let padding = 9. * s;
        let gap = 6. * s;
        let max_width = (self.work.right - self.work.left) as f32 - 2. * padding;
        let max_height = (self.work.bottom - self.work.top) as f32 - HEIGHT * s - 2. * gap;
        if max_width <= 0. || max_height <= 0. {
            return;
        }
        let units: Vec<_> = text.encode_utf16().collect();
        let mut metrics = DWRITE_TEXT_METRICS::default();
        let Ok(layout) = (unsafe {
            renderer
                .write
                .CreateTextLayout(&units, format, max_width, max_height)
        }) else {
            return;
        };
        if unsafe { layout.GetMetrics(&mut metrics) }.is_err() {
            return;
        }
        let width =
            (metrics.width.ceil() + 2. * padding).min((self.work.right - self.work.left) as f32);
        let height = metrics.height.ceil().min(max_height) + gap;
        let center = self
            .buttons
            .iter()
            .find(|(button, _, _)| Some(*button) == self.tip)
            .map_or((bar.left + bar.right) as f32 / 2., |(_, a, b)| {
                bar.left as f32 + (a + b) as f32 * s / 2.
            });
        // Keep the hint on the outside of the selected area when space permits.
        let left = (center - width / 2.)
            .round()
            .clamp(self.work.left as f32, self.work.right as f32 - width);
        let above = bar.top as f32 - gap - height;
        let below = bar.bottom as f32 + gap;
        let top = if above < self.work.top as f32
            || (bar.top >= pick.area.bottom && below + height <= self.work.bottom as f32)
        {
            below
        } else {
            above
        }
        .clamp(
            self.work.top as f32,
            (self.work.bottom as f32 - height).max(self.work.top as f32),
        );
        let bounds = D2D_RECT_F {
            left,
            top,
            right: left + width,
            bottom: top + height,
        };
        toolbar::round_fill(
            &renderer.target,
            &renderer.chrome,
            bounds,
            6. * s,
            toolbar::color(35, 39, 48),
        );
        unsafe {
            renderer.chrome.SetColor(&toolbar::color(242, 246, 250));
            renderer.target.DrawTextLayout(
                Vector2 {
                    X: left + padding,
                    Y: top + gap / 2.,
                },
                &layout,
                &renderer.chrome,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
            );
        }
    }

    pub(super) fn draw(&self, pick: &Pick, renderer: &Renderer, format: &IDWriteTextFormat) {
        use Button::*;
        let s = self.scale;
        let panel = toolbar::rect_f(self.rect);
        let target = &renderer.target;
        let brush = &renderer.chrome;
        let rect = |x: f32, y: f32, w: f32, h: f32| D2D_RECT_F {
            left: panel.left + x * s,
            top: panel.top + y * s,
            right: panel.left + (x + w) * s,
            bottom: panel.top + (y + h) * s,
        };
        let fill =
            |bounds, radius, color| toolbar::round_fill(target, brush, bounds, radius * s, color);
        let label = |text: &str, x: f32, width: f32, color: D2D1_COLOR_F| {
            let units: Vec<_> = text.encode_utf16().collect();
            unsafe {
                let Ok(layout) =
                    renderer
                        .write
                        .CreateTextLayout(&units, format, width * s, HEIGHT * s)
                else {
                    return;
                };
                let _ = layout.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
                let _ = layout.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
                let _ = layout.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
                let mut metrics = DWRITE_TEXT_METRICS::default();
                if layout.GetMetrics(&mut metrics).is_ok() && metrics.width > width * s {
                    let _ = layout.SetFontSize(
                        format.GetFontSize() * width * s / metrics.width,
                        DWRITE_TEXT_RANGE {
                            startPosition: 0,
                            length: units.len() as u32,
                        },
                    );
                }
                brush.SetColor(&color);
                target.DrawTextLayout(
                    Vector2 {
                        X: panel.left + x * s,
                        Y: panel.top,
                    },
                    &layout,
                    brush,
                    D2D1_DRAW_TEXT_OPTIONS_CLIP,
                );
            }
        };
        let muted = toolbar::color(107, 107, 111);
        let white = toolbar::color(199, 199, 203);
        let green = toolbar::color(9, 207, 133);
        let hover = self.at(pick.pointer);
        fill(panel, 8., toolbar::color(31, 31, 33));
        for x in [10., 15.] {
            for y in [13., 18., 23.] {
                fill(
                    rect(x, y, 2.6, 2.6),
                    1.3,
                    if hover == Some(Handle) {
                        white
                    } else {
                        toolbar::color(148, 148, 155)
                    },
                );
            }
        }
        let empty = pick.ranges.is_empty();
        let status = match pick.ranges.len() {
            0 if pick.scanning_since.is_some() => "识别中…".into(),
            0 if pick.words.is_empty() => "无可选文字".into(),
            0 if pick.options.auto_copy => "松开复制".into(),
            0 => "拖选文字".into(),
            1 => format!("已选 {} 字", pick.selected_count()),
            n => format!("{n} 段 · {} 字", pick.selected_count()),
        };
        let divider = self.buttons[0].1 as f32 - 6.;
        label(
            &status,
            24.,
            divider - 24.,
            if empty { white } else { green },
        );
        let line = toolbar::color(65, 65, 68);
        fill(rect(divider, 9., 1., 20.), 0., line);
        for &(button, a, b) in &self.buttons {
            let disabled = match button {
                Back => false,
                All => pick.words.is_empty(),
                _ => empty,
            };
            let x = (a + b) as f32 / 2.;
            let hovered = hover == Some(button);
            if !disabled && (hovered || button == Copy) {
                let pressed =
                    hovered && matches!(pick.gesture, Gesture::Button(id) if button == id);
                fill(
                    rect(x - 15., 5., 30., 28.),
                    5.,
                    if pressed {
                        toolbar::color(60, 60, 63)
                    } else {
                        toolbar::color(45, 45, 47)
                    },
                );
            }
            if button == Back {
                fill(rect(x - 20., 9., 1., 20.), 0., line);
            }
            let color = if disabled {
                muted
            } else if button == Copy {
                green
            } else {
                white
            };
            unsafe {
                brush.SetColor(&color);
            }
            let icon = toolbar::Icon::new(
                target,
                brush,
                Vector2 {
                    X: panel.left + x * s,
                    Y: panel.top + HEIGHT * s / 2.,
                },
                s,
            );
            match button {
                All => {
                    for a in [-1., 1.] {
                        for b in [-1., 1.] {
                            icon.path(&[(a * 8., b * 3.), (a * 8., b * 8.), (a * 3., b * 8.)]);
                        }
                    }
                    for y in [-3., 0., 3.] {
                        icon.path(&[(-4., y), (4., y)]);
                    }
                }
                Copy | Append => {
                    icon.path(&[(-6., 4.), (-8., 4.), (-8., -8.), (3., -8.), (3., -6.)]);
                    icon.path(&[(-4., -4.), (7., -4.), (7., 8.), (-4., 8.), (-4., -4.)]);
                    if button == Append {
                        icon.path(&[(1.5, -1.), (1.5, 5.)]);
                        icon.path(&[(-1.5, 2.), (4.5, 2.)]);
                    }
                }
                Translate => icon.draw(Action::Translate),
                Back => {
                    icon.path(&[(8., -7.), (8., 2.), (-8., 2.)]);
                    icon.path(&[(-3., -3.), (-8., 2.), (-3., 7.)]);
                }
                _ => unreachable!(),
            }
        }
    }
}
