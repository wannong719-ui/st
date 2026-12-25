use super::*;
use crate::popup::Theme;

impl Actions {
    fn row(&self, action: Action) -> (&str, &str) {
        match action {
            Action::Recognize => ("文字识别", "F7"),
            Action::Plugin(i) => (&self.plugins[i].name, &self.plugins[i].key),
            _ => (self.label(action), ""),
        }
    }
}

// Coordinates stay in the frozen desktop's pixel space, just like the toolbar.
#[derive(Clone, Copy)]
pub struct MorePanel {
    pub rect: RECT,
    scale: f32,
    light: bool,
    pad: i32,
    step: i32,
    rows: usize,
    first: usize,
    focus: Option<usize>,
}

impl MorePanel {
    pub fn new(layout: &Layout, region: RECT, light: bool) -> Option<Self> {
        let actions = &layout.actions;
        let index = actions.visible().iter().position(|&a| a == Action::More)?;
        let scale = layout.scale;
        let px = |n: f32| (n * scale).round() as i32;
        let pad = px(5.);
        let gap = px(6.);
        let step = px(34.).max(1);
        let work = layout.work;
        let bounds = layout.bounds();
        let above = bounds.top - work.top - 2 * gap;
        let below = work.bottom - bounds.bottom - 2 * gap;
        let full = step * actions.more.len() as i32 + 2 * pad;
        let down = if above.min(below) >= full {
            layout.bar.top >= region.bottom
        } else {
            below >= above
        };
        let space = if down { below } else { above };
        let rows = actions
            .more
            .len()
            .min(((space - 2 * pad) / step).max(0) as usize);
        if rows == 0 {
            return None;
        }
        let height = rows as i32 * step + 2 * pad;
        let width = actions
            .more
            .iter()
            .map(|&action| {
                let (label, key) = actions.row(action);
                let name_width: f32 = label
                    .chars()
                    .map(|c| if c.is_ascii() { 8.5 } else { 14. })
                    .sum();
                px(name_width
                    + if key.is_empty() {
                        60.
                    } else {
                        68. + key.len() as f32 * 8.
                    })
            })
            .max()?
            .max(px(176.))
            .min(work.right - work.left - 2 * gap);
        if width <= 0 {
            return None;
        }
        let center =
            layout.bar.left + layout.padding + layout.step * index as i32 + layout.step / 2;
        let left = (center - width / 2).clamp(work.left + gap, work.right - gap - width);
        let top = if down {
            bounds.bottom + gap
        } else {
            bounds.top - gap - height
        };
        Some(Self {
            rect: RECT {
                left,
                top,
                right: left + width,
                bottom: top + height,
            },
            scale,
            light,
            pad,
            step,
            rows,
            first: 0,
            focus: None,
        })
    }

    fn index(&self, p: POINT) -> Option<usize> {
        let y = p.y - self.rect.top - self.pad;
        (p.x >= self.rect.left + self.pad
            && p.x < self.rect.right - self.pad
            && y >= 0
            && y < self.step * self.rows as i32)
            .then(|| self.first + (y / self.step) as usize)
    }

    pub fn at(&self, point: POINT, actions: &Actions) -> Option<Action> {
        actions.more.get(self.index(point)?).copied()
    }

    pub fn pointer_moved(&mut self) -> bool {
        self.focus.take().is_some()
    }

    pub fn scroll(&mut self, actions: &Actions, up: bool) {
        self.focus = None;
        self.first = if up {
            self.first.saturating_sub(1)
        } else {
            (self.first + 1).min(actions.more.len() - self.rows)
        };
    }

    pub fn navigate(&mut self, actions: &Actions, pointer: Option<POINT>, up: bool) {
        let count = actions.more.len();
        let current = self.focus.or_else(|| pointer.and_then(|p| self.index(p)));
        let next = if up {
            (current.unwrap_or(0) + count - 1) % count
        } else {
            current.map_or(0, |i| (i + 1) % count)
        };
        self.first = self
            .first
            .min(next)
            .max((next + 1).saturating_sub(self.rows));
        self.focus = Some(next);
    }

    pub fn selected(&self, actions: &Actions, pointer: Option<POINT>) -> Option<Action> {
        actions
            .more
            .get(self.focus.or_else(|| self.index(pointer?))?)
            .copied()
    }

    pub(super) fn draw(
        &self,
        target: &ID2D1RenderTarget,
        brush: &ID2D1SolidColorBrush,
        format: &IDWriteTextFormat,
        write: &IDWriteFactory,
        actions: &Actions,
        buttons: Buttons,
    ) {
        let s = self.scale;
        let theme = Theme::new(self.light);
        let rgb = |v: u32| color((v >> 16) as u8, (v >> 8) as u8, v as u8);
        let panel = rect_f(self.rect);
        let mut shadow = panel;
        shadow.top += 2. * s;
        shadow.bottom += 2. * s;
        round_fill(
            target,
            brush,
            shadow,
            8. * s,
            D2D1_COLOR_F {
                a: 0.16,
                ..color(0, 0, 0)
            },
        );
        round_fill(target, brush, panel, 8. * s, rgb(theme.line));
        let inset = s.max(1.);
        round_fill(
            target,
            brush,
            D2D_RECT_F {
                left: panel.left + inset,
                top: panel.top + inset,
                right: panel.right - inset,
                bottom: panel.bottom - inset,
            },
            7. * s,
            rgb(theme.tone(theme.bg, 0x1f1f21)),
        );
        let pad = self.pad as f32;
        let h = self.step as f32;
        let hover = self.focus.map(|i| actions.more[i]).or(buttons.hover);
        for (row, &action) in actions.more[self.first..self.first + self.rows]
            .iter()
            .enumerate()
        {
            let y = panel.top + pad + row as f32 * h;
            if buttons.pressed == Some(action) || hover == Some(action) {
                let fill = if buttons.pressed == Some(action) {
                    theme.tint
                } else {
                    theme.hover
                };
                round_fill(
                    target,
                    brush,
                    D2D_RECT_F {
                        left: panel.left + pad,
                        right: panel.right - pad,
                        top: y,
                        bottom: y + h,
                    },
                    5. * s,
                    rgb(fill),
                );
            }
            let icon = Icon::new(
                target,
                brush,
                Vector2 {
                    X: panel.left + 22. * s,
                    Y: y + h * 0.5,
                },
                s,
            );
            unsafe { brush.SetColor(&rgb(theme.tone(0x46536a, 0xc7c7cb))) };
            actions.draw_icon(&icon, action);
            let (label, key) = actions.row(action);
            let text = |value: &str, x: f32, right: f32, ink: u32, trailing: bool| {
                let units: Vec<_> = value.encode_utf16().collect();
                unsafe {
                    let Ok(line) = write.CreateTextLayout(&units, format, right - x, h) else {
                        return;
                    };
                    let _ = line.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
                    let _ = line.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
                    if trailing {
                        let _ = line.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_TRAILING);
                    }
                    let _ = line.SetFontSize(
                        if trailing { 12. * s } else { 14. * s },
                        DWRITE_TEXT_RANGE {
                            startPosition: 0,
                            length: units.len() as u32,
                        },
                    );
                    brush.SetColor(&rgb(ink));
                    target.DrawTextLayout(
                        Vector2 { X: x, Y: y },
                        &line,
                        brush,
                        D2D1_DRAW_TEXT_OPTIONS_CLIP,
                    );
                }
            };
            let end = panel.right - 16. * s;
            let label_end = if key.is_empty() {
                end
            } else {
                let width = (key.len() as f32 * 8.).max(30.);
                text(key, end - width * s, end, theme.muted, true);
                end - (width + 6.) * s
            };
            text(label, panel.left + 40. * s, label_end, theme.text, false);
        }
        if self.rows < actions.more.len() {
            let unit = self.rows as f32 * h / actions.more.len() as f32;
            let top = panel.top + pad + self.first as f32 * unit;
            round_fill(
                target,
                brush,
                D2D_RECT_F {
                    left: panel.right - 4. * s,
                    right: panel.right - 2. * s,
                    top,
                    bottom: top + self.rows as f32 * unit,
                },
                s,
                rgb(theme.muted),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(n: usize) -> std::rc::Rc<Actions> {
        let plugins = (0..n)
            .map(|i| crate::plugins::Shortcut {
                capability: crate::plugins::Capability::fixture("st.demo"),
                bitmap: None,
                key: crate::settings::Settings::default()
                    .binding("st.demo")
                    .capture,
                id: format!("st.test{i}"),
                name: format!("扩展 {i}"),
                icon: crate::plugins::Icon::Extension,
                pinned: false,
            })
            .collect();
        Actions::with_plugins(Default::default(), None, plugins, &[]).into()
    }

    #[test]
    fn placement_uses_the_button_and_avoids_the_style_row() {
        let work = RECT {
            left: 1600,
            top: 50,
            right: 3520,
            bottom: 1130,
        };
        for scale in [1., 1.25, 1.5, 2.] {
            for (top, bottom, down) in [
                (130, 350, true),
                (730, 1100, false),
                (240, 970, scale == 2.),
            ] {
                let region = RECT {
                    left: 1800,
                    top,
                    right: 3140,
                    bottom,
                };
                let layout = Layout::with_actions(
                    region,
                    work,
                    scale,
                    list(4),
                    Some((Tool::Pen, false)),
                    None,
                );
                let panel = MorePanel::new(&layout, region, false).unwrap();
                let anchor = layout.button(
                    layout
                        .actions
                        .visible()
                        .iter()
                        .position(|&a| a == Action::More)
                        .unwrap(),
                );
                let r = panel.rect;
                assert!(
                    (r.left + r.right - (anchor.left + anchor.right).round() as i32).abs() <= 2
                );
                let gap = (6. * scale).round() as i32;
                if down {
                    assert_eq!(r.top, layout.bounds().bottom + gap)
                } else {
                    assert_eq!(r.bottom, layout.bounds().top - gap)
                }
                assert!(
                    r.top >= work.top
                        && r.bottom <= work.bottom
                        && r.left >= work.left
                        && r.right <= work.right
                );
            }
        }
    }

    #[test]
    fn short_monitor_scrolls_without_changing_plugin_indices() {
        let work = RECT {
            left: 760,
            top: 20,
            right: 1400,
            bottom: 300,
        };
        let actions = list(18);
        let mut layout = Layout::with_actions(work, work, 1., actions.clone(), None, None);
        let mut panel = MorePanel::new(&layout, work, true).unwrap();
        assert!(panel.rows < actions.more.len());
        let point = POINT {
            x: panel.rect.left + 20,
            y: panel.rect.top + 20,
        };
        assert_eq!(panel.at(point, &actions), Some(Action::Plugin(0)));
        panel.scroll(&actions, false);
        assert_eq!(panel.at(point, &actions), Some(Action::Plugin(1)));
        panel.navigate(&actions, None, true);
        assert_eq!(panel.selected(&actions, None), Some(Action::Plugin(17)));
        layout.more = Some(panel);
        let last = POINT {
            y: panel.rect.bottom - 20,
            ..point
        };
        assert!(layout.covers(last));
        assert_eq!(layout.button_at(last), Some(Action::Plugin(17)));
        assert_eq!(
            layout.button_at(POINT {
                y: panel.rect.top,
                ..point
            }),
            None
        );
        panel.navigate(&actions, None, false);
        assert_eq!(panel.selected(&actions, None), Some(Action::Plugin(0)));
    }
}
