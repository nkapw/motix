//! Penulis PNG terkompresi berbasis crate `png` (pure Rust) untuk keluaran `motion frame`.
//! Menghasilkan file PNG RGBA 8-bit yang 20×–50× lebih kecil dari PNG tanpa kompresi.

use std::fs::File;
use std::io::BufWriter;

pub fn tulis_png(
    path: &str,
    width: u32,
    height: u32,
    rgba: &[u8],
) -> Result<(), String> {
    let diharapkan = (width as usize) * (height as usize) * 4;
    if rgba.len() != diharapkan {
        return Err(format!(
            "ukuran buffer PNG tidak cocok: dapat {} byte, harus {} byte ({width}x{height} RGBA)",
            rgba.len(),
            diharapkan
        ));
    }

    let file = File::create(path).map_err(|e| format!("tidak bisa membuat '{path}': {e}"))?;
    let w = BufWriter::new(file);
    let mut encoder = png::Encoder::new(w, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::Fast);

    let mut writer = encoder
        .write_header()
        .map_err(|e| format!("gagal menulis header PNG '{path}': {e}"))?;
    writer
        .write_image_data(rgba)
        .map_err(|e| format!("gagal menulis piksel PNG '{path}': {e}"))?;
    writer
        .finish()
        .map_err(|e| format!("gagal menutup PNG '{path}': {e}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn png_terkompresi_valid_dan_bisa_didecode_ulang() {
        let path = std::env::temp_dir()
            .join(format!("motion-png-test-{}.png", std::process::id()));
        let path_str = path.to_string_lossy().into_owned();
        let data = vec![12u8, 34, 56, 255, 78, 90, 123, 255, 1, 2, 3, 255, 4, 5, 6, 255];
        tulis_png(&path_str, 2, 2, &data).expect("tulis png");

        let decoder = png::Decoder::new(std::io::BufReader::new(File::open(&path).unwrap()));
        let mut reader = decoder.read_info().unwrap();
        let mut buf = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut buf).unwrap();
        assert_eq!((info.width, info.height), (2, 2));
        assert_eq!(&buf[..info.buffer_size()], &data[..]);

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn buffer_ukuran_salah_ditolak() {
        assert!(tulis_png("/tmp/tidak-dibuat.png", 4, 4, &[0u8; 8]).is_err());
    }
}
