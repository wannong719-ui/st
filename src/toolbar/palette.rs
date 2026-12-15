use super::*;

const INKS: [([u8; 3], &str); 6] = [
    ([255, 64, 74], "红色"),
    ([255, 222, 51], "黄色"),
    ([0, 195, 122], "绿色"),
    ([55, 145, 255], "蓝色"),
    ([255, 255, 255], "白色"),
    ([0, 0, 0], "黑色"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    Variant(Tool),
    Color(usize),
    Width(u8),
    Font(u8),
    Tile(u8),
    Fill,
    Opacity,
}

impl Choice {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Variant(Tool::Arrow) => "箭头",
            Self::Variant(Tool::Pen) => "画笔",
            Self::Variant(Tool::Mosaic) => "圆形涂抹",
            Self::Variant(Tool::MosaicRect) => "矩形打码",
            Self::Variant(tool) => Action::Draw(tool).label(),
            Self::Color(i) => INKS[i].1,
            Self::Width(1) => "线宽 1 px",
            Self::Width(3) => "线宽 3 px",
            Self::Width(6) => "线宽 6 px",
            Self::Width(_) => "线宽 10 px",
            Self::Font(_) => "字号",
            Self::Tile(8) => "马赛克 8 px",
            Self::Tile(14) => "马赛克 14 px",
            Self::Tile(20) => "马赛克 20 px",
            Self::Tile(_) => "马赛克 28 px",
            Self::Fill => "切换填充",
            Self::Opacity => "不透明度",
        }
    }

    pub fn apply(self, style: &mut Style) {
        match self {
            Self::Color(i) => style.rgb = INKS[i].0,
            Self::Width(w) | Self::Tile(w) => style.width = w,
            Self::Font(size) => style.font_size = size,
            Self::Fill => style.fill = !style.fill,
            Self::Variant(_) | Self::Opacity => {}
        }
    }

    fn selected(self, buttons: Buttons) -> bool {
        let style = buttons.style;
        match self {
            Self::Variant(tool) => buttons.tool == Some(tool),
            Self::Color(i) => style.rgb == INKS[i].0,
            Self::Width(w) | Self::Tile(w) => style.width == w,
            Self::Font(size) => style.font_size == size,
            Self::Fill => style.fill,
            Self::Opacity => false,
        }
    }
}

// The same row geometry drives hit testing, tooltips and drawing. No popup
// window or mouse capture is needed to open the style row.
pub(super) struct Palette {
    pub rect: RECT,
    choices: [Choice; 13],
    len: usize,
    step: i32,
    pad: i32,
    scale: f32,
}

impl Palette {
    pub fn new(layout: &Layout, region: RECT, tool: Tool, editing: bool) -> Option<Self> {
        let mut choices = [Choice::Opacity; 13];
        let mut len = 0;
        let mut push = |item| {
            choices[len] = item;
            len += 1;
        };
        if primary(tool) == Tool::Mosaic {
            if !editing {
                push(Choice::Variant(Tool::Mosaic));
                push(Choice::Variant(Tool::MosaicRect));
            }
            for tile in crate::annotation::MOSAIC_SIZES {
                push(Choice::Tile(tile));
            }
        } else {
            if !editing {
                let variants: &[Tool] = match primary(tool) {
                    Tool::Arrow => &[Tool::Arrow, Tool::Line],
                    Tool::Pen => &[Tool::Pen, Tool::Highlighter],
                    _ => &[],
                };
                for &variant in variants {
                    push(Choice::Variant(variant));
                }
            }
            if tool == Tool::Text {
                for size in [16, 22, 32, 44] {
                    push(Choice::Font(size));
                }
            } else {
                for width in [1, 3, 6, 10] {
                    push(Choice::Width(width));
                }
            }
            if matches!(tool, Tool::Ellipse | Tool::Rectangle) {
                push(Choice::Fill);
            }
            for i in 0..INKS.len() {
                push(Choice::Color(i));
            }
            push(Choice::Opacity);
        }

        let scale = layout.scale;
        let px = |v: f32| (v * scale).round() as i32;
        let area = layout.work;
        let bar = layout.bar;
        let pad = px(5.);
        let gap = px(4.);
        let step = px(27.).min((area.right - area.left - pad * 4) / len as i32);
        let height = px(34.);
        if step <= 0 || height <= 0 {
            return None;
        }
        let width = len as i32 * step + pad * 2;
        let index = layout
            .actions
            .visible()
            .iter()
            .position(|&a| a == Action::Draw(primary(tool)))?;
        let anchor = bar.left + layout.padding + layout.step * index as i32 + layout.step / 2;
        let left = (anchor - width / 2)
            .clamp(bar.left, (bar.right - width).max(bar.left))
            .clamp(area.left + pad, area.right - width - pad);
        let below = bar.bottom + gap;
        let above = bar.top - gap - height;
        let top = if below + height <= area.bottom - gap
            && (bar.top >= region.bottom || above < area.top + gap)
        {
            below
        } else if above >= area.top + gap {
            above
        } else {
            return None;
        };
        Some(Self {
            rect: RECT {
                left,
                top,
                right: left + width,
                bottom: top + height,
            },
            choices,
            len,
            step,
            pad,
            scale,
        })
    }

    pub fn choice_at(&self, point: POINT) -> Option<Choice> {
        let offset = point.x - self.rect.left - self.pad;
        if offset < 0 || !contains(self.rect, point) {
            return None;
        }
        self.choices[..self.len]
            .get((offset / self.step) as usize)
            .copied()
    }

    fn slot(&self, i: usize) -> D2D_RECT_F {
        let left = self.rect.left + self.pad + i as i32 * self.step;
        D2D_RECT_F {
            left: left as f32,
            right: (left + self.step) as f32,
            top: self.rect.top as f32,
            bottom: self.rect.bottom as f32,
        }
    }

    pub fn button(&self, choice: Choice) -> Option<D2D_RECT_F> {
        self.choices[..self.len]
            .iter()
            .position(|&c| c == choice)
            .map(|i| self.slot(i))
    }

    pub fn draw(
        &self,
        target: &ID2D1RenderTarget,
        brush: &ID2D1SolidColorBrush,
        text: &IDWriteTextFormat,
        buttons: Buttons,
    ) {
        let s = self.scale;
        round_fill(target, brush, rect_f(self.rect), 7. * s, color(31, 31, 33));
        for (i, &choice) in self.choices[..self.len].iter().enumerate() {
            let slot = self.slot(i);
            let x = (slot.left + slot.right) * 0.5;
            let y = (slot.top + slot.bottom) * 0.5;
            let ellipse = |r: f32| D2D1_ELLIPSE {
                point: Vector2 { X: x, Y: y },
                radiusX: r * s,
                radiusY: r * s,
            };
            let square = |r: f32| D2D_RECT_F {
                left: x - r * s,
                right: x + r * s,
                top: y - r * s,
                bottom: y + r * s,
            };
            let active = choice.selected(buttons);
            let hover = buttons.hover == Some(Action::Style(choice));
            let ink = if active {
                color(9, 207, 133)
            } else {
                color(210, 210, 214)
            };
            if hover || active && !matches!(choice, Choice::Color(_)) {
                round_fill(
                    target,
                    brush,
                    square(12.),
                    4. * s,
                    if active {
                        color(24, 63, 51)
                    } else {
                        color(57, 57, 61)
                    },
                );
            }
            unsafe {
                if matches!(choice, Choice::Color(0) | Choice::Opacity)
                    || i == 2 && matches!(self.choices[0], Choice::Variant(_))
                {
                    brush.SetColor(&color(62, 62, 66));
                    target.DrawLine(
                        Vector2 {
                            X: slot.left,
                            Y: y - 8. * s,
                        },
                        Vector2 {
                            X: slot.left,
                            Y: y + 8. * s,
                        },
                        brush,
                        s,
                        None,
                    );
                }
                brush.SetColor(&ink);
                match choice {
                    Choice::Variant(tool) => Icon {
                        target,
                        brush,
                        x,
                        y,
                        scale: 0.82 * s,
                    }
                    .draw(Action::Draw(match tool {
                        Tool::Mosaic => Tool::Ellipse,
                        Tool::MosaicRect => Tool::Rectangle,
                        _ => tool,
                    })),
                    Choice::Width(w) => target.FillEllipse(&ellipse(1.25 + w as f32 * 0.48), brush),
                    Choice::Color(index) => {
                        let [r, g, b] = INKS[index].0;
                        brush.SetColor(&color(r, g, b));
                        target.FillEllipse(&ellipse(7.), brush);
                        if active {
                            brush.SetColor(&color(248, 248, 250));
                            target.DrawEllipse(&ellipse(9.5), brush, 1.3 * s, None);
                        }
                    }
                    Choice::Fill => {
                        target.DrawRectangle(&square(6.), brush, 1.4 * s, None);
                        target.FillRectangle(
                            &D2D_RECT_F {
                                top: if active { y - 6. * s } else { y },
                                ..square(6.)
                            },
                            brush,
                        );
                    }
                    Choice::Tile(size) => {
                        target.FillEllipse(&ellipse(f32::from(size) / 4.), brush);
                    }
                    Choice::Font(n) => {
                        let previous = text.GetTextAlignment();
                        let _ = text.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
                        label_text(
                            target,
                            brush,
                            text,
                            &n.to_string(),
                            D2D_RECT_F {
                                top: y - 10. * s,
                                ..slot
                            },
                        );
                        let _ = text.SetTextAlignment(previous);
                    }
                    Choice::Opacity => {
                        target.DrawEllipse(&ellipse(7.), brush, 1.3 * s, None);
                        let clip = D2D_RECT_F {
                            right: x,
                            ..square(7.)
                        };
                        target.PushAxisAlignedClip(&clip, D2D1_ANTIALIAS_MODE_ALIASED);
                        target.FillEllipse(&ellipse(7.), brush);
                        target.PopAxisAlignedClip();
                    }
                }
            }
        }
    }
}

pub fn choose_opacity(hwnd: HWND, current: u8) -> Result<Option<u8>> {
    let id = popup_menu(hwnd, |menu| unsafe {
        for (value, title) in [
            (255, w!("100%")),
            (192, w!("75%")),
            (128, w!("50%")),
            (92, w!("36%")),
            (64, w!("25%")),
        ] {
            let flag = if current == value {
                MF_CHECKED
            } else {
                MF_UNCHECKED
            };
            AppendMenuW(menu, MF_STRING | flag, value as usize, title)?;
        }
        Ok(())
    })?;
    Ok((id != 0).then_some(id as u8))
}
