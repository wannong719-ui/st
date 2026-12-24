//! Anti-aliased fills and focus rings for controls painted on GDI contexts.
use crate::{
    pin::Surface,
    toolbar::{color, round_fill},
};
use std::cell::RefCell;
use windows::{
    Win32::{
        Foundation::{RECT, SIZE},
        Graphics::{
            Direct2D::{Common::*, *},
            Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
            Gdi::{AC_SRC_ALPHA, AC_SRC_OVER, AlphaBlend, BLENDFUNCTION, HDC, RectVisible},
        },
    },
    core::{Error, Result},
};

// Drawing on a transparent scratch surface keeps the existing background
// under the four corners, including nested borders and highlighted menu rows.
struct Painter {
    target: ID2D1DCRenderTarget,
    brush: ID2D1SolidColorBrush,
    surface: Surface,
    size: SIZE,
}

impl Painter {
    fn new(size: SIZE) -> Result<Self> {
        unsafe {
            let factory: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let target = factory.CreateDCRenderTarget(&D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.,
                dpiY: 96.,
                ..Default::default()
            })?;
            let brush = target.CreateSolidColorBrush(&D2D1_COLOR_F::default(), None)?;
            Ok(Self {
                target,
                brush,
                surface: Surface::new(size)?,
                size,
            })
        }
    }

    fn draw(&mut self, dc: HDC, r: RECT, radius: i32, rgb: u32, stroke: i32) -> Result<()> {
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        if w > self.size.cx || h > self.size.cy {
            let size = SIZE {
                cx: w.max(self.size.cx),
                cy: h.max(self.size.cy),
            };
            self.surface = Surface::new(size)?;
            self.size = size;
        }
        let ink = color((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8);
        let inset = stroke as f32 / 2.;
        let rect = D2D_RECT_F {
            left: inset,
            top: inset,
            right: w as f32 - inset,
            bottom: h as f32 - inset,
        };
        let radius = (radius as f32).min(w.min(h) as f32 / 2.) - inset;
        unsafe {
            self.target.BindDC(
                self.surface.dc,
                &RECT {
                    right: w,
                    bottom: h,
                    ..Default::default()
                },
            )?;
            self.target.BeginDraw();
            self.target.Clear(Some(&D2D1_COLOR_F::default()));
            if stroke == 0 {
                round_fill(&self.target, &self.brush, rect, radius, ink);
            } else {
                self.brush.SetColor(&ink);
                self.target.DrawRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect,
                        radiusX: radius,
                        radiusY: radius,
                    },
                    &self.brush,
                    stroke as f32,
                    None,
                );
            }
            self.target.EndDraw(None, None)?;
            AlphaBlend(
                dc,
                r.left,
                r.top,
                w,
                h,
                self.surface.dc,
                0,
                0,
                w,
                h,
                BLENDFUNCTION {
                    BlendOp: AC_SRC_OVER as u8,
                    BlendFlags: 0,
                    SourceConstantAlpha: 255,
                    AlphaFormat: AC_SRC_ALPHA as u8,
                },
            )
            .ok()
        }
    }
}

// One reusable target per UI thread. Release it before the UI apartment exits.
thread_local! { static CACHE: RefCell<Option<Painter>> = const { RefCell::new(None) }; }

pub(crate) fn clear_cache() {
    CACHE.take();
}

pub(crate) fn paint(dc: HDC, r: RECT, radius: i32, rgb: u32, stroke: i32) -> Result<()> {
    if r.right <= r.left || r.bottom <= r.top || !unsafe { RectVisible(dc, &r) }.as_bool() {
        return Ok(());
    }
    CACHE.with(|cache| {
        let mut slot = cache.try_borrow_mut().map_err(|_| Error::empty())?;
        if slot.is_none() {
            *slot = Some(Painter::new(SIZE {
                cx: r.right - r.left,
                cy: r.bottom - r.top,
            })?);
        }
        let result = slot.as_mut().unwrap().draw(dc, r, radius, rgb, stroke);
        if result.is_err() {
            *slot = None;
        }
        result
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::popup::{Style, color};
    use windows::Win32::Graphics::Gdi::GetPixel;

    #[test]
    fn button_corners_and_focus_follow_pixel_bounds() -> Result<()> {
        for light in [true, false] {
            for scale in [1., 1.25, 1.5, 1.75, 2.] {
                let style = Style::new(scale, light)?;
                let (w, h) = (style.px(106), style.px(38));
                let surface = Surface::new(SIZE { cx: w, cy: h })?;
                let bounds = RECT {
                    right: w,
                    bottom: h,
                    ..Default::default()
                };
                let pixel = |x, y| unsafe { GetPixel(surface.dc, x, y) };
                let paper = color(style.theme.bg);
                let blue = 0x4057df;
                let c = style.draw(surface.dc);
                for focus in [false, true] {
                    c.button_face(bounds, blue, focus, false);
                    let edge = color(if focus { style.theme.accent } else { blue });
                    assert_eq!(pixel(w / 2, h / 2), color(blue));
                    for y in [0, h - 1] {
                        assert_eq!(pixel(0, y), paper);
                        assert_eq!(pixel(w - 1, y), paper);
                        assert_eq!(pixel(w / 2, y), edge);
                        for left in [true, false] {
                            assert!(
                                (0..style.px(8)).any(|i| {
                                    let p = pixel(if left { i } else { w - 1 - i }, y);
                                    p != paper && p != edge
                                }),
                                "missing antialiasing at {scale}x"
                            );
                        }
                    }
                    assert_eq!(pixel(0, h / 2), edge);
                    assert_eq!(pixel(w - 1, h / 2), edge);
                    if focus {
                        assert_eq!(pixel(w / 2, style.px(2)), paper);
                    }
                }
                // A settings focus ring must preserve the underlying button and its corners.
                paint(surface.dc, bounds, style.px(8), 0x7489ee, style.px(2))?;
                assert_eq!(pixel(w / 2, 0), color(0x7489ee));
                assert_eq!(pixel(w / 2, h / 2), color(blue));
                assert_eq!(pixel(0, 0), paper);
            }
        }
        Ok(())
    }
}
