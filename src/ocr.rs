use crate::capture::Frame;
mod window;
pub(crate) use window::{PickedTranslation, TranslationRequest, has_results};
pub use window::{PluginWindow, View, edit_image, preview, register, show_result};
use windows::{
    Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap},
    Media::Ocr::OcrEngine,
    Security::Cryptography::CryptographicBuffer,
    Win32::{
        Foundation::E_FAIL,
        System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize},
    },
    core::{Error, Result},
};

pub fn recognize(frame: &Frame) -> Result<String> {
    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            unsafe {
                RoUninitialize();
            }
        }
    }
    unsafe {
        RoInitialize(RO_INIT_MULTITHREADED)?;
    }
    let _apartment = Apartment;
    let engine = OcrEngine::TryCreateFromUserProfileLanguages().map_err(|error| {
        Error::new(
            error.code(),
            "无法启动系统 OCR。请确认 Windows 已安装对应语言的文字识别组件。",
        )
    })?;
    let maximum = OcrEngine::MaxImageDimension()?;
    let resized;
    let (width, height, pixels) = if frame.width > maximum || frame.height > maximum {
        let scale = maximum as f64 / frame.width.max(frame.height) as f64;
        let width = (frame.width as f64 * scale).round().max(1.0) as u32;
        let height = (frame.height as f64 * scale).round().max(1.0) as u32;
        let pixels = image::ImageBuffer::<image::Rgba<u8>, _>::from_raw(
            frame.width,
            frame.height,
            frame.pixels.as_slice(),
        )
        .ok_or_else(|| Error::new(E_FAIL, "截图像素数据无效"))?;
        resized = image::imageops::resize(
            &pixels,
            width,
            height,
            image::imageops::FilterType::Triangle,
        )
        .into_raw();
        (width, height, &resized)
    } else {
        (frame.width, frame.height, &frame.pixels)
    };
    let buffer = CryptographicBuffer::CreateFromByteArray(pixels)?;
    let bitmap = SoftwareBitmap::CreateCopyFromBuffer(
        &buffer,
        BitmapPixelFormat::Bgra8,
        width as i32,
        height as i32,
    )?;
    let result = engine.RecognizeAsync(&bitmap)?.join()?;
    let lines = result.Lines()?;
    let mut output = Vec::new();
    for index in 0..lines.Size()? {
        output.push(lines.GetAt(index)?.Text()?.to_string());
    }
    Ok(output.join("\r\n"))
}

pub fn recognize_content(
    frame: &Frame,
    engine: impl FnOnce(&Frame) -> Result<Option<String>>,
) -> Result<String> {
    #[cfg(feature = "legacy-tools")]
    let codes = read_qr(frame)?;
    let text = engine(frame).and_then(|result| match result {
        Some(text) => Ok(text.replace("\r\n", "\n").replace('\n', "\r\n")),
        None => recognize(frame),
    });
    #[cfg(feature = "legacy-tools")]
    if !codes.is_empty() {
        let mut results: Vec<_> = codes
            .into_iter()
            .enumerate()
            .map(|(i, code)| format!("二维码 {}\r\n{code}", i + 1))
            .collect();
        if let Ok(text) = text
            && !text.trim().is_empty()
        {
            results.push(format!("识别文字\r\n{text}"));
        }
        return Ok(results.join("\r\n\r\n"));
    }
    text
}

#[cfg(feature = "legacy-tools")]
fn read_qr(frame: &Frame) -> Result<Vec<String>> {
    let grayscale = image::GrayImage::from_vec(
        frame.width,
        frame.height,
        frame
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .map(|pixel| {
                ((u32::from(pixel[2]) * 77 + u32::from(pixel[1]) * 150 + u32::from(pixel[0]) * 29)
                    >> 8) as u8
            })
            .collect(),
    )
    .ok_or_else(|| Error::new(E_FAIL, "图片像素数据无效"))?;
    let mut prepared = rqrr::PreparedImage::prepare(grayscale);
    let codes: Vec<_> = prepared
        .detect_grids()
        .into_iter()
        .filter_map(|grid| grid.decode().ok().map(|(_, content)| content))
        .collect();
    Ok(codes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{output, toolbar};
    use windows::{
        Win32::{
            Foundation::RECT,
            Graphics::DirectWrite::*,
            System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx},
        },
        core::w,
    };

    #[test]
    #[ignore = "requires an installed Windows OCR language pack"]
    fn windows_ocr_reads_synthetic_text() -> Result<()> {
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        }
        let _apartment = crate::ComApartment;
        let bounds = RECT {
            left: 0,
            top: 0,
            right: 640,
            bottom: 140,
        };
        let mut frame = Frame {
            bounds,
            width: 640,
            height: 140,
            pixels: vec![0; 640 * 140 * 4],
        };
        unsafe {
            let (surface, target) = output::surface_target(frame.width, frame.height)?;
            let write: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let format = write.CreateTextFormat(
                w!("Segoe UI"),
                None,
                DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                58.0,
                w!("en-US"),
            )?;
            let ink = target.CreateSolidColorBrush(&toolbar::color(255, 255, 255), None)?;
            target.BeginDraw();
            target.Clear(Some(&toolbar::color(0, 0, 0)));
            toolbar::label_text(
                &target,
                &ink,
                &format,
                "SCREEN TEST",
                toolbar::rect_f(RECT {
                    left: 32,
                    top: 18,
                    ..bounds
                }),
            );
            target.EndDraw(None, None)?;
            surface.CopyPixels(std::ptr::null(), frame.width * 4, &mut frame.pixels)?;
        }
        drop(_apartment);
        let text = std::thread::spawn(move || recognize(&frame))
            .join()
            .expect("OCR worker panicked")?;
        assert!(
            text.to_ascii_uppercase().contains("SCREEN TEST"),
            "OCR result was {text:?}"
        );
        Ok(())
    }
}
