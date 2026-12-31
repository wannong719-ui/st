use std::time::{Duration, Instant};
use windows::{
    Win32::{
        Foundation::{E_FAIL, E_NOINTERFACE, HMODULE, POINT, RECT},
        Graphics::{
            Direct3D::D3D_DRIVER_TYPE_UNKNOWN,
            Direct3D11::*,
            Dxgi::{Common::*, *},
            Gdi::{
                GetMonitorInfoW, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
            },
        },
        UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
    },
    core::{Error, Interface, Result},
};

mod gdi;
pub(crate) mod watch;
pub(crate) use watch::stage;

#[derive(Clone)]
pub struct Frame {
    pub bounds: RECT,
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

#[derive(Clone, Copy, Debug)]
pub struct Monitor {
    pub bounds: RECT,
    pub work: RECT,
    pub dpi: u32,
}

pub struct Desktop {
    pub frame: Frame,
    pub monitors: Vec<Monitor>,
}

// Check devices out exclusively. An immediate context must not be used by
// two capture threads at once. Duplication sessions and pixels are short-lived.
struct Device {
    adapter: (i32, u32),
    gpu: ID3D11Device,
    context: ID3D11DeviceContext,
}

impl Device {
    fn checkout(idle: &mut Vec<Device>, adapter: &IDXGIAdapter1) -> Result<Self> {
        let luid = unsafe { adapter.GetDesc1()? }.AdapterLuid;
        let key = (luid.HighPart, luid.LowPart);
        if let Some(i) = idle
            .iter()
            .position(|d| d.adapter == key && unsafe { d.gpu.GetDeviceRemovedReason() }.is_ok())
        {
            return Ok(idle.swap_remove(i));
        }
        let (gpu, context) = create_device(adapter)?;
        Ok(Device {
            adapter: key,
            gpu,
            context,
        })
    }
}

static DEVICES: std::sync::Mutex<Vec<Device>> = std::sync::Mutex::new(Vec::new());

pub fn clear_devices() {
    let old = std::mem::take(&mut *DEVICES.lock().unwrap());
    drop(old);
}

pub fn capture_desktop(only_monitor_at: Option<POINT>) -> Result<Desktop> {
    capture_with(
        || capture_once(only_monitor_at),
        || gdi::capture(only_monitor_at),
    )
}

fn capture_with(
    mut dxgi: impl FnMut() -> Result<Desktop>,
    compatibility: impl FnOnce() -> Result<Desktop>,
) -> Result<Desktop> {
    let mut result = dxgi();
    if matches!(&result, Err(error) if matches!(
        error.code(), DXGI_ERROR_ACCESS_LOST | DXGI_ERROR_DEVICE_REMOVED | DXGI_ERROR_DEVICE_RESET
    )) {
        result = dxgi();
    }
    // Limit fallback to missing capabilities, never permission or session errors.
    match result {
        Err(error) if matches!(error.code(), DXGI_ERROR_UNSUPPORTED | E_NOINTERFACE) => {
            compatibility().map_err(|failure| {
                Error::new(
                    failure.code(),
                    format!(
                        "当前显示环境不支持 DXGI 截图，兼容截图也未成功。{}",
                        failure.message()
                    ),
                )
            })
        }
        other => other,
    }
}

fn capture_once(only_monitor_at: Option<POINT>) -> Result<Desktop> {
    stage("枚举显示器")?;
    let mut devices = Vec::new();
    let (monitors, captures) = desktop_outputs(only_monitor_at, &mut devices)?;
    if captures.is_empty() {
        // Some display drivers expose a Windows desktop but no DXGI output.
        return Err(Error::new(
            DXGI_ERROR_UNSUPPORTED,
            "没有可用的 DXGI 显示输出",
        ));
    }
    // Sessions are opened together so every display can begin producing frames.
    let mut frame = desktop_canvas(&monitors)?;
    let deadline = Instant::now() + Duration::from_millis(1500);
    for output in &captures {
        output.next(deadline, &mut frame)?;
    }
    drop(captures);
    stage("回收图形设备")?;
    // On any failure the next attempt starts with a fresh device.
    let old = std::mem::replace(&mut *DEVICES.lock().unwrap(), devices);
    drop(old);
    Ok(Desktop { frame, monitors })
}

pub struct OutputCapture {
    duplication: IDXGIOutputDuplication,
    context: ID3D11DeviceContext,
    device: ID3D11Device,
    pub bounds: RECT,
    rotation: DXGI_MODE_ROTATION,
}

impl OutputCapture {
    fn next(&self, deadline: Instant, desktop: &mut Frame) -> Result<()> {
        capture_output(
            &self.duplication,
            &self.device,
            &self.context,
            self.bounds,
            self.rotation,
            deadline,
            desktop,
        )
    }
}

fn desktop_outputs(
    only_monitor_at: Option<POINT>,
    devices: &mut Vec<Device>,
) -> Result<(Vec<Monitor>, Vec<OutputCapture>)> {
    let mut idle = std::mem::take(&mut *DEVICES.lock().unwrap());
    // Duplication objects must use the D3D11 device on the owning adapter.
    unsafe {
        let selected =
            only_monitor_at.map(|point| MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST));
        let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
        let mut monitors = Vec::new();
        let mut captures = Vec::new();
        for adapter_index in 0.. {
            let adapter = match factory.EnumAdapters1(adapter_index) {
                Ok(adapter) => adapter,
                Err(error) if error.code() == DXGI_ERROR_NOT_FOUND => break,
                Err(error) => return Err(error),
            };
            let mut device = None;
            for output_index in 0.. {
                let output = match adapter.EnumOutputs(output_index) {
                    Ok(output) => output,
                    Err(error) if error.code() == DXGI_ERROR_NOT_FOUND => break,
                    Err(error) => return Err(error),
                };
                let desc = output.GetDesc()?;
                let bounds = desc.DesktopCoordinates;
                if !desc.AttachedToDesktop.as_bool()
                    || selected.is_some_and(|monitor| monitor != desc.Monitor)
                    || bounds.right <= bounds.left
                    || bounds.bottom <= bounds.top
                    || monitors
                        .iter()
                        .any(|monitor: &Monitor| monitor.bounds == bounds)
                {
                    continue;
                }

                if device.is_none() {
                    device = Some(Device::checkout(&mut idle, &adapter)?);
                }
                let current = device.as_ref().unwrap();
                stage("创建桌面复制会话")?;
                let duplication = output
                    .cast::<IDXGIOutput1>()?
                    .DuplicateOutput(&current.gpu)
                    .map_err(|error| {
                        let name = String::from_utf16_lossy(&desc.DeviceName);
                        Error::new(
                            error.code(),
                            format!(
                                "无法捕获显示器 {} ({}, {}): {}",
                                name.trim_end_matches('\0'),
                                bounds.left,
                                bounds.top,
                                error
                            ),
                        )
                    })?;
                monitors.push(monitor_geometry(desc.Monitor, bounds));
                captures.push(OutputCapture {
                    duplication,
                    context: current.context.clone(),
                    device: current.gpu.clone(),
                    bounds,
                    rotation: desc.Rotation,
                });
            }
            if let Some(device) = device {
                devices.push(device);
            }
        }

        Ok((monitors, captures))
    }
}

pub fn monitor_geometry(handle: HMONITOR, bounds: RECT) -> Monitor {
    unsafe {
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let work = if GetMonitorInfoW(handle, &mut info).as_bool() {
            info.rcWork
        } else {
            bounds
        };
        geometry(handle, bounds, work)
    }
}

fn geometry(handle: HMONITOR, bounds: RECT, work: RECT) -> Monitor {
    unsafe {
        let mut dpi = 96;
        let mut vertical = 96;
        let _ = GetDpiForMonitor(handle, MDT_EFFECTIVE_DPI, &mut dpi, &mut vertical);
        Monitor {
            bounds,
            work,
            dpi: dpi.max(1),
        }
    }
}

fn create_device(adapter: &IDXGIAdapter1) -> Result<(ID3D11Device, ID3D11DeviceContext)> {
    let mut device = None;
    let mut context = None;
    unsafe {
        D3D11CreateDevice(
            adapter,
            D3D_DRIVER_TYPE_UNKNOWN,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )?;
    }
    Ok((
        device.ok_or_else(|| Error::new(E_FAIL, "D3D11 device unavailable"))?,
        context.ok_or_else(|| Error::new(E_FAIL, "D3D11 context unavailable"))?,
    ))
}

fn capture_output(
    duplication: &IDXGIOutputDuplication,
    device: &ID3D11Device,
    context: &ID3D11DeviceContext,
    bounds: RECT,
    rotation: DXGI_MODE_ROTATION,
    deadline: Instant,
    desktop: &mut Frame,
) -> Result<()> {
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let mut frame_info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut resource = None;
        unsafe {
            stage("等待桌面帧")?;
            duplication.AcquireNextFrame(
                remaining.as_millis() as u32,
                &mut frame_info,
                &mut resource,
            )?;
            // DXGI can first deliver a pointer-only update with no desktop image.
            if frame_info.LastPresentTime == 0 {
                duplication.ReleaseFrame()?;
                if remaining.is_zero() {
                    return Err(Error::new(
                        DXGI_ERROR_WAIT_TIMEOUT,
                        "No desktop image was presented",
                    ));
                }
                continue;
            }

            let copied = resource
                .ok_or_else(|| Error::new(E_FAIL, "DXGI returned an empty frame"))
                .and_then(|resource| {
                    let texture: ID3D11Texture2D = resource.cast()?;
                    read_texture(device, context, &texture, bounds, rotation, desktop)
                });
            let released = duplication.ReleaseFrame();
            copied?;
            return released;
        }
    }
}

fn read_texture(
    device: &ID3D11Device,
    context: &ID3D11DeviceContext,
    source: &ID3D11Texture2D,
    bounds: RECT,
    rotation: DXGI_MODE_ROTATION,
    desktop: &mut Frame,
) -> Result<()> {
    unsafe {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        source.GetDesc(&mut desc);
        let (width, height) = (desc.Width, desc.Height);
        let rotation = if rotation == DXGI_MODE_ROTATION_UNSPECIFIED {
            DXGI_MODE_ROTATION_IDENTITY
        } else {
            rotation
        };
        let (out_width, out_height) = if matches!(
            rotation,
            DXGI_MODE_ROTATION_ROTATE90 | DXGI_MODE_ROTATION_ROTATE270
        ) {
            (height, width)
        } else {
            (width, height)
        };
        if desc.Format != DXGI_FORMAT_B8G8R8A8_UNORM
            || out_width != (bounds.right - bounds.left) as u32
            || out_height != (bounds.bottom - bounds.top) as u32
        {
            return Err(Error::new(
                E_FAIL,
                "Unexpected desktop image format or dimensions",
            ));
        }

        desc.Usage = D3D11_USAGE_STAGING;
        desc.BindFlags = 0;
        desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        desc.MiscFlags = 0;
        let mut staging = None;
        stage("分配读回纹理")?;
        device.CreateTexture2D(&desc, None, Some(&mut staging))?;
        let staging = staging.ok_or_else(|| Error::new(E_FAIL, "Cannot create staging texture"))?;
        context.CopyResource(&staging, source);

        let dest_stride = desktop.width as usize * 4;
        let offset = desktop_offset(desktop, bounds);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        stage("显卡读回")?;
        context.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
        let stride = mapped.RowPitch as usize;
        let source = std::slice::from_raw_parts(
            mapped.pData.cast::<u8>(),
            stride * (height as usize - 1) + width as usize * 4,
        );
        copy_rotated(
            source,
            stride,
            width as usize,
            height as usize,
            rotation,
            &mut desktop.pixels[offset..],
            dest_stride,
        );
        context.Unmap(&staging, 0);
        Ok(())
    }
}

fn copy_rotated(
    source: &[u8],
    stride: usize,
    width: usize,
    height: usize,
    rotation: DXGI_MODE_ROTATION,
    destination: &mut [u8],
    dest_stride: usize,
) {
    if rotation == DXGI_MODE_ROTATION_IDENTITY {
        for y in 0..height {
            let row = &mut destination[y * dest_stride..][..width * 4];
            let input = &source[y * stride..][..width * 4];
            // Copy contiguous bytes first, then normalize alpha while the
            // same row is still hot. This also works with padded source rows.
            row.copy_from_slice(input);
            for pixel in row.as_chunks_mut::<4>().0 {
                pixel[3] = 255;
            }
        }
        return;
    }

    for y in 0..height {
        for x in 0..width {
            let (dx, dy) = match rotation {
                DXGI_MODE_ROTATION_ROTATE90 => (height - y - 1, x),
                DXGI_MODE_ROTATION_ROTATE180 => (width - x - 1, height - y - 1),
                _ => (y, width - x - 1),
            };
            let index = dy * dest_stride + dx * 4;
            let offset = y * stride + x * 4;
            destination[index..index + 3].copy_from_slice(&source[offset..offset + 3]);
            destination[index + 3] = 255;
        }
    }
}

fn new_pixels(width: u32, height: u32) -> Result<Vec<u8>> {
    let length = (u64::from(width) * u64::from(height)).saturating_mul(4);
    if width == 0 || height == 0 || width > 16384 || height > 16384 || length > 256 * 1024 * 1024 {
        return Err(Error::new(E_FAIL, "虚拟桌面尺寸超出可捕获范围"));
    }
    Ok(vec![0; length as usize])
}

// Validate the combined size before reading any monitor. DXGI writes
// directly into its rectangle, including when a display is rotated.
fn desktop_offset(desktop: &Frame, b: RECT) -> usize {
    ((b.top - desktop.bounds.top) as usize * desktop.width as usize
        + (b.left - desktop.bounds.left) as usize)
        * 4
}

// Skip touching the entire output before readback on a contiguous desktop.
// Equal total area alone is not enough when monitor rectangles overlap.
fn covers_desktop(monitors: &[Monitor], width: u32, height: u32) -> bool {
    let mut area = 0u64;
    for (i, monitor) in monitors.iter().enumerate() {
        let a = monitor.bounds;
        if monitors[..i].iter().any(|other| {
            let b = other.bounds;
            a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom
        }) {
            return false;
        }
        area += u64::from(a.right.abs_diff(a.left)) * u64::from(a.bottom.abs_diff(a.top));
    }
    area == u64::from(width) * u64::from(height)
}

fn desktop_canvas(monitors: &[Monitor]) -> Result<Frame> {
    let bounds = monitors
        .iter()
        .map(|m| m.bounds)
        .reduce(|a, b| RECT {
            left: a.left.min(b.left),
            top: a.top.min(b.top),
            right: a.right.max(b.right),
            bottom: a.bottom.max(b.bottom),
        })
        .ok_or_else(|| Error::new(E_FAIL, "没有可捕获的显示器"))?;
    let width = bounds.right.abs_diff(bounds.left);
    let height = bounds.bottom.abs_diff(bounds.top);
    let mut pixels = new_pixels(width, height)?;
    if monitors.len() > 1 && !covers_desktop(monitors, width, height) {
        // Uncovered gaps between offset monitors must be opaque black.
        for pixel in pixels.as_chunks_mut::<4>().0 {
            pixel[3] = 255;
        }
    }
    Ok(Frame {
        bounds,
        width,
        height,
        pixels,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires a Windows D3D11 adapter, no desktop capture"]
    fn device_cache_reuses_only_matching_adapters() -> Result<()> {
        let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1()? };
        let adapter = unsafe { factory.EnumAdapters1(0)? };
        let mut idle = Vec::new();
        let start = Instant::now();
        let device = Device::checkout(&mut idle, &adapter)?;
        let cold = start.elapsed();
        let original = device.gpu.clone();
        idle.push(device);
        let start = Instant::now();
        let mut reused = Device::checkout(&mut idle, &adapter)?;
        eprintln!("device cold {cold:?}, cached {:?}", start.elapsed());
        assert_eq!(reused.gpu, original);
        assert!(idle.is_empty());
        reused.adapter.1 ^= 1;
        idle.push(reused);
        let fresh = Device::checkout(&mut idle, &adapter)?;
        assert_ne!(fresh.gpu, original);
        Ok(())
    }

    fn sample() -> Result<Desktop> {
        Ok(Desktop {
            monitors: vec![],
            frame: Frame {
                bounds: RECT {
                    left: 0,
                    top: 0,
                    right: 1,
                    bottom: 1,
                },
                width: 1,
                height: 1,
                pixels: vec![4, 5, 6, 255],
            },
        })
    }

    #[test]
    fn fallback_only_handles_missing_dxgi_support() -> Result<()> {
        use windows::Win32::Foundation::E_ACCESSDENIED;
        capture_with(sample, || panic!("healthy DXGI must not use GDI"))?;
        for code in [DXGI_ERROR_UNSUPPORTED, E_NOINTERFACE] {
            let mut attempts = 0;
            let desktop = capture_with(
                || {
                    attempts += 1;
                    Err(Error::new(code, "unsupported"))
                },
                sample,
            )?;
            assert_eq!(attempts, 1);
            assert_eq!(desktop.frame.pixels, [4, 5, 6, 255]);
        }
        for code in [
            E_ACCESSDENIED,
            DXGI_ERROR_SESSION_DISCONNECTED,
            DXGI_ERROR_WAIT_TIMEOUT,
            E_FAIL,
        ] {
            let result = capture_with(
                || Err(Error::new(code, "failed")),
                || panic!("unexpected fallback"),
            );
            assert_eq!(result.err().unwrap().code(), code);
        }
        let error = capture_with(
            || Err(Error::from_hresult(DXGI_ERROR_UNSUPPORTED)),
            || Err(Error::from_hresult(E_ACCESSDENIED)),
        )
        .err()
        .unwrap();
        assert_eq!(error.code(), E_ACCESSDENIED);
        assert!(error.message().contains("兼容截图"));
        Ok(())
    }

    #[test]
    fn retries_device_loss_once_before_selecting_a_backend() -> Result<()> {
        for code in [
            DXGI_ERROR_ACCESS_LOST,
            DXGI_ERROR_DEVICE_REMOVED,
            DXGI_ERROR_DEVICE_RESET,
        ] {
            let mut attempts = 0;
            capture_with(
                || {
                    attempts += 1;
                    if attempts == 1 {
                        Err(Error::from_hresult(code))
                    } else {
                        sample()
                    }
                },
                || panic!("device recovered"),
            )?;
            assert_eq!(attempts, 2);
        }
        let mut attempts = 0;
        capture_with(
            || {
                attempts += 1;
                Err(Error::from_hresult(if attempts == 1 {
                    DXGI_ERROR_DEVICE_RESET
                } else {
                    DXGI_ERROR_UNSUPPORTED
                }))
            },
            sample,
        )?;
        assert_eq!(attempts, 2);
        Ok(())
    }

    #[test]
    fn composes_negative_and_offset_monitors_without_shifting_pixels() -> Result<()> {
        let frames = vec![
            Frame {
                bounds: RECT {
                    left: -2,
                    top: 1,
                    right: 0,
                    bottom: 2,
                },
                width: 2,
                height: 1,
                pixels: [11, 22, 33, 255].repeat(2),
            },
            Frame {
                bounds: RECT {
                    left: 0,
                    top: 0,
                    right: 2,
                    bottom: 2,
                },
                width: 2,
                height: 2,
                pixels: [44, 55, 66, 255].repeat(4),
            },
        ];
        let monitors = frames
            .iter()
            .map(|f| Monitor {
                bounds: f.bounds,
                work: f.bounds,
                dpi: 96,
            })
            .collect::<Vec<_>>();
        let mut desktop = desktop_canvas(&monitors)?;
        for frame in frames {
            let offset = desktop_offset(&desktop, frame.bounds);
            copy_rotated(
                &frame.pixels,
                frame.width as usize * 4,
                frame.width as usize,
                frame.height as usize,
                DXGI_MODE_ROTATION_IDENTITY,
                &mut desktop.pixels[offset..],
                desktop.width as usize * 4,
            );
        }
        assert_eq!(
            desktop.bounds,
            RECT {
                left: -2,
                top: 0,
                right: 2,
                bottom: 2
            }
        );
        let pixels = desktop.pixels.as_chunks::<4>().0;
        assert_eq!(pixels[0], [0, 0, 0, 255]);
        assert_eq!(pixels[4], [11, 22, 33, 255]);
        assert_eq!(pixels[6], [44, 55, 66, 255]);
        Ok(())
    }

    #[test]
    fn overlapping_outputs_do_not_mask_gaps_when_area_matches() -> Result<()> {
        let monitor = |left, top, right, bottom| Monitor {
            bounds: RECT {
                left,
                top,
                right,
                bottom,
            },
            work: RECT::default(),
            dpi: 96,
        };
        let aligned = [monitor(-2, 0, 0, 2), monitor(0, 0, 2, 2)];
        assert!(covers_desktop(&aligned, 4, 2));
        let overlap = [monitor(0, 0, 3, 2), monitor(2, 1, 4, 2)];
        assert!(!covers_desktop(&overlap, 4, 2));
        let canvas = desktop_canvas(&overlap)?;
        assert_eq!(canvas.pixels[15], 255);
        Ok(())
    }

    #[test]
    fn rejects_oversized_virtual_desktop_before_readback() {
        let r = RECT {
            left: i32::MIN,
            right: i32::MAX,
            top: 0,
            bottom: 10,
        };
        assert!(
            desktop_canvas(&[Monitor {
                bounds: r,
                work: r,
                dpi: 96
            }])
            .is_err()
        );
    }

    #[test]
    fn rotates_pixels_with_their_row_pitch() {
        let raw = [
            1, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 3, 0, 0, 0, 4, 0, 0, 0, 0, 0, 0, 0, 5, 0, 0, 0, 6,
            0, 0, 0,
        ];
        for (rotation, expected) in [
            (DXGI_MODE_ROTATION_ROTATE90, [5, 3, 1, 6, 4, 2]),
            (DXGI_MODE_ROTATION_ROTATE180, [6, 5, 4, 3, 2, 1]),
            (DXGI_MODE_ROTATION_ROTATE270, [2, 4, 6, 1, 3, 5]),
        ] {
            let mut pixels = [0u8; 24];
            let pitch = if rotation == DXGI_MODE_ROTATION_ROTATE180 {
                8
            } else {
                12
            };
            copy_rotated(&raw, 12, 2, 3, rotation, &mut pixels, pitch);
            let mut padded = [11u8; 40];
            copy_rotated(&raw, 12, 2, 3, rotation, &mut padded, pitch + 4);
            for (row, expected) in pixels.chunks(pitch).enumerate() {
                let start = row * (pitch + 4);
                assert_eq!(&padded[start..start + pitch], expected);
                assert_eq!(&padded[start + pitch..start + pitch + 4], &[11u8; 4]);
            }
            let result: [u8; 6] = std::array::from_fn(|index| {
                let pixel = pixels.as_chunks::<4>().0[index];
                assert_eq!(pixel[3], 255);
                pixel[0]
            });
            assert_eq!(result, expected);
        }
    }
}
