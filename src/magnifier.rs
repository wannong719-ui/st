use crate::{capture::Frame, regions::RegionSnapshot, toolbar};
use windows::Win32::{
    Foundation::{POINT, RECT},
    Graphics::{
        Direct2D::{Common::*, *},
        DirectWrite::{DWRITE_MEASURING_MODE_NATURAL, IDWriteTextFormat},
    },
};
use windows_numerics::Vector2;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ColorFormat {
    #[default]
    Hex,
    Rgb,
    Rgba,
    Hsl,
}

impl ColorFormat {
    pub fn next(self) -> Self {
        match self {
            Self::Hex => Self::Rgb,
            Self::Rgb => Self::Rgba,
            Self::Rgba => Self::Hsl,
            Self::Hsl => Self::Hex,
        }
    }
}

pub fn sample(frame: &Frame, point: POINT, format: ColorFormat) -> Option<String> {
    if point.x < 0 || point.y < 0 || point.x >= frame.width as i32 || point.y >= frame.height as i32
    {
        return None;
    }
    let offset = (point.y as usize * frame.width as usize + point.x as usize) * 4;
    let [b, g, r, a] = frame.pixels[offset..offset + 4].try_into().unwrap();
    Some(match format {
        ColorFormat::Hex => format!("#{r:02X}{g:02X}{b:02X}"),
        ColorFormat::Rgb => format!("RGB({r}, {g}, {b})"),
        ColorFormat::Rgba => {
            let alpha = (f64::from(a) * 1000. / 255.).round() / 1000.;
            format!("RGBA({r}, {g}, {b}, {alpha})")
        }
        ColorFormat::Hsl => {
            let (r, g, b) = (r as f64 / 255.0, g as f64 / 255.0, b as f64 / 255.0);
            let max = r.max(g).max(b);
            let min = r.min(g).min(b);
            let d = max - min;
            let l = (max + min) * 0.5;
            let s = if d == 0.0 {
                0.0
            } else {
                d / (1.0 - (2.0 * l - 1.0).abs())
            };
            let h = if d == 0.0 {
                0.0
            } else if max == r {
                (g - b) / d
            } else if max == g {
                (b - r) / d + 2.0
            } else {
                (r - g) / d + 4.0
            };
            format!(
                "HSL({:.0}°, {:.0}%, {:.0}%)",
                (h * 60.0).rem_euclid(360.0),
                s * 100.0,
                l * 100.0
            )
        }
    })
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Mode {
    #[default]
    Off,
    Live,
    Picker,
}

// The 260 × 64 picker includes an extra eight logical pixels per side for its shadow.
const PICKER_SIZE: (i32, i32) = (276, 80);
const PICKER_BG: D2D1_COLOR_F = toolbar::color(42, 42, 44);

#[derive(Clone, Copy)]
pub struct Panel {
    pub rect: RECT,
    pub point: POINT,
    pub dpi: u32,
    picker: bool,
}

impl Panel {
    pub fn new(regions: &RegionSnapshot, mode: Mode, pointer: Option<POINT>) -> Option<Self> {
        if mode == Mode::Off {
            return None;
        }
        let point = pointer?;
        let monitor = regions.monitor_for(RECT {
            left: point.x,
            top: point.y,
            right: point.x + 1,
            bottom: point.y + 1,
        });
        let picker = mode == Mode::Picker;
        let mut area = monitor.work;
        let (width, height) = if picker { PICKER_SIZE } else { (244, 166) };
        if area.right - area.left < width || area.bottom - area.top < height {
            area = monitor.bounds;
        }
        let dpi = monitor
            .dpi
            .min(((area.right - area.left) * 96 / width) as u32)
            .min(((area.bottom - area.top) * 96 / height) as u32)
            .max(1);
        let px = |v: i32| (v * dpi as i32 + 48) / 96;
        let axis = |p: i32, start: i32, end: i32, size: i32| {
            let gap = px(if picker { 10 } else { 22 });
            let forward = p + gap;
            let pos = if forward + size <= end {
                forward
            } else {
                p - gap - size
            };
            pos.clamp(start, (end - size).max(start))
        };
        let left = axis(point.x, area.left, area.right, px(width));
        let top = axis(point.y, area.top, area.bottom, px(height));
        Some(Self {
            point,
            dpi,
            picker,
            rect: RECT {
                left,
                top,
                right: left + px(width),
                bottom: top + px(height),
            },
        })
    }
}

pub struct Preview<'a> {
    pub frame: &'a Frame,
    pub panel: Panel,
    pub format: ColorFormat,
}

pub fn draw(
    target: &ID2D1RenderTarget,
    bitmap: &ID2D1Bitmap,
    brush: &ID2D1SolidColorBrush,
    text: &IDWriteTextFormat,
    preview: Preview<'_>,
) {
    let Preview {
        frame,
        panel,
        format,
    } = preview;
    let Panel {
        point, dpi, picker, ..
    } = panel;
    let Some(value) = sample(frame, point, format) else {
        return;
    };
    let rect = toolbar::rect_f(panel.rect);
    let scale = dpi as f32 / 96.;
    let offset = (point.y as usize * frame.width as usize + point.x as usize) * 4;
    let [b, g, r, _] = frame.pixels[offset..offset + 4].try_into().unwrap();
    let swatch = toolbar::color(r, g, b);
    if picker {
        draw_picker_card(target, brush, text, panel, &value, swatch);
    } else {
        toolbar::round_fill(target, brush, rect, 9. * scale, toolbar::color(29, 30, 34));
    }
    let (radius, cell, inset) = if picker { (3, 7., 16.) } else { (5, 10., 11.) };
    let cell = cell * scale;
    let grid = cell * (radius * 2 + 1) as f32;
    let grid_left = rect.left + (inset * scale).round();
    let grid_top = rect.top + (inset * scale).round();
    let source = RECT {
        left: (point.x - radius).max(0),
        top: (point.y - radius).max(0),
        right: (point.x + radius + 1).min(frame.width as i32),
        bottom: (point.y + radius + 1).min(frame.height as i32),
    };
    // Keep the sampled pixel centered even when the lens extends beyond the desktop.
    let destination = D2D_RECT_F {
        left: grid_left + (source.left - point.x + radius) as f32 * cell,
        top: grid_top + (source.top - point.y + radius) as f32 * cell,
        right: grid_left + (source.right - point.x + radius) as f32 * cell,
        bottom: grid_top + (source.bottom - point.y + radius) as f32 * cell,
    };
    let lens = D2D_RECT_F {
        left: grid_left,
        top: grid_top,
        right: grid_left + grid,
        bottom: grid_top + grid,
    };
    let center = D2D_RECT_F {
        left: grid_left + radius as f32 * cell,
        top: grid_top + radius as f32 * cell,
        right: grid_left + (radius + 1) as f32 * cell,
        bottom: grid_top + (radius + 1) as f32 * cell,
    };
    unsafe {
        brush.SetColor(&toolbar::color(61, 61, 65));
        target.FillRectangle(&lens, brush);
        target.DrawBitmap(
            bitmap,
            Some(&destination),
            1.0,
            D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
            Some(&toolbar::rect_f(source)),
        );
        if picker {
            draw_grid(target, brush, lens, center, scale);
            return;
        }
        brush.SetColor(&toolbar::color(0, 220, 135));
        target.DrawRectangle(&center, brush, 2.0 * scale, None);
        target.DrawLine(
            Vector2 {
                X: point.x as f32 - 12.0 * scale,
                Y: point.y as f32,
            },
            Vector2 {
                X: point.x as f32 + 12.0 * scale,
                Y: point.y as f32,
            },
            brush,
            scale,
            None,
        );
        target.DrawLine(
            Vector2 {
                X: point.x as f32,
                Y: point.y as f32 - 12.0 * scale,
            },
            Vector2 {
                X: point.x as f32,
                Y: point.y as f32 + 12.0 * scale,
            },
            brush,
            scale,
            None,
        );
    }

    let box_at = |x: f32, y: f32, w: f32, h: f32| D2D_RECT_F {
        left: rect.left + x * scale,
        top: rect.top + y * scale,
        right: rect.left + (x + w) * scale,
        bottom: rect.top + (y + h) * scale,
    };
    let label = |s: &str, x: f32, y: f32, w: f32| {
        toolbar::label_text(target, brush, text, s, box_at(x, y, w, 23.))
    };
    toolbar::round_fill(
        target,
        brush,
        box_at(132., 11., 101., 52.),
        6. * scale,
        toolbar::color(89, 92, 99),
    );
    toolbar::round_fill(
        target,
        brush,
        box_at(133., 12., 99., 50.),
        5. * scale,
        swatch,
    );
    label(
        &format!("X  {}", frame.bounds.left + point.x),
        134.,
        68.,
        100.,
    );
    label(
        &format!("Y  {}", frame.bounds.top + point.y),
        134.,
        87.,
        100.,
    );
    label(&value, 11., 130., 224.);
    label("C 全屏取色", 133., 105., 106.);
}

fn draw_picker_card(
    target: &ID2D1RenderTarget,
    brush: &ID2D1SolidColorBrush,
    text: &IDWriteTextFormat,
    panel: Panel,
    value: &str,
    swatch: D2D1_COLOR_F,
) {
    let scale = panel.dpi as f32 / 96.;
    let x = |v: f32| panel.rect.left as f32 + (8. + v) * scale;
    let y = |v: f32| panel.rect.top as f32 + (8. + v) * scale;
    let area = |l, t, r, b| D2D_RECT_F {
        left: x(l),
        top: y(t),
        right: x(r),
        bottom: y(b),
    };
    // A short stack of translucent edges avoids a blur pass on each mouse move.
    for i in (1..=6).rev() {
        let d = i as f32;
        toolbar::round_fill(
            target,
            brush,
            area(-d, 2. - d, 260. + d, 66. + d),
            (12. + d) * scale,
            D2D1_COLOR_F {
                a: 0.012 * (7. - d),
                ..toolbar::color(0, 0, 0)
            },
        );
    }
    toolbar::round_fill(
        target,
        brush,
        area(0., 0., 260., 64.),
        12. * scale,
        PICKER_BG,
    );
    toolbar::round_fill(target, brush, area(68., 12., 84., 28.), 4. * scale, swatch);
    let rounded = |rect, radius: f32| D2D1_ROUNDED_RECT {
        rect,
        radiusX: radius * scale,
        radiusY: radius * scale,
    };
    unsafe {
        brush.SetColor(&D2D1_COLOR_F {
            a: 0.28,
            ..toolbar::color(255, 255, 255)
        });
        target.DrawRoundedRectangle(&rounded(area(68., 12., 84., 28.), 4.), brush, scale, None);
        toolbar::label_text(target, brush, text, value, area(91., 8., 252., 32.));
        brush.SetColor(&toolbar::color(190, 191, 196));
        target.DrawRoundedRectangle(
            &rounded(area(71., 36.5, 81., 51.5), 5.),
            brush,
            1.3 * scale,
            None,
        );
        target.DrawLine(
            Vector2 {
                X: x(76.),
                Y: y(39.),
            },
            Vector2 {
                X: x(76.),
                Y: y(43.),
            },
            brush,
            1.5 * scale,
            None,
        );
        target.DrawText(
            windows::core::w!("单击复制").as_wide(),
            text,
            &area(91., 32., 252., 56.),
            brush,
            D2D1_DRAW_TEXT_OPTIONS_CLIP,
            DWRITE_MEASURING_MODE_NATURAL,
        );
    }
}

fn draw_grid(
    target: &ID2D1RenderTarget,
    brush: &ID2D1SolidColorBrush,
    lens: D2D_RECT_F,
    center: D2D_RECT_F,
    scale: f32,
) {
    let outset = |r: D2D_RECT_F, d: f32| D2D_RECT_F {
        left: r.left - d,
        top: r.top - d,
        right: r.right + d,
        bottom: r.bottom + d,
    };
    let stroke = scale.round().max(1.);
    let snap = |v: f32| (v - stroke / 2.).round() + stroke / 2.;
    unsafe {
        brush.SetColor(&D2D1_COLOR_F {
            a: 0.32,
            ..toolbar::color(122, 122, 126)
        });
        for i in 1..7 {
            let d = i as f32 * (lens.right - lens.left) / 7.;
            let (x, y) = (snap(lens.left + d), snap(lens.top + d));
            target.DrawLine(
                Vector2 { X: x, Y: lens.top },
                Vector2 {
                    X: x,
                    Y: lens.bottom,
                },
                brush,
                stroke,
                None,
            );
            target.DrawLine(
                Vector2 { X: lens.left, Y: y },
                Vector2 {
                    X: lens.right,
                    Y: y,
                },
                brush,
                stroke,
                None,
            );
        }
        // Mask the square bitmap corners with the card color, without allocating a layer.
        brush.SetColor(&PICKER_BG);
        target.DrawRoundedRectangle(
            &D2D1_ROUNDED_RECT {
                rect: outset(lens, 3. * scale),
                radiusX: 8. * scale,
                radiusY: 8. * scale,
            },
            brush,
            6. * scale,
            None,
        );
        // Opposite outlines keep the exact center visible on light and dark samples.
        brush.SetColor(&toolbar::color(255, 255, 255));
        target.DrawRectangle(&outset(center, 1.5 * scale), brush, scale, None);
        brush.SetColor(&toolbar::color(12, 12, 14));
        target.DrawRectangle(&outset(center, 0.5 * scale), brush, scale, None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::Monitor;

    #[test]
    fn shift_cycles_four_formats_from_hex() {
        let mut current = ColorFormat::default();
        assert_eq!(current, ColorFormat::Hex);
        for format in [
            ColorFormat::Hex,
            ColorFormat::Rgb,
            ColorFormat::Rgba,
            ColorFormat::Hsl,
        ] {
            assert_eq!(current, format);
            current = current.next();
        }
        assert_eq!(current, ColorFormat::Hex);
    }

    #[test]
    fn picker_follows_pointer_and_stays_in_the_monitor_work_area() {
        let bounds = RECT {
            left: -900,
            top: -600,
            right: 0,
            bottom: 0,
        };
        let work = RECT {
            bottom: -40,
            ..bounds
        };
        for dpi in [96, 120, 144, 192] {
            let regions = RegionSnapshot::for_monitors(bounds, &[Monitor { bounds, work, dpi }]);
            for point in [POINT::default(), POINT { x: 899, y: 599 }] {
                let panel = Panel::new(&regions, Mode::Picker, Some(point)).unwrap();
                assert_eq!(panel.dpi, dpi);
                assert_eq!(panel.point, point);
                assert!(panel.rect.left >= 0 && panel.rect.top >= 0);
                assert!(panel.rect.right <= 900 && panel.rect.bottom <= 560);
                assert!(!toolbar::contains(panel.rect, point));
            }
        }
    }

    #[test]
    fn samples_physical_pixels_and_converts_colors() {
        let mut frame = Frame {
            bounds: RECT {
                left: -1,
                top: 0,
                right: 0,
                bottom: 1,
            },
            width: 1,
            height: 1,
            pixels: vec![0, 0, 255, 255],
        };
        assert_eq!(
            sample(&frame, POINT::default(), ColorFormat::Hex).as_deref(),
            Some("#FF0000")
        );
        assert_eq!(
            sample(&frame, POINT::default(), ColorFormat::Rgb).as_deref(),
            Some("RGB(255, 0, 0)")
        );
        assert_eq!(
            sample(&frame, POINT::default(), ColorFormat::Hsl).as_deref(),
            Some("HSL(0°, 100%, 50%)")
        );
        assert_eq!(
            sample(&frame, POINT::default(), ColorFormat::Rgba).as_deref(),
            Some("RGBA(255, 0, 0, 1)")
        );
        frame.pixels[3] = 128;
        assert_eq!(
            sample(&frame, POINT::default(), ColorFormat::Rgba).as_deref(),
            Some("RGBA(255, 0, 0, 0.502)")
        );
        assert_eq!(
            sample(&frame, POINT { x: -1, y: 0 }, ColorFormat::Hex),
            None
        );
    }
}
