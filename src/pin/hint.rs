use crate::toolbar::{color, label_text, round_fill};
use windows::{
    Win32::{
        Foundation::RECT,
        Graphics::{
            Direct2D::{Common::*, *},
            DirectWrite::*,
        },
    },
    core::{Result, w},
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum ThroughHint {
    Off,
    Expanded,
    Compact,
}

impl ThroughHint {
    pub(super) fn draw(self, target: &ID2D1RenderTarget, bounds: RECT, dpi: u32) -> Result<()> {
        if self == Self::Off {
            return Ok(());
        }
        let scale = dpi.max(96) as f32 / 96.0;
        let width = (bounds.right - bounds.left) as f32 / scale;
        let height = (bounds.bottom - bounds.top) as f32 / scale;
        let expanded = self == Self::Expanded;
        let (w, h, title, help) = if expanded && height >= 68.0 && width >= 144.0 {
            let (w, help) = if width >= 320.0 {
                (304.0, "右键 ST 托盘图标 → 贴图管理 → 取消鼠标穿透")
            } else if width >= 200.0 {
                (184.0, "在托盘「贴图管理」中取消")
            } else {
                (128.0, "托盘 → 贴图管理")
            };
            (w, 54.0, "鼠标穿透已开启", help)
        } else if expanded && width >= 136.0 && height >= 36.0 {
            (120.0, 28.0, "鼠标穿透已开启", "")
        } else if width >= 88.0 && height >= 32.0 {
            (80.0, 24.0, "鼠标穿透", "")
        } else {
            let size = width.min(height).min(12.0);
            (size, size, "", "")
        };
        let gap = ((width - w).min(height - h) / 2.0).min(8.0);
        let right = bounds.right as f32 - gap * scale;
        let top = bounds.top as f32 + gap * scale;
        let rect = D2D_RECT_F {
            left: right - w * scale,
            top,
            right,
            bottom: top + h * scale,
        };
        unsafe {
            let brush = target.CreateSolidColorBrush(&color(0, 0, 0), None)?;
            round_fill(
                target,
                &brush,
                rect,
                (h / 2.0).min(8.0) * scale,
                D2D1_COLOR_F {
                    a: 0.92,
                    ..color(24, 31, 42)
                },
            );
            let (cx, cy, radius) = if title.is_empty() {
                (w / 2.0, h / 2.0, (w / 3.0).min(3.5))
            } else if help.is_empty() {
                (11.0, h / 2.0, 3.0)
            } else {
                (15.0, 16.0, 3.5)
            };
            brush.SetColor(&color(97, 229, 192));
            target.FillEllipse(
                &D2D1_ELLIPSE {
                    point: windows_numerics::Vector2 {
                        X: rect.left + cx * scale,
                        Y: top + cy * scale,
                    },
                    radiusX: radius * scale,
                    radiusY: radius * scale,
                },
                &brush,
            );
            if title.is_empty() {
                return Ok(());
            }
            let write: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let format = write.CreateTextFormat(
                w!("Microsoft YaHei UI"),
                None,
                DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                13.0 * scale,
                w!("zh-CN"),
            )?;
            format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
            format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
            let line = |text: &str, x: f32, y: f32| {
                label_text(
                    target,
                    &brush,
                    &format,
                    text,
                    D2D_RECT_F {
                        left: rect.left + x * scale,
                        top: top + (y - 11.0) * scale,
                        bottom: top + (y + 11.0) * scale,
                        right,
                    },
                );
            };
            line(title, cx + 8.0, cy);
            if !help.is_empty() {
                brush.SetOpacity(0.85);
                line(help, 11.0, 37.0);
            }
        }
        Ok(())
    }
}
