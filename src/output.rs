use crate::{
    annotation::{Mark, MarkResources, draw_marks},
    capture::Frame,
    toolbar::rect_f,
};
use std::{
    ffi::OsString,
    fs,
    io::{self, Write},
    os::windows::ffi::OsStringExt,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};
use windows::{
    Win32::{
        Foundation::{E_FAIL, HWND, POINT, RECT},
        Graphics::{
            Direct2D::{Common::*, *},
            Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
            Imaging::*,
        },
        System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance},
        UI::Controls::Dialogs::*,
    },
    core::{Error, PCWSTR, PWSTR, Result, w},
};

fn image_limits() -> image::Limits {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(16384);
    limits.max_image_height = Some(16384);
    limits.max_alloc = Some(256 * 1024 * 1024);
    limits
}

pub fn from_image(image: image::DynamicImage) -> Result<Frame> {
    let width = image.width();
    let height = image.height();
    if u64::from(width) * u64::from(height) * 4 > 256 * 1024 * 1024 || width == 0 || height == 0 {
        return Err(Error::new(E_FAIL, "图片尺寸过大或无效"));
    }
    let mut pixels = image.into_rgba8().into_raw();
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    Ok(Frame {
        bounds: RECT {
            left: 0,
            top: 0,
            right: width as i32,
            bottom: height as i32,
        },
        width,
        height,
        pixels,
    })
}

// Keep the decoder implementation shared across buffered files, clipboard
// payloads and plugin replies. File inputs stay streamed and memory inputs borrowed.
pub(crate) trait ImageSource: io::BufRead + io::Seek {}
impl<T: io::BufRead + io::Seek> ImageSource for T {}

fn decode(
    source: &mut dyn ImageSource,
    format: Option<image::ImageFormat>,
) -> Result<image::DynamicImage> {
    let mut reader = image::ImageReader::new(source);
    if let Some(format) = format {
        reader.set_format(format);
    }
    reader.limits(image_limits());
    reader
        .decode()
        .map_err(|error| Error::new(E_FAIL, error.to_string()))
}

pub fn decode_image(bytes: &[u8], format: image::ImageFormat) -> Result<Frame> {
    from_image(decode(&mut io::Cursor::new(bytes), Some(format))?)
}

pub(crate) fn read_image(
    path: &Path,
    format: Option<image::ImageFormat>,
) -> Result<image::DynamicImage> {
    let mut reader =
        image::ImageReader::open(path).map_err(|error| Error::new(E_FAIL, error.to_string()))?;
    if let Some(format) = format {
        reader.set_format(format);
    } else {
        reader = reader
            .with_guessed_format()
            .map_err(|error| Error::new(E_FAIL, error.to_string()))?;
    }
    let format = reader.format();
    decode(&mut reader.into_inner(), format)
}

fn dialog_error(code: u32) -> Error {
    crate::log_error(
        "文件对话框",
        &Error::from_hresult(windows::core::HRESULT(code as i32)),
    );
    Error::new(E_FAIL, "无法打开文件对话框，请检查文件路径后重试。")
}

pub fn open_image(owner: HWND) -> Result<Option<Frame>> {
    let Some(path) = open_path(
        owner,
        w!("打开图片"),
        w!("图片文件 (*.png;*.jpg;*.jpeg;*.bmp)\0*.png;*.jpg;*.jpeg;*.bmp\0"),
    )?
    else {
        return Ok(None);
    };
    from_image(read_image(&path, None)?).map(Some)
}

fn open_path(owner: HWND, title: PCWSTR, filter: PCWSTR) -> Result<Option<PathBuf>> {
    let dialog = OPENFILENAMEW {
        hwndOwner: owner,
        lpstrTitle: title,
        lpstrFilter: filter,
        ..Default::default()
    };
    Ok(choose_path(dialog, None)?.map(|(path, _)| path))
}

// A suggested name selects Save As. Both save workflows ask for overwrite
// confirmation only after resolving the final file extension.
fn choose_path(
    mut dialog: OPENFILENAMEW,
    suggestion: Option<&str>,
) -> Result<Option<(PathBuf, u32)>> {
    let mut name = [0u16; 32768];
    if let Some(text) = suggestion {
        let capacity = name.len() - 1;
        for (unit, value) in name[..capacity].iter_mut().zip(text.encode_utf16()) {
            *unit = value;
        }
    } else {
        dialog.Flags |= OFN_FILEMUSTEXIST;
    }
    dialog.lStructSize = size_of::<OPENFILENAMEW>() as u32;
    dialog.lpstrFile = PWSTR(name.as_mut_ptr());
    dialog.nMaxFile = name.len() as u32;
    dialog.Flags |= OFN_EXPLORER | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR;
    unsafe {
        let accepted = if suggestion.is_some() {
            GetSaveFileNameW(&mut dialog)
        } else {
            GetOpenFileNameW(&mut dialog)
        };
        if !accepted.as_bool() {
            let code = CommDlgExtendedError();
            if code.0 == 0 {
                return Ok(None);
            }
            return Err(dialog_error(code.0));
        }
    }
    let length = name
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(name.len());
    Ok(Some((
        PathBuf::from(OsString::from_wide(&name[..length])),
        dialog.nFilterIndex,
    )))
}

pub fn draw_bitmap(
    target: &ID2D1RenderTarget,
    bitmap: &ID2D1Bitmap,
    destination: RECT,
    source: RECT,
) {
    unsafe {
        target.DrawBitmap(
            bitmap,
            Some(&rect_f(destination)),
            1.0,
            D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
            Some(&rect_f(source)),
        );
    }
}

pub fn load_bitmap(target: &ID2D1RenderTarget, frame: &Frame) -> Result<ID2D1Bitmap> {
    bitmap_from_rows(
        target,
        frame.width,
        frame.height,
        &frame.pixels,
        frame.width,
    )
}

fn bitmap_from_rows(
    target: &ID2D1RenderTarget,
    width: u32,
    height: u32,
    pixels: &[u8],
    stride: u32,
) -> Result<ID2D1Bitmap> {
    // The last row need not include the padding to the next source row.
    let required = u64::from(height.saturating_sub(1)) * u64::from(stride) + u64::from(width);
    if width == 0
        || height == 0
        || stride < width
        || stride > u32::MAX / 4
        || required > (pixels.len() / 4) as u64
    {
        return Err(Error::new(E_FAIL, "位图尺寸无效"));
    }
    let size = D2D_SIZE_U { width, height };
    let properties = D2D1_BITMAP_PROPERTIES {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_IGNORE,
        },
        dpiX: 96.0,
        dpiY: 96.0,
    };
    unsafe { target.CreateBitmap(size, Some(pixels.as_ptr().cast()), stride * 4, &properties) }
}

// Keep software targets independent of the short-lived capture factory.
pub fn drawing_factory() -> Result<ID2D1Factory> {
    unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None) }
}

pub fn window_target(
    factory: &ID2D1Factory,
    hwnd: HWND,
    width: u32,
    height: u32,
) -> Result<ID2D1HwndRenderTarget> {
    unsafe {
        factory.CreateHwndRenderTarget(
            &D2D1_RENDER_TARGET_PROPERTIES {
                dpiX: 96.0,
                dpiY: 96.0,
                ..Default::default()
            },
            &D2D1_HWND_RENDER_TARGET_PROPERTIES {
                hwnd,
                pixelSize: D2D_SIZE_U { width, height },
                presentOptions: D2D1_PRESENT_OPTIONS_NONE,
            },
        )
    }
}

pub fn surface_target(width: u32, height: u32) -> Result<(IWICBitmap, ID2D1RenderTarget)> {
    unsafe {
        let image_factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let factory = drawing_factory()?;
        let surface = image_factory.CreateBitmap(
            width,
            height,
            &GUID_WICPixelFormat32bppPBGRA,
            WICBitmapCacheOnLoad,
        )?;
        let target = factory.CreateWicBitmapRenderTarget(
            &surface,
            &D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                dpiX: 96.0,
                dpiY: 96.0,
                ..Default::default()
            },
        )?;
        Ok((surface, target))
    }
}

#[cfg(test)]
pub fn compose(frame: &Frame, region: RECT, marks: &[Mark]) -> Result<Frame> {
    compose_on(frame, region, marks, false)
}

pub fn compose_on(frame: &Frame, region: RECT, marks: &[Mark], transparent: bool) -> Result<Frame> {
    if region.left < 0
        || region.top < 0
        || region.right > frame.width as i32
        || region.bottom > frame.height as i32
        || region.left >= region.right
        || region.top >= region.bottom
    {
        return Err(Error::new(E_FAIL, "截图选区无效"));
    }
    let width = (region.right - region.left) as u32;
    let height = (region.bottom - region.top) as u32;
    let destination = RECT {
        left: 0,
        top: 0,
        right: width as i32,
        bottom: height as i32,
    };
    let bounds = RECT {
        left: frame.bounds.left + region.left,
        top: frame.bounds.top + region.top,
        right: frame.bounds.left + region.right,
        bottom: frame.bounds.top + region.bottom,
    };
    let mut pixels = vec![0; width as usize * height as usize * 4];
    if marks.is_empty() {
        let row_bytes = width as usize * 4;
        for (row, destination) in pixels.chunks_exact_mut(row_bytes).enumerate() {
            let offset =
                ((region.top as usize + row) * frame.width as usize + region.left as usize) * 4;
            destination.copy_from_slice(&frame.pixels[offset..offset + row_bytes]);
        }
    } else {
        unsafe {
            let (surface, target) = surface_target(width, height)?;
            let bitmap = (!transparent)
                .then(|| {
                    let offset =
                        (region.top as usize * frame.width as usize + region.left as usize) * 4;
                    bitmap_from_rows(
                        &target,
                        width,
                        height,
                        frame.pixels.get(offset..).unwrap_or_default(),
                        frame.width,
                    )
                })
                .transpose()?;
            let resources = MarkResources::new(&target)?;
            target.BeginDraw();
            if let Some(bitmap) = bitmap {
                draw_bitmap(&target, &bitmap, destination, destination);
            } else {
                target.Clear(Some(&D2D1_COLOR_F::default()));
            }
            draw_marks(
                &target,
                &resources,
                frame,
                region,
                marks,
                POINT {
                    x: region.left,
                    y: region.top,
                },
            );
            target.EndDraw(None, None)?;
            surface.CopyPixels(std::ptr::null(), width * 4, &mut pixels)?;
        }
        if transparent {
            for pixel in pixels.as_chunks_mut::<4>().0 {
                let alpha = u32::from(pixel[3]);
                for channel in &mut pixel[..3] {
                    *channel = (u32::from(*channel) * 255 + alpha / 2)
                        .checked_div(alpha)
                        .unwrap_or(0)
                        .min(255) as u8;
                }
            }
        }
    }
    Ok(Frame {
        bounds,
        width,
        height,
        pixels,
    })
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    #[default]
    // Old settings may still specify BMP. Read those as lossless PNG.
    #[serde(alias = "bmp")]
    Png,
    Jpeg,
}

impl Format {
    pub const ALL: [Self; 2] = [Self::Png, Self::Jpeg];
    pub fn label(self) -> &'static str {
        match self {
            Self::Png => "PNG",
            Self::Jpeg => "JPEG",
        }
    }
    pub fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
        }
    }
    pub fn index(self) -> u32 {
        match self {
            Self::Png => 1,
            Self::Jpeg => 2,
        }
    }
    fn from_extension(extension: &str) -> Option<Self> {
        match extension.to_ascii_lowercase().as_str() {
            "png" => Some(Self::Png),
            "jpg" | "jpeg" => Some(Self::Jpeg),
            _ => None,
        }
    }
}

pub struct SavedImage {
    pub png: Option<Vec<u8>>,
}

pub struct Destination {
    path: PathBuf,
    format: Format,
}

pub fn choose_image(owner: HWND, default: Format, directory: &str) -> Result<Option<Destination>> {
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let suggestion = format!("Screenshot-{timestamp}");
    let initial: Vec<u16> = directory.encode_utf16().chain(Some(0)).collect();
    let dialog = OPENFILENAMEW {
        hwndOwner: owner,
        lpstrFilter: w!("PNG 图片 (*.png)\0*.png\0JPEG 图片 (*.jpg;*.jpeg)\0*.jpg;*.jpeg\0"),
        lpstrTitle: w!("保存截图"),
        nFilterIndex: default.index(),
        lpstrInitialDir: if directory.is_empty() {
            PCWSTR::null()
        } else {
            PCWSTR(initial.as_ptr())
        },
        ..Default::default()
    };
    let Some((mut path, index)) = choose_path(dialog, Some(&suggestion))? else {
        return Ok(None);
    };
    let explicit = path
        .extension()
        .and_then(|value| value.to_str())
        .and_then(Format::from_extension);
    let output = explicit.unwrap_or_else(|| {
        Format::ALL
            .get(index.saturating_sub(1) as usize)
            .copied()
            .unwrap_or(default)
    });
    if explicit.is_none() {
        path.set_extension(output.extension());
    }
    if !confirm_overwrite(owner, &path)? {
        return Ok(None);
    }
    Ok(Some(Destination {
        path,
        format: output,
    }))
}

impl Destination {
    pub fn save(self, frame: &Frame) -> Result<SavedImage> {
        let Destination {
            path,
            format: output,
        } = self;
        let start = std::time::Instant::now();
        let bytes = encode(frame, output)?;
        write_image(&path, &bytes).map_err(|error| Error::new(E_FAIL, error.to_string()))?;
        crate::slow_stage("图片编码和保存", start);
        Ok(SavedImage {
            png: (output == Format::Png).then_some(bytes),
        })
    }
}

pub fn save_text(owner: HWND, text: &str) -> Result<bool> {
    let dialog = OPENFILENAMEW {
        hwndOwner: owner,
        lpstrTitle: w!("保存文字识别结果"),
        lpstrFilter: w!("文本文件 (*.txt)\0*.txt\0"),
        lpstrDefExt: w!("txt"),
        ..Default::default()
    };
    let Some((path, _)) = choose_path(dialog, Some("OCR-result.txt"))? else {
        return Ok(false);
    };
    if !confirm_overwrite(owner, &path)? {
        return Ok(false);
    }
    write_image(&path, text.as_bytes()).map_err(|error| Error::new(E_FAIL, error.to_string()))?;
    Ok(true)
}

fn confirm_overwrite(owner: HWND, path: &Path) -> Result<bool> {
    let exists = path
        .try_exists()
        .map_err(|e| Error::new(E_FAIL, e.to_string()))?;
    Ok(!exists
        || crate::popup::dialog::confirm(
            owner,
            "替换已有文件？",
            &format!(
                "以下文件已存在，替换后原来的内容将丢失。\r\n\r\n{}",
                path.display()
            ),
            "替换",
            true,
        ))
}

pub(crate) fn write_image(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let temporary =
        path.with_file_name(format!(".st-screenshot-{}-{nonce}.tmp", std::process::id()));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)?;
    let written = file.write_all(bytes).and_then(|_| file.sync_all());
    drop(file);
    let result = written.and_then(|_| fs::rename(&temporary, path));
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

pub fn png_bytes(frame: &Frame) -> Result<Vec<u8>> {
    encode(frame, Format::Png)
}

fn write_png(
    frame: &Frame,
    output: impl Write,
    compression: png::Compression,
) -> std::result::Result<(), png::EncodingError> {
    let mut encoder = png::Encoder::new(output, frame.width, frame.height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(compression);
    if matches!(compression, png::Compression::Fast) {
        encoder.set_filter(png::Filter::Adaptive);
    }
    let mut writer = encoder.write_header()?;
    let mut stream = writer.stream_writer_with_size(64 * 1024)?;
    let mut row = vec![0; frame.width as usize * 4];
    for source in frame.pixels.chunks_exact(row.len()) {
        row.copy_from_slice(source);
        for pixel in row.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        stream.write_all(&row)?;
    }
    stream.finish()?;
    writer.finish()
}

fn encode(frame: &Frame, format: Format) -> Result<Vec<u8>> {
    if frame.width == 0
        || frame.height == 0
        || (frame.width as usize)
            .checked_mul(frame.height as usize)
            .and_then(|n| n.checked_mul(4))
            != Some(frame.pixels.len())
    {
        return Err(Error::new(E_FAIL, "图片尺寸无效"));
    }
    let mut encoded = Vec::new();
    match format {
        Format::Png => {
            let png_error = |error: png::EncodingError| Error::new(E_FAIL, error.to_string());
            write_png(frame, &mut encoded, png::Compression::Fast).map_err(png_error)?;
            // The streaming encoder lacks the whole-image encoder's fallback for noisy images.
            let raw = frame.pixels.len() + frame.height as usize;
            if encoded.len() > raw + raw / 1024 + 128 {
                encoded.clear();
                write_png(frame, &mut encoded, png::Compression::NoCompression)
                    .map_err(png_error)?;
            }
        }
        Format::Jpeg => {
            let rgb: Vec<u8> = frame
                .pixels
                .as_chunks::<4>()
                .0
                .iter()
                .flat_map(|pixel| {
                    let alpha = u16::from(pixel[3]);
                    [pixel[2], pixel[1], pixel[0]].map(|channel| {
                        ((u16::from(channel) * alpha + 255 * (255 - alpha) + 127) / 255) as u8
                    })
                })
                .collect();
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut encoded, 92)
                .encode(
                    &rgb,
                    frame.width,
                    frame.height,
                    image::ExtendedColorType::Rgb8,
                )
                .map_err(|error| Error::new(E_FAIL, error.to_string()))?;
        }
    }
    Ok(encoded)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::annotation::{Style, Tool};

    #[test]
    fn saving_an_invalid_frame_preserves_the_original_file() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("保存.png");
        fs::write(&path, b"existing")?;
        let dest = Destination {
            path: path.clone(),
            format: Format::Png,
        };
        let mut frame = Frame {
            width: 1,
            height: 1,
            bounds: RECT::default(),
            pixels: vec![],
        };
        assert!(dest.save(&frame).is_err());
        assert_eq!(fs::read(&path)?, b"existing");
        frame.pixels = vec![42, 22, 15, 255];
        let dest = Destination {
            path: path.clone(),
            format: Format::Png,
        };
        let saved = dest.save(&frame)?;
        assert_eq!(saved.png.unwrap(), fs::read(&path)?);
        assert_eq!(dir.path().read_dir()?.count(), 1);
        Ok(())
    }

    #[test]
    fn file_and_memory_decoders_agree_even_with_misleading_suffixes() -> Result<()> {
        use image::ImageFormat::*;
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("图片.dat");
        let sample = image::DynamicImage::ImageRgb8(image::RgbImage::from_fn(13, 17, |x, y| {
            image::Rgb([x as u8, y as u8, 213])
        }));
        for kind in [Png, Jpeg, Bmp] {
            sample.save_with_format(&path, kind).unwrap();
            let bytes = fs::read(&path)?;
            let expected = image::load_from_memory_with_format(&bytes, kind).unwrap();
            assert_eq!(read_image(&path, None)?, expected);
            assert_eq!(read_image(&path, Some(kind))?, expected);
            assert_eq!(
                decode_image(&bytes, kind)?.pixels,
                from_image(expected)?.pixels
            );
            let wrong = if kind == Png { Jpeg } else { Png };
            assert!(read_image(&path, Some(wrong)).is_err());
            assert!(decode_image(&bytes, wrong).is_err());
        }
        Ok(())
    }

    #[test]
    fn file_and_memory_decoders_enforce_dimension_limits() -> Result<()> {
        use image::ImageFormat::*;
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("oversize.bmp");
        for kind in [Png, Bmp] {
            for (width, height) in [(16385, 1), (1, 16385)] {
                image::DynamicImage::new_rgb8(width, height)
                    .save_with_format(&path, kind)
                    .unwrap();
                assert!(read_image(&path, None).is_err());
                assert!(decode_image(&fs::read(&path)?, kind).is_err());
            }
        }
        Ok(())
    }

    #[test]
    fn noisy_png_stays_close_to_raw_size_and_roundtrips() -> Result<()> {
        let mut frame = from_image(image::DynamicImage::new_rgba8(256, 256))?;
        let mut seed = 23_u32;
        for byte in &mut frame.pixels {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            *byte = (seed >> 24) as u8;
        }
        let png = png_bytes(&frame)?;
        assert!(png.len() < frame.pixels.len() + 1024);
        assert_eq!(
            decode_image(&png, image::ImageFormat::Png)?.pixels,
            frame.pixels
        );
        Ok(())
    }

    #[test]
    fn export_preserves_channels_and_flattens_jpeg_on_white() -> Result<()> {
        let mut frame = Frame {
            bounds: RECT::default(),
            width: 3,
            height: 2,
            pixels: [9, 22, 200, 255, 255, 0, 11, 0, 0, 255, 51, 128].repeat(2),
        };
        let png = png_bytes(&frame)?;
        assert_eq!(
            decode_image(&png, image::ImageFormat::Png)?.pixels,
            frame.pixels
        );
        let mut expected = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut expected, 92)
            .encode(
                &[200, 22, 9, 255, 255, 255, 153, 255, 127].repeat(2),
                3,
                2,
                image::ExtendedColorType::Rgb8,
            )
            .unwrap();
        assert_eq!(encode(&frame, Format::Jpeg)?, expected);
        frame.pixels.pop();
        assert!(png_bytes(&frame).is_err());
        Ok(())
    }

    #[test]
    fn independent_targets_do_not_share_a_cached_factory() -> Result<()> {
        let first = drawing_factory()?;
        let second = drawing_factory()?;
        assert_ne!(first, second);
        Ok(())
    }

    #[test]
    fn marked_crop_uses_source_stride_and_desktop_origin() -> Result<()> {
        unsafe {
            windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
            )
            .ok()?;
        }
        let _apartment = crate::ComApartment;
        let frame = Frame {
            bounds: RECT {
                left: -80,
                top: -10,
                right: 0,
                bottom: 50,
            },
            width: 80,
            height: 60,
            pixels: (0..4800)
                .flat_map(|n| [(n % 80) as u8, (n / 80) as u8, 81, 255])
                .collect(),
        };
        let mut mark = Mark::styled(
            Tool::Rectangle,
            POINT { x: 35, y: 25 },
            Style {
                fill: true,
                ..Style::default()
            },
        );
        mark.extend(POINT { x: 45, y: 35 });
        let region = RECT {
            left: 23,
            top: 12,
            right: 80,
            bottom: 60,
        };
        let marked = compose_on(&frame, region, std::slice::from_ref(&mark), false)?;
        let full = compose_on(
            &frame,
            RECT {
                left: 0,
                top: 0,
                right: 80,
                bottom: 60,
            },
            &[mark],
            false,
        )?;
        let expected = compose_on(&full, region, &[], false)?;
        assert_eq!(marked.bounds, expected.bounds);
        assert_eq!(marked.pixels, expected.pixels);
        assert_eq!(
            &marked.pixels[marked.pixels.len() - 4..],
            &[79, 59, 81, 255]
        );
        Ok(())
    }

    #[test]
    fn transparent_canvas_exports_straight_alpha_without_chrome() -> Result<()> {
        unsafe {
            windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
            )
            .ok()?;
        }
        let _apartment = crate::ComApartment;
        let bounds = RECT {
            left: 0,
            top: 0,
            right: 100,
            bottom: 80,
        };
        let frame = Frame {
            bounds,
            width: 100,
            height: 80,
            pixels: vec![0; 100 * 80 * 4],
        };
        let mut mark = Mark::styled(
            Tool::Rectangle,
            POINT { x: 10, y: 10 },
            Style {
                rgb: [255, 0, 0],
                opacity: 128,
                fill: true,
                ..Style::default()
            },
        );
        mark.extend(POINT { x: 70, y: 60 });
        let result = compose_on(&frame, bounds, &[mark], true)?;
        assert_eq!(&result.pixels[..4], &[0, 0, 0, 0]);
        let center = (40 * 100 + 30) * 4;
        assert_eq!(&result.pixels[center..center + 4], &[0, 0, 255, 128]);
        Ok(())
    }

    #[test]
    fn supported_exports_decode_at_original_size() -> Result<()> {
        assert_eq!(Format::ALL, [Format::Png, Format::Jpeg]);
        assert_eq!(Format::from_extension("BMP"), None);
        assert_eq!(Format::from_extension("jpeg"), Some(Format::Jpeg));
        let frame = Frame {
            width: 12,
            height: 14,
            bounds: RECT {
                left: 0,
                top: 0,
                right: 12,
                bottom: 14,
            },
            pixels: [32, 128, 255, 255].repeat(12 * 14),
        };
        for format in Format::ALL {
            assert_eq!(Format::from_extension(format.extension()), Some(format));
            assert_eq!(Format::ALL[format.index() as usize - 1], format);
            let bytes = encode(&frame, format)?;
            let decoded = image::load_from_memory(&bytes).expect("encoded format should decode");
            assert_eq!((decoded.width(), decoded.height()), (12, 14));
        }
        Ok(())
    }
}
