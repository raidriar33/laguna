//! Writes the executable's icon, drawn by the app itself, as an .ico of PNGs:
//! `cargo run --example icon -- packaging/windows/laguna.ico`
//! A path ending in .png gets one 1024-pixel picture instead.

use std::io::Cursor;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args().nth(1).ok_or("give the path to write")?;
    if path.ends_with(".png") {
        let picture = image::RgbaImage::from_raw(1024, 1024, spotifast::util::app_icon_rgba(1024))
            .ok_or("a picture of the wrong size")?;
        picture.save_with_format(path, image::ImageFormat::Png)?;
        return Ok(());
    }
    let sizes = [16usize, 20, 24, 32, 40, 48, 64, 128, 256];
    let mut pictures = Vec::new();
    for size in sizes {
        let rgba = spotifast::util::app_icon_rgba(size);
        let picture = image::RgbaImage::from_raw(size as u32, size as u32, rgba)
            .ok_or("a picture of the wrong size")?;
        let mut png = Vec::new();
        picture.write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)?;
        pictures.push(png);
    }
    let mut ico = Vec::new();
    for value in [0u16, 1, sizes.len() as u16] {
        ico.extend(value.to_le_bytes());
    }
    let mut offset = 6 + 16 * sizes.len() as u32;
    for (size, png) in sizes.iter().zip(&pictures) {
        // 256 is written as 0.
        ico.extend([*size as u8, *size as u8, 0, 0]);
        ico.extend(1u16.to_le_bytes());
        ico.extend(32u16.to_le_bytes());
        ico.extend((png.len() as u32).to_le_bytes());
        ico.extend(offset.to_le_bytes());
        offset += png.len() as u32;
    }
    for png in &pictures {
        ico.extend(png);
    }
    std::fs::write(path, ico)?;
    Ok(())
}
