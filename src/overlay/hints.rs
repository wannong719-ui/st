use super::{RegionSnapshot, Selection, SelectionMode, contains, toolbar};
use windows::Win32::{
    Foundation::{POINT, RECT},
    Graphics::{
        Direct2D::{
            Common::{D2D_RECT_F, D2D1_COLOR_F},
            ID2D1RenderTarget, ID2D1SolidColorBrush,
        },
        DirectWrite::IDWriteTextFormat,
    },
};

// Individual key widths in logical pixels. Each chord ends at the same tab stop.
type Hint = (&'static [(&'static str, i32)], &'static str);
const ROW: i32 = 31;
const PADDING: i32 = 7;
const COPY: Hint = (&[("Enter", 44)], "复制当前截图");
const SAVE: Hint = (&[("Ctrl", 32), ("S", 17)], "保存截图到文件");
const CANCEL: Hint = (&[("Esc", 29)], "取消截图");
const PICKER: &[Hint] = &[(&[("Shift", 39)], "切换取色格式")];
const SELECT: &[Hint] = &[
    (&[("Tab", 30)], "切换控件、窗口或屏幕选区"),
    (&[("M", 21)], "显示或隐藏放大镜"),
    (&[("C", 19)], "进入全屏取色"),
    COPY,
    SAVE,
    CANCEL,
];
const SELECT_TEXT: &[Hint] = &[
    SELECT[0],
    SELECT[1],
    SELECT[2],
    (&[("F6", 25)], "拖选并复制截图文字"),
    COPY,
    SAVE,
    CANCEL,
];
const ADJUST: &[Hint] = &[
    (
        &[("←", 20), ("↑", 20), ("↓", 20), ("→", 20)],
        "将选区移动 1 像素",
    ),
    (&[("Shift", 39), ("方向键", 51)], "逐像素调整选区大小"),
    COPY,
    SAVE,
    CANCEL,
];

#[derive(PartialEq)]
pub(super) struct Hints {
    pub(super) rect: RECT,
    pub(super) dpi: u32,
    keys: &'static [Hint],
}

pub(super) fn picker_placement(
    regions: &RegionSnapshot,
    panel: super::magnifier::Panel,
) -> Option<Hints> {
    let p = panel.point;
    let monitor = regions.monitor_for(RECT {
        left: p.x,
        top: p.y,
        right: p.x + 1,
        bottom: p.y + 1,
    });
    let px = |v: i32| (v * monitor.dpi as i32 + 48) / 96;
    let left = monitor.bounds.left + px(13);
    let bottom = monitor.bounds.bottom - px(10);
    let rect = RECT {
        left,
        bottom,
        right: left + px(164),
        top: bottom - px(PADDING * 2 + ROW),
    };
    let near = RECT {
        left: rect.left - px(8),
        right: rect.right + px(8),
        top: rect.top - px(8),
        bottom: rect.bottom + px(8),
    };
    if near.right > monitor.bounds.right
        || near.top < monitor.bounds.top
        || contains(near, p)
        || overlaps(near, panel.rect)
    {
        return None;
    }
    Some(Hints {
        rect,
        dpi: monitor.dpi,
        keys: PICKER,
    })
}

pub(super) fn placement(
    regions: &RegionSnapshot,
    selection: &Selection,
    pointer: Option<POINT>,
    text_pick: bool,
) -> Option<Hints> {
    let (anchor, mut keys) = match selection.mode {
        SelectionMode::Hover => {
            let p = pointer.unwrap_or_default();
            let anchor = RECT {
                left: p.x,
                top: p.y,
                right: p.x + 1,
                bottom: p.y + 1,
            };
            let list = if text_pick { SELECT_TEXT } else { SELECT };
            let keys = if selection.level().is_some() {
                list
            } else {
                &list[1..]
            };
            (anchor, keys)
        }
        SelectionMode::Locked(region) => (region.bounds, ADJUST),
        SelectionMode::Pressed { .. } | SelectionMode::Adjusting { .. } => return None,
    };
    let monitor = regions.monitor_for(anchor);
    let area = monitor.bounds;
    let px = |v: i32| (v as f32 * monitor.dpi as f32 / 96.).round() as i32;
    let left = area.left + px(13);
    let bottom = area.bottom - px(10);
    let right = (left + px(330)).min(area.right - px(10));
    if right - left < px(284) {
        return None;
    }
    // Leave at least half the display free, dropping entire rows on small screens.
    let height = |rows: usize| px(PADDING * 2 + ROW * rows as i32);
    while height(keys.len()) > (area.bottom - area.top) / 2 {
        if keys.len() <= 2 {
            return None;
        }
        keys = if keys.len() == 3 {
            &[COPY, CANCEL]
        } else {
            &keys[1..]
        };
    }
    let rect = RECT {
        left,
        top: bottom - height(keys.len()),
        right,
        bottom,
    };
    let near = RECT {
        left: left - px(8),
        top: rect.top - px(8),
        right: rect.right + px(8),
        bottom: bottom + px(8),
    };
    if pointer.is_some_and(|p| contains(near, p)) {
        return None;
    }
    if let Some(region) = selection.selected() {
        let r = region.bounds;
        if selection.locked().is_some() && overlaps(near, r) {
            return None;
        }
        // The size label is normally just above the hovered control.
        if r.top >= near.top && r.top <= near.bottom + px(28) && r.left < near.right {
            return None;
        }
    }
    Some(Hints {
        rect,
        dpi: monitor.dpi,
        keys,
    })
}

fn overlaps(a: RECT, b: RECT) -> bool {
    a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom
}

impl Hints {
    pub(super) fn obscures(&self, bar: Option<RECT>, picker: Option<RECT>) -> bool {
        let scale = self.dpi as f32 / 96.;
        if let Some(mut bar) = bar {
            // Reserve space for the toolbar's hover label as well.
            bar.top -= (34. * scale).ceil() as i32;
            bar.bottom += (6. * scale).ceil() as i32;
            if overlaps(self.rect, bar) {
                return true;
            }
        }
        picker.is_some_and(|panel| overlaps(self.rect, panel))
    }

    pub(super) fn draw(
        &self,
        target: &ID2D1RenderTarget,
        brush: &ID2D1SolidColorBrush,
        text: &IDWriteTextFormat,
    ) {
        let scale = self.dpi as f32 / 96.;
        let panel = toolbar::rect_f(self.rect);
        let px = |v: i32| (v as f32 * scale).round();
        let stroke = scale.round().max(1.);
        // Snap the outline to physical pixels so the thin edges stay sharp at 125% / 150%.
        let outline = |rect: D2D_RECT_F, color: D2D1_COLOR_F| {
            let inset = stroke * 0.5;
            let line = D2D_RECT_F {
                left: rect.left + inset,
                top: rect.top + inset,
                right: rect.right - inset,
                bottom: rect.bottom - inset,
            };
            unsafe {
                brush.SetColor(&color);
                target.DrawRectangle(&line, brush, stroke, None);
            }
        };
        unsafe {
            brush.SetColor(&D2D1_COLOR_F {
                a: 0.79,
                ..toolbar::color(0, 0, 0)
            });
            target.FillRectangle(&panel, brush);
        }
        outline(panel, toolbar::color(93, 93, 93));
        for (i, &(keys, title)) in self.keys.iter().enumerate() {
            let row = PADDING + ROW * i as i32;
            let label = |s: &str, left: f32, right: f32| {
                toolbar::label_text(
                    target,
                    brush,
                    text,
                    s,
                    D2D_RECT_F {
                        left,
                        top: panel.top + px(row + 6),
                        right,
                        bottom: panel.top + px(row + ROW),
                    },
                );
            };
            let key_end = if self.keys.len() == 1 { 51 } else { 102 };
            let mut end = key_end;
            for &(key, w) in keys.iter().rev() {
                let cap = D2D_RECT_F {
                    left: panel.left + px(end - w),
                    right: panel.left + px(end),
                    top: panel.top + px(row + 6),
                    bottom: panel.top + px(row + 25),
                };
                outline(cap, toolbar::color(190, 190, 190));
                label(key, cap.left + px(4), cap.right);
                end -= w + 4;
            }
            label(title, panel.left + px(key_end + 13), panel.right - px(6));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::Monitor;

    #[test]
    fn picker_shows_only_shift_and_avoids_the_sample_point() {
        let regions = RegionSnapshot::empty(RECT {
            left: 0,
            top: 0,
            right: 1280,
            bottom: 720,
        });
        let hint_at = |point| {
            let panel =
                crate::magnifier::Panel::new(&regions, crate::magnifier::Mode::Picker, Some(point))
                    .unwrap();
            picker_placement(&regions, panel)
        };
        let hint = hint_at(POINT { x: 600, y: 150 }).unwrap();
        assert_eq!(hint.keys, PICKER);
        assert_eq!(hint.keys.len(), 1);
        assert_eq!(hint.keys[0].0[0].0, "Shift");
        assert!(hint_at(POINT { x: 42, y: 685 }).is_none());
    }

    #[test]
    fn anchors_to_pointer_screen_and_keeps_whole_rows() {
        let left = RECT {
            left: -800,
            top: 0,
            right: 0,
            bottom: 600,
        };
        let right = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        let desktop = RECT {
            left: -800,
            ..right
        };
        let regions = RegionSnapshot::for_monitors(
            desktop,
            &[
                Monitor {
                    bounds: left,
                    work: RECT {
                        bottom: 540,
                        ..left
                    },
                    dpi: 144,
                },
                Monitor {
                    bounds: right,
                    work: right,
                    dpi: 96,
                },
            ],
        );
        let selection = Selection::default();
        let secondary =
            placement(&regions, &selection, Some(POINT { x: 400, y: 80 }), false).unwrap();
        assert_eq!(
            (secondary.dpi, secondary.rect.left, secondary.rect.bottom),
            (144, 20, 585)
        );
        assert!(secondary.rect.right <= 776);
        assert!(secondary.keys.contains(&COPY) && secondary.keys.contains(&CANCEL));
        let primary =
            placement(&regions, &selection, Some(POINT { x: 1350, y: 80 }), false).unwrap();
        assert_eq!(
            (primary.dpi, primary.rect.left, primary.rect.bottom),
            (96, 813, 1070)
        );
        assert_eq!(primary.keys.len(), secondary.keys.len());
        let small = RegionSnapshot::empty(RECT {
            left: 0,
            top: 0,
            right: 320,
            bottom: 200,
        });
        let compact = placement(&small, &selection, None, false).unwrap();
        assert_eq!(compact.keys, &[COPY, CANCEL]);
    }

    #[test]
    fn avoids_locked_crop_toolbar_and_magnifier() {
        let screen = RECT {
            left: 0,
            top: 0,
            right: 1280,
            bottom: 720,
        };
        let regions = RegionSnapshot::empty(screen);
        let mut selection = Selection::default();
        selection.update_hover(&regions, POINT { x: 500, y: 400 });
        let hints = placement(&regions, &selection, None, false).unwrap();
        assert!(hints.obscures(Some(hints.rect), None));
        assert!(hints.obscures(None, Some(hints.rect)));
        selection.lock();
        assert!(placement(&regions, &selection, None, false).is_none());
    }
}
