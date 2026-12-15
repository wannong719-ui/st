use crate::capture::Frame;
use windows::Win32::{
    Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM},
    Graphics::Gdi::{COLOR_BTNFACE, DEFAULT_GUI_FONT, GetStockObject, HBRUSH},
    UI::Input::KeyboardAndMouse::SetFocus,
    UI::WindowsAndMessaging::*,
};
use windows::core::{PCWSTR, w};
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

pub fn recognize(mut frame: Frame) -> Result<String> {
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
            format!("无法启动系统 OCR。请确认 Windows 已安装对应语言的文字识别组件。{error}"),
        )
    })?;
    let maximum = OcrEngine::MaxImageDimension()?;
    if frame.width > maximum || frame.height > maximum {
        let scale = maximum as f64 / frame.width.max(frame.height) as f64;
        let width = (frame.width as f64 * scale).round().max(1.0) as u32;
        let height = (frame.height as f64 * scale).round().max(1.0) as u32;
        let pixels = image::RgbaImage::from_raw(
            frame.width,
            frame.height,
            std::mem::take(&mut frame.pixels),
        )
        .ok_or_else(|| Error::new(E_FAIL, "截图像素数据无效"))?;
        frame.pixels = image::imageops::resize(
            &pixels,
            width,
            height,
            image::imageops::FilterType::Triangle,
        )
        .into_raw();
        frame.width = width;
        frame.height = height;
    }
    let buffer = CryptographicBuffer::CreateFromByteArray(&frame.pixels)?;
    let bitmap = SoftwareBitmap::CreateCopyFromBuffer(
        &buffer,
        BitmapPixelFormat::Bgra8,
        frame.width as i32,
        frame.height as i32,
    )?;
    let result = engine.RecognizeAsync(&bitmap)?.join()?;
    let lines = result.Lines()?;
    let mut output = Vec::new();
    for index in 0..lines.Size()? {
        output.push(lines.GetAt(index)?.Text()?.to_string());
    }
    Ok(output.join("\r\n"))
}

#[cfg(not(feature = "legacy-tools"))]
pub use recognize as recognize_content;

#[cfg(feature = "legacy-tools")]
pub fn recognize_content(frame: Frame) -> Result<String> {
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
    let text = recognize(frame);
    if codes.is_empty() {
        return text;
    }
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
    Ok(results.join("\r\n\r\n"))
}

const CLASS: PCWSTR = w!("StOcrResult");
const EDIT: usize = 10;
const COPY: usize = 11;
const SAVE: usize = 12;
const CLOSE: usize = 13;
const TRANSLATE: usize = 14;
pub const WM_TRANSLATE_OCR: u32 = WM_APP + 19;

pub fn register(instance: HINSTANCE) -> Result<()> {
    unsafe {
        let class = WNDCLASSW {
            hInstance: instance,
            hIcon: crate::icon::application(instance)?,
            lpfnWndProc: Some(proc),
            lpszClassName: CLASS,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            hbrBackground: HBRUSH((COLOR_BTNFACE.0 as usize + 1) as *mut _),
            ..Default::default()
        };
        if RegisterClassW(&class) == 0 {
            return Err(Error::from_thread());
        }
    }
    Ok(())
}

pub fn show_result(
    instance: HINSTANCE,
    owner: HWND,
    text: &str,
    translation: bool,
    title: &str,
) -> Result<()> {
    let title: Vec<u16> = title.encode_utf16().chain(Some(0)).collect();
    unsafe {
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_CONTROLPARENT,
            CLASS,
            PCWSTR(title.as_ptr()),
            WS_OVERLAPPEDWINDOW,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            680,
            470,
            Some(owner),
            None,
            Some(instance),
            None,
        )?;
        let text: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
        let result = (|| {
            for (class, text, style, id) in [
                (
                    w!("EDIT"),
                    PCWSTR(text.as_ptr()),
                    WS_BORDER.0
                        | WS_VSCROLL.0
                        | WS_TABSTOP.0
                        | ES_MULTILINE as u32
                        | ES_AUTOVSCROLL as u32
                        | ES_WANTRETURN as u32,
                    EDIT,
                ),
                (w!("BUTTON"), w!("复制文字"), WS_TABSTOP.0, COPY),
                (w!("BUTTON"), w!("保存文本…"), WS_TABSTOP.0, SAVE),
                (w!("BUTTON"), w!("翻译…"), WS_TABSTOP.0, TRANSLATE),
                (w!("BUTTON"), w!("关闭"), WS_TABSTOP.0, CLOSE),
            ] {
                if id == TRANSLATE && !translation {
                    continue;
                }
                let control = CreateWindowExW(
                    WINDOW_EX_STYLE::default(),
                    class,
                    text,
                    WS_CHILD | WS_VISIBLE | WINDOW_STYLE(style),
                    0,
                    0,
                    0,
                    0,
                    Some(hwnd),
                    Some(HMENU(id as *mut _)),
                    Some(instance),
                    None,
                )?;
                SendMessageW(
                    control,
                    WM_SETFONT,
                    Some(WPARAM(GetStockObject(DEFAULT_GUI_FONT).0 as usize)),
                    Some(LPARAM(1)),
                );
            }
            layout(hwnd)?;
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
            let _ = SetFocus(Some(GetDlgItem(Some(hwnd), EDIT as i32)?));
            Ok::<_, Error>(())
        })();
        if result.is_err() {
            let _ = DestroyWindow(hwnd);
        }
        result
    }
}

fn layout(hwnd: HWND) -> Result<()> {
    unsafe {
        let mut rect = RECT::default();
        GetClientRect(hwnd, &mut rect)?;
        let height = rect.bottom.max(48);
        let width = rect.right.max(396);
        let offset = if GetDlgItem(Some(hwnd), TRANSLATE as i32).is_err() {
            100
        } else {
            0
        };
        if let Ok(edit) = GetDlgItem(Some(hwnd), EDIT as i32) {
            MoveWindow(edit, 8, 8, width - 16, height - 52, true)?;
        }
        for (id, x) in [
            (COPY, width - 394 + offset),
            (SAVE, width - 294 + offset),
            (TRANSLATE, width - 194),
            (CLOSE, width - 94),
        ] {
            if let Ok(button) = GetDlgItem(Some(hwnd), id as i32) {
                MoveWindow(button, x, height - 36, 86, 28, true)?;
            }
        }
        Ok(())
    }
}

pub fn result_text(hwnd: HWND) -> Result<String> {
    unsafe {
        let edit = GetDlgItem(Some(hwnd), EDIT as i32)?;
        let length = GetWindowTextLengthW(edit).max(0) as usize;
        let mut contents = vec![0u16; length + 1];
        let len = GetWindowTextW(edit, &mut contents).max(0) as usize;
        Ok(String::from_utf16_lossy(&contents[..len]))
    }
}

unsafe extern "system" fn proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        let result = match message {
            WM_SIZE => layout(hwnd),
            WM_COMMAND => match wparam.0 & 0xffff {
                COPY => result_text(hwnd).and_then(|text| crate::clipboard::copy_text(hwnd, &text)),
                SAVE => result_text(hwnd)
                    .and_then(|text| crate::output::save_text(hwnd, &text).map(|_| ())),
                TRANSLATE => GetWindow(hwnd, GW_OWNER).and_then(|owner| {
                    PostMessageW(
                        Some(owner),
                        WM_TRANSLATE_OCR,
                        WPARAM(0),
                        LPARAM(hwnd.0 as isize),
                    )
                }),
                CLOSE => DestroyWindow(hwnd),
                _ => return DefWindowProcW(hwnd, message, wparam, lparam),
            },
            _ => return DefWindowProcW(hwnd, message, wparam, lparam),
        };
        if let Err(error) = result {
            crate::report_error(Some(hwnd), "识别结果操作失败", &error);
        }
        LRESULT(0)
    }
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
        let text = std::thread::spawn(move || recognize(frame))
            .join()
            .expect("OCR worker panicked")?;
        assert!(
            text.to_ascii_uppercase().contains("SCREEN TEST"),
            "OCR result was {text:?}"
        );
        Ok(())
    }
}
