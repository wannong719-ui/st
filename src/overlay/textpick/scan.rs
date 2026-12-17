use super::*;
use windows_numerics::Vector2;

fn trail(target: &ID2D1RenderTarget) -> Result<ID2D1LinearGradientBrush> {
    let stops = [(0., 0.), (0.65, 0.08), (0.93, 0.22), (1., 0.42)].map(|(position, a)| {
        D2D1_GRADIENT_STOP {
            position,
            color: D2D1_COLOR_F {
                a,
                ..toolbar::color(0, 220, 153)
            },
        }
    });
    unsafe {
        let stops =
            target.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)?;
        target.CreateLinearGradientBrush(
            &D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                startPoint: Vector2::default(),
                endPoint: Vector2 { X: 0., Y: 1. },
            },
            None,
            &stops,
        )
    }
}

impl Pick {
    pub(super) fn draw_boundary(&self, renderer: &Renderer, scale: f32, now: Instant) {
        let target = &renderer.target;
        let area = toolbar::rect_f(self.area);
        let height = area.bottom - area.top;
        let stroke = (2. * scale).round().min(height).min(area.right - area.left);
        let inset = stroke * 0.5;
        // Keep the entire stroke visible even when the selection fills the monitor.
        let outline = D2D_RECT_F {
            left: area.left + inset,
            top: area.top + inset,
            right: area.right - inset,
            bottom: area.bottom - inset,
        };
        unsafe {
            target.DrawRectangle(&outline, &renderer.border, stroke, None);
        }
        let Some(started) = self.scanning_since else {
            return;
        };
        if height <= 3. * stroke || area.right - area.left <= 2. * stroke {
            return;
        }

        // One downward pass per second, independent of the timer's actual cadence.
        let phase = now.saturating_duration_since(started).as_secs_f32().fract();
        let y = area.top + stroke + (height - 3. * stroke) * phase;
        let tail = (height * 0.24).min(88. * scale);
        let line = D2D_RECT_F {
            left: area.left + stroke,
            right: area.right - stroke,
            top: y,
            bottom: y + stroke,
        };
        unsafe {
            if let Some(brush) = renderer.scan_gradient.get_or_init(|| trail(target).ok()) {
                brush.SetStartPoint(Vector2 { X: 0., Y: y - tail });
                brush.SetEndPoint(Vector2 { X: 0., Y: y });
                target.FillRectangle(
                    &D2D_RECT_F {
                        top: (y - tail).max(area.top + stroke),
                        bottom: y,
                        ..line
                    },
                    brush,
                );
            }
            renderer.chrome.SetColor(&toolbar::color(0, 209, 141));
            target.FillRectangle(&line, &renderer.chrome);
        }
    }
}
