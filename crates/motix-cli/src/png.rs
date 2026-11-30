//! Compressed 8-bit RGBA PNG writer backed by the pure-Rust `png` crate
//! for `motix frame` output.

use std::fs::File;
use std::io::BufWriter;

pub fn write_png(path: &str, width: u32, height: u32, rgba: &[u8]) -> Result<(), String> {
    let expected = (width as usize) * (height as usize) * 4;
    if rgba.len() != expected {
        return Err(format!(
            "PNG buffer size mismatch: got {} bytes, expected {expected} bytes ({width}x{height} RGBA)",
            rgba.len()
        ));
    }

    let file = File::create(path).map_err(|e| format!("cannot create '{path}': {e}"))?;
    let w = BufWriter::new(file);
    let mut encoder = png::Encoder::new(w, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::Fast);

    let mut writer = encoder
        .write_header()
        .map_err(|e| format!("failed to write PNG header '{path}': {e}"))?;
    writer
        .write_image_data(rgba)
        .map_err(|e| format!("failed to write PNG pixels '{path}': {e}"))?;
    writer
        .finish()
        .map_err(|e| format!("failed to finalize PNG '{path}': {e}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compressed_png_roundtrips_cleanly() {
        let path = std::env::temp_dir()
            .join(format!("motix-png-test-{}.png", std::process::id()));
        let path_str = path.to_string_lossy().into_owned();
        let data = vec![12u8, 34, 56, 255, 78, 90, 123, 255, 1, 2, 3, 255, 4, 5, 6, 255];
        write_png(&path_str, 2, 2, &data).expect("write png");

        let decoder = png::Decoder::new(std::io::BufReader::new(File::open(&path).unwrap()));
        let mut reader = decoder.read_info().unwrap();
        let mut buf = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut buf).unwrap();
        assert_eq!((info.width, info.height), (2, 2));
        assert_eq!(&buf[..info.buffer_size()], &data[..]);

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn rejects_invalid_buffer_size() {
        assert!(write_png("/tmp/not-created.png", 4, 4, &[0u8; 8]).is_err());
    }
}
