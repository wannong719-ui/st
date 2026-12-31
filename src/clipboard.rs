use crate::{capture::Frame, output::decode_image};
use image::ImageFormat;
use windows::{
    Win32::{
        Foundation::{E_FAIL, GlobalFree, HANDLE, HGLOBAL, HWND},
        Graphics::Gdi::{BI_BITFIELDS, BITMAPV5HEADER},
        System::{
            DataExchange::*,
            Memory::*,
            Ole::{CF_DIB, CF_DIBV5, CF_HDROP, CF_UNICODETEXT},
        },
        UI::{
            ColorSystem::LCS_sRGB,
            Shell::{DROPFILES, DragQueryFileW, HDROP},
        },
    },
    core::{Error, Result, w},
};

pub fn read_image(owner: HWND) -> Result<Option<Frame>> {
    read_image_limited(owner, 256 * 1024 * 1024)
}

pub fn read_image_limited(owner: HWND, maximum: usize) -> Result<Option<Frame>> {
    let png = unsafe { RegisterClipboardFormatW(w!("PNG")) };
    let mut failure = None;
    for format in [png, u32::from(CF_DIBV5.0), u32::from(CF_DIB.0)] {
        if format == 0 || unsafe { IsClipboardFormatAvailable(format) }.is_err() {
            continue;
        }
        let result = read_bytes(owner, format, maximum).and_then(|bytes| {
            if format == png {
                decode_image(&bytes, ImageFormat::Png)
            } else {
                decode_dib(&bytes)
            }
        });
        match result {
            Ok(frame) => return Ok(Some(frame)),
            Err(error) => failure = Some(error),
        }
    }
    failure.map_or(Ok(None), Err)
}

fn read_bytes(owner: HWND, format: u32, maximum: usize) -> Result<Vec<u8>> {
    unsafe {
        open_clipboard(owner)?;
        let result = GetClipboardData(format).and_then(|handle| {
            let memory = HGLOBAL(handle.0);
            let size = GlobalSize(memory);
            if size == 0 || size > maximum {
                return Err(Error::new(E_FAIL, "剪贴板数据大小无效"));
            }
            let pointer = GlobalLock(memory).cast::<u8>();
            if pointer.is_null() {
                return Err(Error::from_thread());
            }
            let bytes = std::slice::from_raw_parts(pointer, size).to_vec();
            let _ = GlobalUnlock(memory);
            Ok(bytes)
        });
        let _ = CloseClipboard();
        result
    }
}

pub fn read_text(owner: HWND) -> Result<Option<String>> {
    let format = u32::from(CF_UNICODETEXT.0);
    if unsafe { IsClipboardFormatAvailable(format) }.is_err() {
        return Ok(None);
    }
    let bytes = read_bytes(owner, format, 4 * 1024 * 1024)?;
    let text: Vec<_> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .take_while(|&unit| unit != 0)
        .collect();
    Ok(Some(String::from_utf16_lossy(&text)))
}

pub fn history_allowed(owner: HWND) -> bool {
    let excluded =
        unsafe { RegisterClipboardFormatW(w!("ExcludeClipboardContentFromMonitorProcessing")) };
    if excluded != 0 && unsafe { IsClipboardFormatAvailable(excluded) }.is_ok() {
        return false;
    }
    let allowed = unsafe { RegisterClipboardFormatW(w!("CanIncludeInClipboardHistory")) };
    if allowed != 0 && unsafe { IsClipboardFormatAvailable(allowed) }.is_ok() {
        return read_bytes(owner, allowed, 64)
            .is_ok_and(|bytes| bytes.get(..4).is_some_and(|value| value != [0, 0, 0, 0]));
    }
    true
}

pub fn read_files(owner: HWND) -> Result<Option<Vec<String>>> {
    let format = u32::from(CF_HDROP.0);
    if unsafe { IsClipboardFormatAvailable(format) }.is_err() {
        return Ok(None);
    }
    unsafe {
        open_clipboard(owner)?;
        let result = GetClipboardData(format).and_then(|handle| {
            let drop = HDROP(handle.0);
            let count = DragQueryFileW(drop, u32::MAX, None);
            if count > 4096 {
                return Err(Error::new(E_FAIL, "剪贴板文件列表过长"));
            }
            let mut paths = Vec::new();
            let mut units = 0usize;
            for index in 0..count {
                let len = DragQueryFileW(drop, index, None);
                units += len as usize + 1;
                if len > 32767 || units > 2 * 1024 * 1024 {
                    return Err(Error::new(E_FAIL, "剪贴板文件列表过长"));
                }
                let mut path = vec![0; len as usize + 1];
                let len = DragQueryFileW(drop, index, Some(&mut path)) as usize;
                if len > 0 {
                    paths.push(String::from_utf16_lossy(&path[..len]));
                }
            }
            Ok(Some(paths))
        });
        let _ = CloseClipboard();
        result
    }
}

pub fn copy_files(owner: HWND, files: &[String]) -> Result<()> {
    let mut bytes = Vec::new();
    for file in files {
        for unit in file.encode_utf16().chain(Some(0)) {
            bytes.extend(unit.to_le_bytes());
        }
    }
    bytes.extend([0, 0]);
    let header_size = size_of::<DROPFILES>();
    unsafe {
        let memory = GlobalAlloc(GMEM_MOVEABLE, header_size + bytes.len())?;
        let pointer = GlobalLock(memory).cast::<u8>();
        if pointer.is_null() {
            let error = Error::from_thread();
            let _ = GlobalFree(Some(memory));
            return Err(error);
        }
        pointer.cast::<DROPFILES>().write(DROPFILES {
            pFiles: header_size as u32,
            fWide: true.into(),
            ..Default::default()
        });
        pointer
            .add(header_size)
            .copy_from_nonoverlapping(bytes.as_ptr(), bytes.len());
        let _ = GlobalUnlock(memory);
        let result = open_clipboard(owner).and_then(|_| {
            let result = EmptyClipboard()
                .and_then(|_| SetClipboardData(u32::from(CF_HDROP.0), Some(HANDLE(memory.0))));
            let _ = CloseClipboard();
            result
        });
        result.map(|_| ()).inspect_err(|_| {
            let _ = GlobalFree(Some(memory));
        })
    }
}

fn open_clipboard(owner: HWND) -> Result<()> {
    for _ in 0..3 {
        if unsafe { OpenClipboard(Some(owner)) }.is_ok() {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
    unsafe { OpenClipboard(Some(owner)) }
}

pub fn copy_text(owner: HWND, value: &str) -> Result<()> {
    let text: Vec<u16> = value.encode_utf16().chain(Some(0)).collect();
    unsafe {
        let memory = GlobalAlloc(GMEM_MOVEABLE, text.len() * 2)?;
        let pointer = GlobalLock(memory).cast::<u16>();
        if pointer.is_null() {
            let error = Error::from_thread();
            let _ = GlobalFree(Some(memory));
            return Err(error);
        }
        pointer.copy_from_nonoverlapping(text.as_ptr(), text.len());
        let _ = GlobalUnlock(memory);
        let result = open_clipboard(owner).and_then(|_| {
            let result = EmptyClipboard().and_then(|_| {
                SetClipboardData(u32::from(CF_UNICODETEXT.0), Some(HANDLE(memory.0)))
            });
            let _ = CloseClipboard();
            result
        });
        result.map(|_| ()).inspect_err(|_| {
            let _ = GlobalFree(Some(memory));
        })
    }
}

fn decode_dib(bytes: &[u8]) -> Result<Frame> {
    // A packed DIB omits BITMAPFILEHEADER. Supply the actual pixel offset so
    // V4/V5 in-header channel masks are not counted a second time by the decoder.
    let invalid = || Error::new(E_FAIL, "剪贴板位图标题或调色板不完整");
    let read_u16 = |offset: usize| -> Result<u16> {
        Ok(u16::from_le_bytes(
            bytes
                .get(offset..offset + 2)
                .ok_or_else(invalid)?
                .try_into()
                .unwrap(),
        ))
    };
    let read_u32 = |offset: usize| -> Result<u32> {
        Ok(u32::from_le_bytes(
            bytes
                .get(offset..offset + 4)
                .ok_or_else(invalid)?
                .try_into()
                .unwrap(),
        ))
    };
    let header = read_u32(0)? as usize;
    if !matches!(header, 12 | 40 | 52 | 56 | 108 | 124) || bytes.len() < header {
        return Err(invalid());
    }
    let bits = read_u16(if header == 12 { 10 } else { 14 })?;
    let default_colors = if bits <= 8 { 1usize << bits } else { 0 };
    let colors = if header == 12 {
        default_colors
    } else {
        match read_u32(32)? as usize {
            0 => default_colors,
            count => count,
        }
    };
    let masks = if header == 40 && read_u32(16)? == 3 {
        12
    } else {
        0
    };
    let palette = colors
        .checked_mul(if header == 12 { 3 } else { 4 })
        .ok_or_else(invalid)?;
    let offset = header
        .checked_add(masks)
        .and_then(|offset| offset.checked_add(palette))
        .ok_or_else(invalid)?;
    if offset >= bytes.len() {
        return Err(invalid());
    }
    let mut file = Vec::with_capacity(bytes.len() + 14);
    file.extend_from_slice(b"BM");
    file.extend_from_slice(&((bytes.len() + 14) as u32).to_le_bytes());
    file.extend_from_slice(&[0; 4]);
    file.extend_from_slice(&((offset + 14) as u32).to_le_bytes());
    file.extend_from_slice(bytes);
    decode_image(&file, ImageFormat::Bmp)
}

// A composed frame already contains the crop. Its bounds locate it on the
// desktop (possibly at negative coordinates), never inside the pixel buffer.
fn image_dib(frame: &Frame) -> Result<HGLOBAL> {
    let size = frame
        .width
        .checked_mul(frame.height)
        .and_then(|n| n.checked_mul(4));
    let Some(size) = size.filter(|&n| n != 0 && n as usize == frame.pixels.len()) else {
        return Err(Error::new(E_FAIL, "图片尺寸与像素数据不匹配"));
    };
    let header = BITMAPV5HEADER {
        bV5Size: size_of::<BITMAPV5HEADER>() as u32,
        bV5Width: frame.width as i32,
        // Chromium/Electron can expose a negative-height DIB as an empty
        // image.png on paste. Publish a positive-height, bottom-up DIBV5.
        bV5Height: frame.height as i32,
        bV5Planes: 1,
        bV5BitCount: 32,
        bV5Compression: BI_BITFIELDS,
        bV5SizeImage: size,
        bV5RedMask: 0x00ff0000,
        bV5GreenMask: 0x0000ff00,
        bV5BlueMask: 0x000000ff,
        bV5AlphaMask: 0xff000000,
        bV5CSType: LCS_sRGB.0 as u32,
        ..Default::default()
    };

    unsafe {
        let memory = GlobalAlloc(
            GMEM_MOVEABLE,
            size_of::<BITMAPV5HEADER>() + header.bV5SizeImage as usize,
        )?;
        let destination = GlobalLock(memory).cast::<u8>();
        if destination.is_null() {
            let error = Error::from_thread();
            let _ = GlobalFree(Some(memory));
            return Err(error);
        }
        destination.cast::<BITMAPV5HEADER>().write(header);
        let pixels = destination.add(size_of::<BITMAPV5HEADER>());
        let stride = frame.width as usize * 4;
        for (y, row) in frame.pixels.rchunks_exact(stride).enumerate() {
            pixels
                .add(y * stride)
                .copy_from_nonoverlapping(row.as_ptr(), stride);
        }
        let _ = GlobalUnlock(memory);
        Ok(memory)
    }
}

pub fn sequence() -> u32 {
    unsafe { GetClipboardSequenceNumber() }
}

pub fn copy_image(owner: HWND, frame: &Frame) -> Result<()> {
    copy_image_if_current(owner, frame, None).map(|_| ())
}

fn still_current(expected: Option<u32>, current: impl FnOnce() -> u32) -> bool {
    expected.is_none_or(|before| before == current())
}

pub fn copy_image_if_current(owner: HWND, frame: &Frame, expected: Option<u32>) -> Result<bool> {
    if !still_current(expected, sequence) {
        return Ok(false);
    }
    let memory = image_dib(frame)?;
    unsafe {
        let result = open_clipboard(owner).and_then(|_| {
            // DIB conversion and OpenClipboard retries can race another copy.
            // Recheck under the clipboard lock, before destroying any data.
            let written = if still_current(expected, sequence) {
                EmptyClipboard()
                    .and_then(|_| SetClipboardData(CF_DIBV5.0 as u32, Some(HANDLE(memory.0))))
                    .map(|_| true)
            } else {
                Ok(false)
            };
            let _ = CloseClipboard();
            written
        });
        if !matches!(result, Ok(true)) {
            let _ = GlobalFree(Some(memory));
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delayed_copy_yields_to_a_newer_clipboard_even_during_conversion() {
        let mut sequence = [42, 43].into_iter();
        assert!(still_current(Some(42), || sequence.next().unwrap()));
        assert!(!still_current(Some(42), || sequence.next().unwrap()));
        assert!(still_current(None, || unreachable!()));
    }

    #[test]
    fn decodes_padded_bottom_up_dib_rows() -> Result<()> {
        let mut dib = vec![0; 40];
        dib[..4].copy_from_slice(&40u32.to_le_bytes());
        dib[4..8].copy_from_slice(&1u32.to_le_bytes());
        dib[8..12].copy_from_slice(&2u32.to_le_bytes());
        dib[12..14].copy_from_slice(&1u16.to_le_bytes());
        dib[14..16].copy_from_slice(&24u16.to_le_bytes());
        dib.extend_from_slice(&[255, 0, 0, 0, 0, 0, 255, 0]);
        let frame = decode_dib(&dib)?;
        assert_eq!((frame.width, frame.height), (1, 2));
        assert_eq!(frame.pixels, [0, 0, 255, 255, 255, 0, 0, 255]);
        assert!(decode_dib(&dib[..44]).is_err());
        Ok(())
    }

    #[test]
    fn copied_dib_is_bottom_up_and_preserves_bgra_at_any_origin() -> Result<()> {
        use windows::Win32::Foundation::RECT;
        for (left, top) in [(0, 0), (720, 384), (-1920, -120)] {
            let frame = Frame {
                bounds: RECT {
                    left,
                    top,
                    right: left + 2,
                    bottom: top + 2,
                },
                width: 2,
                height: 2,
                pixels: vec![0, 0, 255, 255, 0, 255, 0, 255, 255, 0, 0, 80, 1, 2, 3, 40],
            };
            // Exercise the real clipboard payload without replacing the user's clipboard.
            let memory = image_dib(&frame)?;
            let decoded = unsafe {
                let data = GlobalLock(memory).cast::<u8>();
                assert!(!data.is_null());
                let header = size_of::<BITMAPV5HEADER>();
                let dib = std::slice::from_raw_parts(data, header + frame.pixels.len());
                // A decoder round trip alone also accepts a top-down DIB.
                assert_eq!(data.cast::<BITMAPV5HEADER>().read().bV5Height, 2);
                assert_eq!(&dib[header..header + 8], &frame.pixels[8..]);
                assert_eq!(&dib[header + 8..], &frame.pixels[..8]);
                let result = decode_dib(dib);
                let _ = GlobalUnlock(memory);
                let _ = GlobalFree(Some(memory));
                result?
            };
            assert_eq!((decoded.width, decoded.height), (2, 2));
            assert_eq!(decoded.pixels, frame.pixels);
        }
        Ok(())
    }

    #[test]
    fn invalid_image_sizes_are_rejected_before_copy() {
        for (width, height) in [(0, 0), (1, 2), (u32::MAX, 2), (1 << 30, 1)] {
            let frame = Frame {
                bounds: Default::default(),
                width,
                height,
                pixels: vec![0; 4],
            };
            assert!(image_dib(&frame).is_err());
        }
    }
}
