//! Decode guest images into bounded, straight-alpha RGBA8 pixels.

use std::io::{self, Cursor, Write};

use png::{BitDepth, ColorType, Decoder, Encoder, Limits, Transformations};

const SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
pub const MAX_ICON_BYTES: usize = 4 * 1024 * 1024;
const MAX_ICON_EDGE: u32 = 1024;
const MAX_CLIPBOARD_EDGE: u32 = 8192;
const MAX_CLIPBOARD_PIXELS: u32 = 16 * 1024 * 1024;

pub struct Rgba {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

#[must_use]
pub fn decode_icon(bytes: &[u8]) -> Option<Rgba> {
    if bytes.len() > MAX_ICON_BYTES {
        return None;
    }
    decode(bytes, MAX_ICON_EDGE, MAX_ICON_EDGE * MAX_ICON_EDGE)
}

/// Rebuild a static PNG without guest chunks or metadata.
#[must_use]
pub fn clean_clipboard(bytes: &[u8], max_bytes: usize) -> Option<Vec<u8>> {
    if bytes.len() > max_bytes {
        return None;
    }
    let rgba = decode(bytes, MAX_CLIPBOARD_EDGE, MAX_CLIPBOARD_PIXELS)?;
    let mut output = BoundedPng {
        bytes: Vec::new(),
        limit: max_bytes,
    };
    let mut encoder = Encoder::new(&mut output, rgba.width, rgba.height);
    encoder.set_color(ColorType::Rgba);
    encoder.set_depth(BitDepth::Eight);
    let mut writer = encoder.write_header().ok()?;
    writer.write_image_data(&rgba.pixels).ok()?;
    writer.finish().ok()?;
    Some(output.bytes)
}

struct BoundedPng {
    bytes: Vec<u8>,
    limit: usize,
}

impl Write for BoundedPng {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > self.limit - self.bytes.len() {
            return Err(io::Error::other("PNG exceeds clipboard limit"));
        }
        self.bytes.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn decode(bytes: &[u8], max_edge: u32, max_pixels: u32) -> Option<Rgba> {
    if !bytes.starts_with(SIGNATURE) || bytes.get(8..16)? != b"\0\0\0\rIHDR" {
        return None;
    }
    let width = u32::from_be_bytes(bytes.get(16..20)?.try_into().ok()?);
    let height = u32::from_be_bytes(bytes.get(20..24)?.try_into().ok()?);
    let pixels = width.checked_mul(height)?;
    if pixels == 0 || width > max_edge || height > max_edge || pixels > max_pixels {
        return None;
    }
    let rgba_bytes = usize::try_from(pixels.checked_mul(4)?).ok()?;

    let mut decoder = Decoder::new_with_limits(
        Cursor::new(bytes),
        Limits {
            bytes: 8 * 1024 * 1024,
        },
    );
    decoder.set_ignore_text_chunk(true);
    decoder.set_ignore_iccp_chunk(true);
    decoder.set_transformations(Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().ok()?;
    if reader.info().animation_control.is_some() {
        return None;
    }
    let size = reader.output_buffer_size()?;
    if size > rgba_bytes {
        return None;
    }
    let mut buffer = vec![0; size];
    let frame = reader.next_frame(&mut buffer).ok()?;
    reader.finish().ok()?; // Require a complete image through IEND.
    if frame.width != width || frame.height != height || frame.bit_depth != BitDepth::Eight {
        return None;
    }
    buffer.truncate(frame.buffer_size());
    let pixels = match frame.color_type {
        ColorType::Rgba => buffer,
        ColorType::Rgb => buffer
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|&[r, g, b]| [r, g, b, 255])
            .collect(),
        ColorType::GrayscaleAlpha => buffer
            .as_chunks::<2>()
            .0
            .iter()
            .flat_map(|&[l, a]| [l, l, l, a])
            .collect(),
        ColorType::Grayscale => buffer.into_iter().flat_map(|p| [p, p, p, 255]).collect(),
        ColorType::Indexed => return None, // EXPAND handles palettes.
    };
    (pixels.len() == rgba_bytes).then_some(Rgba {
        width,
        height,
        pixels,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Vec<u8> {
        let mut png = Vec::new();
        let mut encoder = Encoder::new(&mut png, 2, 1);
        encoder.set_color(ColorType::GrayscaleAlpha);
        encoder
            .add_text_chunk("Title".into(), "guest data".into())
            .unwrap();
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&[42, 128, 0, 255]).unwrap();
        writer.finish().unwrap();
        png
    }

    #[test]
    fn accepts_png_and_reencodes_only_pixels() {
        let png = sample();
        let rgba = decode_icon(&png).unwrap();
        assert_eq!((rgba.width, rgba.height), (2, 1));
        assert_eq!(rgba.pixels, [42, 42, 42, 128, 0, 0, 0, 255]);
        let clean = clean_clipboard(&png, MAX_ICON_BYTES).unwrap();
        assert_eq!(decode_icon(&clean).unwrap().pixels, rgba.pixels);
        assert!(!clean.windows(4).any(|chunk| chunk == b"tEXt"));
    }

    #[test]
    fn rejects_other_formats_bad_dimensions_and_truncated_pngs() {
        for other in [b"%PDF-".as_slice(), b"GIF89a", b"II*\0", b"<svg>"] {
            assert!(decode_icon(other).is_none());
        }
        let png = sample();
        for end in 0..png.len() {
            assert!(decode_icon(&png[..end]).is_none(), "accepted {end} bytes");
        }
        let mut huge = Vec::new();
        Encoder::new(&mut huge, 20_000, 20_000)
            .write_header()
            .unwrap();
        assert!(decode_icon(&huge).is_none());
        assert!(decode(&huge, MAX_CLIPBOARD_EDGE, MAX_CLIPBOARD_PIXELS).is_none());
    }
}
