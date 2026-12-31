//! Compatibility path for displays without DXGI Desktop Duplication.
//! Enumerate independently so this also works when DXGI exposes no outputs.
use super::{Desktop, Frame, Monitor, desktop_canvas, desktop_offset, geometry, new_pixels};
use windows::{
    Win32::{
        Foundation::{E_FAIL, LPARAM, POINT, RECT},
        Graphics::Gdi::*,
    },
    core::{BOOL, Error, Result},
};

struct Screen(HDC);
impl Drop for Screen {
    fn drop(&mut self) {
        unsafe {
            ReleaseDC(None, self.0);
        }
    }
}

pub(super) fn capture(only_monitor_at: Option<POINT>) -> Result<Desktop> {
    let monitors = displays(only_monitor_at)?;
    let dc = unsafe { GetDC(None) };
    if dc.is_invalid() {
        return Err(Error::new(E_FAIL, "无法访问桌面。"));
    }
    let screen = Screen(dc);
    capture_monitors(screen.0, monitors)
}

fn capture_monitors(source: HDC, monitors: Vec<Monitor>) -> Result<Desktop> {
    let frame = if let [one] = monitors.as_slice() {
        read(source, one.bounds)?
    } else {
        let mut desktop = desktop_canvas(&monitors)?;
        for monitor in &monitors {
            super::stage("兼容模式取帧")?;
            let frame = read(source, monitor.bounds)?;
            let base = desktop_offset(&desktop, monitor.bounds);
            for (y, row) in frame
                .pixels
                .chunks_exact(frame.width as usize * 4)
                .enumerate()
            {
                let offset = base + y * desktop.width as usize * 4;
                desktop.pixels[offset..offset + row.len()].copy_from_slice(row);
            }
        }
        desktop
    };
    Ok(Desktop { frame, monitors })
}

fn displays(only_monitor_at: Option<POINT>) -> Result<Vec<Monitor>> {
    // Win32 calls the callback synchronously on this thread. Copy the monitor
    // handles, then query their current physical coordinates outside the callback.
    unsafe extern "system" fn collect(
        handle: HMONITOR,
        _: HDC,
        _: *mut RECT,
        data: LPARAM,
    ) -> BOOL {
        unsafe {
            (*(data.0 as *mut Vec<HMONITOR>)).push(handle);
        }
        BOOL(1)
    }
    let mut handles: Vec<HMONITOR> = Vec::new();
    unsafe {
        if let Some(point) = only_monitor_at {
            handles.push(MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST));
        } else {
            EnumDisplayMonitors(
                None,
                None,
                Some(collect),
                LPARAM((&raw mut handles) as isize),
            )
            .ok()?;
        }
    }
    let mut monitors: Vec<Monitor> = Vec::new();
    for handle in handles {
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !unsafe { GetMonitorInfoW(handle, &mut info) }.as_bool() {
            return Err(Error::new(E_FAIL, "无法获取显示器信息，请重试。"));
        }
        let bounds = info.rcMonitor;
        if bounds.right > bounds.left
            && bounds.bottom > bounds.top
            && !monitors.iter().any(|m| m.bounds == bounds)
        {
            monitors.push(geometry(handle, bounds, info.rcWork));
        }
    }
    if monitors.is_empty() {
        return Err(Error::new(E_FAIL, "没有可捕获的显示器。"));
    }
    Ok(monitors)
}

// A desktop DC already uses the displayed orientation. Negative source
// coordinates are valid on monitors to the left or above the primary display.
fn read(source: HDC, bounds: RECT) -> Result<Frame> {
    let width = bounds.right - bounds.left;
    let height = bounds.bottom - bounds.top;
    let mut pixels = new_pixels(width as u32, height as u32)?;
    unsafe {
        let dc = CreateCompatibleDC(Some(source));
        if dc.is_invalid() {
            return Err(Error::from_thread());
        }
        let bitmap = CreateCompatibleBitmap(source, width, height);
        if bitmap.is_invalid() {
            let error = Error::from_thread();
            let _ = DeleteDC(dc);
            return Err(error);
        }
        let copied = (|| -> Result<()> {
            let previous = SelectObject(dc, bitmap.into());
            if previous.is_invalid() {
                return Err(Error::from_thread());
            }
            let result = BitBlt(
                dc,
                0,
                0,
                width,
                height,
                Some(source),
                bounds.left,
                bounds.top,
                SRCCOPY | CAPTUREBLT,
            );
            // GetDIBits requires a bitmap that isn't selected into a DC.
            if SelectObject(dc, previous).is_invalid() {
                return Err(Error::from_thread());
            }
            result?;
            let mut info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width,
                    biHeight: -height,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            // A 32-bit top-down DIB has exactly width * 4 bytes per scanline.
            let lines = GetDIBits(
                dc,
                bitmap,
                0,
                height as u32,
                Some(pixels.as_mut_ptr().cast()),
                &mut info,
                DIB_RGB_COLORS,
            );
            if lines != height {
                return Err(Error::new(E_FAIL, "未能读取完整的显示器画面。"));
            }
            Ok(())
        })();
        let _ = DeleteDC(dc);
        let _ = DeleteObject(bitmap.into());
        copied?;
    }
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel[3] = 255;
    }
    Ok(Frame {
        bounds,
        width: width as u32,
        height: height as u32,
        pixels,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::{COLORREF, SIZE};

    #[test]
    fn blits_top_down_bgra_with_a_source_offset() -> Result<()> {
        let surface = crate::pin::Surface::new(SIZE { cx: 5, cy: 4 })?;
        unsafe {
            for y in 0..2 {
                for x in 0..3 {
                    SetPixelV(
                        surface.dc,
                        x + 1,
                        y + 1,
                        COLORREF(0x112230 + (y * 3 + x) as u32),
                    )
                    .ok()?;
                }
            }
        }
        let bounds = RECT {
            left: 1,
            top: 1,
            right: 4,
            bottom: 3,
        };
        let frame = read(surface.dc, bounds)?;
        assert_eq!(frame.bounds, bounds);
        assert_eq!((frame.width, frame.height), (3, 2));
        for (index, pixel) in frame.pixels.as_chunks::<4>().0.iter().enumerate() {
            assert_eq!(*pixel, [0x11, 0x22, 0x30 + index as u8, 255]);
        }
        Ok(())
    }

    #[test]
    fn mixed_dpi_desktop_keeps_physical_coordinates() -> Result<()> {
        // Model a 150% secondary monitor above and left of the primary.
        let surface = crate::pin::Surface::new(SIZE { cx: 12, cy: 10 })?;
        unsafe {
            SetPixelV(surface.dc, 0, 0, COLORREF(0x0201ff)).ok()?;
            SetPixelV(surface.dc, 4, 2, COLORREF(0x04ff03)).ok()?;
            SetViewportOrgEx(surface.dc, 4, 2, None).ok()?;
        }
        let left = RECT {
            left: -4,
            top: -2,
            right: 0,
            bottom: 6,
        };
        let primary = RECT {
            left: 0,
            top: 0,
            right: 8,
            bottom: 8,
        };
        let monitors = vec![
            Monitor {
                bounds: left,
                work: left,
                dpi: 144,
            },
            Monitor {
                bounds: primary,
                work: primary,
                dpi: 96,
            },
        ];
        let desktop = capture_monitors(surface.dc, monitors)?;
        let frame = desktop.frame;
        assert_eq!((frame.width, frame.height), (12, 10));
        let pixels = frame.pixels.as_chunks::<4>().0;
        assert_eq!(pixels[0], [2, 1, 255, 255]);
        assert_eq!(pixels[4], [0, 0, 0, 255]); // gap above primary
        assert_eq!(pixels[2 * 12 + 4], [4, 255, 3, 255]);
        let regions = crate::RegionSnapshot::for_monitors(frame.bounds, &desktop.monitors);
        let at = |x, y| {
            regions.monitor_for(RECT {
                left: x,
                top: y,
                right: x + 1,
                bottom: y + 1,
            })
        };
        assert_eq!(at(0, 0).dpi, 144);
        assert_eq!(at(4, 2).dpi, 96);
        Ok(())
    }

    #[test]
    #[ignore = "requires an interactive desktop, processes pixels in memory only"]
    fn unsupported_dxgi_captures_the_desktop_and_each_monitor() -> Result<()> {
        use windows::Win32::{Graphics::Dxgi::DXGI_ERROR_UNSUPPORTED, UI::HiDpi::*};
        let old =
            unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        assert!(!old.is_invalid());
        let take = |point| {
            super::super::capture_with(
                || Err(Error::from_hresult(DXGI_ERROR_UNSUPPORTED)),
                || capture(point),
            )
        };
        let desktop = take(None)?;
        assert!(!desktop.monitors.is_empty());
        for monitor in &desktop.monitors {
            let r = monitor.bounds;
            let single = take(Some(POINT {
                x: r.left,
                y: r.top,
            }))?;
            assert_eq!(single.monitors.len(), 1);
            assert_eq!(single.monitors[0].dpi, monitor.dpi);
            assert_eq!(single.monitors[0].work, monitor.work);
            assert_eq!(single.frame.bounds, r);
            assert_eq!(single.frame.width as i32, r.right - r.left);
            assert_eq!(single.frame.height as i32, r.bottom - r.top);
            assert!(
                single
                    .frame
                    .pixels
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .all(|p| p[3] == 255)
            );
        }
        let frame = desktop.frame;
        assert_eq!(
            frame.pixels.len(),
            frame.width as usize * frame.height as usize * 4
        );
        assert!(
            frame
                .pixels
                .as_chunks::<4>()
                .0
                .iter()
                .any(|p| p[..3] != [0; 3])
        );
        println!(
            "GDI capture verified on {} monitor(s), {}x{}",
            desktop.monitors.len(),
            frame.width,
            frame.height
        );
        #[cfg(debug_assertions)]
        {
            let regions = crate::RegionSnapshot::collect(frame.bounds, &desktop.monitors);
            let module = unsafe { windows::Win32::System::LibraryLoader::GetModuleHandleW(None)? };
            crate::Overlay::check_render(
                windows::Win32::Foundation::HINSTANCE(module.0),
                frame,
                regions,
            )?;
        }
        unsafe {
            let _ = SetThreadDpiAwarenessContext(old);
        }
        Ok(())
    }
}
