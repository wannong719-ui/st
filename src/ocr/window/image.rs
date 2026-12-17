use super::*;

#[derive(Default)]
pub(super) struct Zoom {
    custom: Cell<Option<f64>>,
    offset: Cell<POINT>,
    drag: Cell<Option<POINT>>,
}

fn center(r: RECT) -> POINT {
    POINT {
        x: r.left + (r.right - r.left) / 2,
        y: r.top + (r.bottom - r.top) / 2,
    }
}

impl Zoom {
    pub fn fitted(&self) -> bool {
        self.custom.get().is_none()
    }
    pub fn scale(&self, image: &Frame, area: RECT, pad: i32) -> f64 {
        self.custom.get().unwrap_or_else(|| {
            let w = (area.right - area.left - 2 * pad).max(1) as f64;
            let h = (area.bottom - area.top - 2 * pad).max(1) as f64;
            (w / image.width as f64)
                .min(h / image.height as f64)
                .min(1.)
        })
    }

    fn bounds(&self, image: &Frame, area: RECT, pad: i32) -> RECT {
        let scale = self.scale(image, area, pad);
        let w = ((image.width as f64 * scale).round() as i32).max(1);
        let h = ((image.height as f64 * scale).round() as i32).max(1);
        let mid = center(area);
        let pos = self.offset.get();
        let left = mid.x + pos.x - w / 2;
        let top = mid.y + pos.y - h / 2;
        RECT {
            left,
            top,
            right: left + w,
            bottom: top + h,
        }
    }

    pub fn constrain(&self, image: &Frame, area: RECT, pad: i32) {
        let r = self.bounds(image, area, pad);
        let max_x = ((r.right - r.left) - (area.right - area.left)).max(0) / 2;
        let max_y = ((r.bottom - r.top) - (area.bottom - area.top)).max(0) / 2;
        let offset = self.offset.get();
        self.offset.set(POINT {
            x: offset.x.clamp(-max_x, max_x),
            y: offset.y.clamp(-max_y, max_y),
        });
    }

    pub fn change(
        &self,
        image: &Frame,
        area: RECT,
        pad: i32,
        action: usize,
        anchor: Option<POINT>,
    ) {
        let before = self.scale(image, area, pad);
        let mid = center(area);
        let pointer = anchor.unwrap_or(mid);
        let offset = self.offset.get();
        let next = match action {
            SMALLER => Some((before / 1.25).max(before.min(0.02))),
            LARGER => Some((before * 1.25).min(8.)),
            ACTUAL => Some(1.),
            _ => None,
        };
        self.custom.set(next);
        let factor = self.scale(image, area, pad) / before;
        let rescale =
            |origin: i32, p: i32| (p as f64 + (origin - p) as f64 * factor).round() as i32;
        self.offset.set(POINT {
            x: rescale(offset.x, pointer.x - mid.x),
            y: rescale(offset.y, pointer.y - mid.y),
        });
        self.constrain(image, area, pad);
    }

    pub fn begin(&self, p: POINT) {
        self.drag.set(Some(p));
    }
    pub fn end(&self) {
        self.drag.set(None);
    }
    pub fn panning(&self) -> bool {
        self.drag.get().is_some()
    }
    pub fn pan(&self, p: POINT, image: &Frame, area: RECT, pad: i32) {
        if let Some(previous) = self.drag.replace(Some(p)) {
            let o = self.offset.get();
            self.offset.set(POINT {
                x: o.x + p.x - previous.x,
                y: o.y + p.y - previous.y,
            });
            self.constrain(image, area, pad);
        }
    }

    pub fn draw(&self, dc: HDC, image: &Frame, area: RECT, pad: i32, theme: popup::Theme) {
        let r = self.bounds(image, area, pad);
        let (w, h) = (image.width as i32, image.height as i32);
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        unsafe {
            let saved = SaveDC(dc);
            IntersectClipRect(dc, area.left, area.top, area.right, area.bottom);
            let brush = HBRUSH(GetStockObject(DC_BRUSH).0);
            SetDCBrushColor(dc, popup::color(theme.tone(0xeff2f7, 0x181a20)));
            FillRect(dc, &area, brush);
            for (distance, tone) in [
                (3, theme.tone(0xe6eaf1, 0x14151a)),
                (1, theme.tone(0xd5dce7, 0x353842)),
            ] {
                let border = RECT {
                    left: r.left - distance,
                    top: r.top - 1,
                    right: r.right + distance,
                    bottom: r.bottom + distance,
                };
                SetDCBrushColor(dc, popup::color(tone));
                FillRect(dc, &border, brush);
            }
            SetStretchBltMode(dc, HALFTONE);
            let _ = SetBrushOrgEx(dc, 0, 0, None);
            StretchDIBits(
                dc,
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
                0,
                0,
                w,
                h,
                Some(image.pixels.as_ptr().cast()),
                &info,
                DIB_RGB_COLORS,
                SRCCOPY,
            );
            let _ = RestoreDC(dc, saved);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_pan_and_zoom_anchor() {
        let view = Zoom::default();
        let area = RECT {
            left: 0,
            top: 50,
            right: 540,
            bottom: 490,
        };
        let img = Frame {
            width: 1000,
            height: 800,
            bounds: area,
            pixels: vec![],
        };
        assert_eq!(view.scale(&img, area, 20), 0.5);
        view.change(&img, area, 20, ACTUAL, Some(POINT { x: 170, y: 170 }));
        let r = view.bounds(&img, area, 20);
        assert_eq!((r.left, r.top), (-130, -30));
        view.begin(POINT { x: 10, y: 10 });
        view.pan(POINT { x: 900, y: 900 }, &img, area, 20);
        assert_eq!(view.bounds(&img, area, 20).left, 0);
        view.change(&img, area, 20, FIT, None);
        let r = view.bounds(&img, area, 20);
        assert_eq!((r.left, r.top), (20, 70));
    }
}
