use super::*;

pub(super) struct Bar {
    work: RECT,
    pub(super) rect: RECT,
    pub(super) scale: f32,
    buttons: Vec<(Button, i32, i32)>,
}

impl Bar {
    pub(super) fn new(work: RECT, dpi: u32, translate: bool, multi_pick: bool) -> Self {
        use Button::*;
        let mut buttons = vec![];
        let mut x = 160;
        for (button, width) in [
            (Copy, 68),
            (Append, 94),
            (Translate, 70),
            (All, 65),
            (Back, 94),
        ] {
            if button == Translate && !translate || button == Append && !multi_pick {
                continue;
            }
            buttons.push((button, x, x + width));
            x += width;
        }
        let full = x + 8;
        let scale = (dpi as f32 / 96.).min((work.right - work.left).max(1) as f32 / full as f32);
        let width = (full as f32 * scale).round() as i32;
        let height = (50. * scale).round() as i32;
        let mut bar = Self {
            work,
            rect: RECT {
                right: width,
                bottom: height,
                ..Default::default()
            },
            scale,
            buttons,
        };
        bar.move_to(
            (work.left + work.right - width) / 2,
            work.bottom - height - (26. * scale) as i32,
        );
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
            let length: f32 = text
                .chars()
                .map(|c| if c.is_ascii() { 8. } else { 14. })
                .sum();
            let pad = ((width - length) / 2.).max(0.);
            unsafe {
                brush.SetColor(&color);
                target.DrawText(
                    &units,
                    format,
                    &rect(x + pad, 15., width - pad, 24.),
                    brush,
                    D2D1_DRAW_TEXT_OPTIONS_CLIP,
                    DWRITE_MEASURING_MODE_NATURAL,
                );
            }
        };
        let muted = toolbar::color(154, 164, 179);
        let white = toolbar::color(242, 246, 250);
        let green = toolbar::color(68, 219, 165);
        let hover = self.at(pick.pointer);
        fill(panel, 12., toolbar::color(35, 39, 48));
        for x in [14., 19.] {
            for y in [19., 24., 29.] {
                fill(
                    rect(x, y, 2.6, 2.6),
                    1.3,
                    if hover == Some(Handle) { white } else { muted },
                );
            }
        }
        let empty = pick.ranges.is_empty();
        let status = match pick.ranges.len() {
            0 => "截图取词".into(),
            1 => format!("已选 {} 字", pick.selected_count()),
            n => format!("{n} 段 · {} 字", pick.selected_count()),
        };
        label(&status, 26., 124., if empty { white } else { green });
        fill(rect(151., 14., 1., 22.), 0., toolbar::color(75, 82, 94));
        for &(button, a, b) in &self.buttons {
            let title = match button {
                Copy => "复制",
                Append => "追加复制",
                Translate => "翻译",
                All => "全选",
                Back => "返回截图",
                _ => continue,
            };
            let disabled = if button == Back {
                false
            } else if button == All {
                pick.words.is_empty()
            } else {
                empty
            };
            let x = a as f32;
            let width = (b - a) as f32;
            let hover = hover == Some(button) && !disabled;
            let color = if button == Copy && !disabled {
                fill(
                    rect(x + 2., 8., width - 4., 34.),
                    7.,
                    if hover {
                        toolbar::color(92, 236, 187)
                    } else {
                        green
                    },
                );
                toolbar::color(16, 44, 37)
            } else if disabled {
                muted
            } else {
                if hover {
                    fill(
                        rect(x + 2., 8., width - 4., 34.),
                        7.,
                        toolbar::color(62, 69, 81),
                    );
                }
                white
            };
            label(title, x, width, color);
        }
    }
}
