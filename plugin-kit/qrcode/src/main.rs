use std::io::{self, Read};

fn recognize(png: &[u8]) -> image::ImageResult<String> {
    let mut reader = image::ImageReader::with_format(io::Cursor::new(png), image::ImageFormat::Png);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(16384);
    limits.max_image_height = Some(16384);
    limits.max_alloc = Some(256 * 1024 * 1024);
    reader.limits(limits);
    let mut image = rqrr::PreparedImage::prepare(reader.decode()?.into_luma8());
    Ok(image
        .detect_grids()
        .into_iter()
        .filter_map(|grid| grid.decode().ok().map(|(_, text)| text))
        .collect::<Vec<_>>()
        .join("\r\n"))
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut png = Vec::new();
    io::stdin().take(256 * 1024 * 1024).read_to_end(&mut png)?;
    let text = recognize(&png)?;
    serde_json::to_writer(io::stdout(), &serde_json::json!({"text":text}))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn reads_generated_qr() {
        let qr = qrcode::QrCode::new(b"ST local plugin test").unwrap();
        let side = qr.width() as u32;
        let image = image::GrayImage::from_fn((side + 8) * 6, (side + 8) * 6, |x, y| {
            let (col, row) = (x / 6, y / 6);
            let dark = (4..side + 4).contains(&col)
                && (4..side + 4).contains(&row)
                && qr[((col - 4) as usize, (row - 4) as usize)] == qrcode::Color::Dark;
            image::Luma([if dark { 0 } else { 255 }])
        });
        let mut png = std::io::Cursor::new(Vec::new());
        image.write_to(&mut png, image::ImageFormat::Png).unwrap();
        assert_eq!(
            super::recognize(png.get_ref()).unwrap(),
            "ST local plugin test"
        );
        if let Some(path) = std::env::var_os("ST_QR_FIXTURE") {
            std::fs::write(path, png.get_ref()).unwrap();
        }
    }
}
