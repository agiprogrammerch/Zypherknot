//! Pairing QR: the `zypherknot://pair?...` URI as a scannable image.
//!
//! The daemon mints the pairing URI (`{"cmd":"offer"}`); the Android client
//! already parses that same URI from a pasted link (see `PairingLinkParser`).
//! Rendering it as a QR closes the loop: the phone scans it, nothing is typed.
//!
//! The encoder is pure Rust (`qrcode`), so the image is built as a plain RGBA
//! buffer and handed to GTK as a `gdk::MemoryTexture` — no extra shared
//! library in the package, and the buffer is unit-testable without a display.

use gtk::gdk::prelude::*;
use gtk::prelude::*;

/// One rendered QR code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QrImage {
    /// RGBA8 pixels, row-major, `size * size` pixels.
    pub pixels: Vec<u8>,
    /// Width and height in pixels (the image is square).
    pub size: usize,
    /// Modules (QR cells) per side, including the quiet zone.
    pub modules: usize,
}

impl QrImage {
    /// Pixel at (`x`, `y`), as RGBA (used by the tests to check the render).
    #[cfg(test)]
    pub fn pixel(&self, x: usize, y: usize) -> Option<[u8; 4]> {
        if x >= self.size || y >= self.size {
            return None;
        }
        let offset = (y * self.size + x) * 4;
        Some([
            self.pixels[offset],
            self.pixels[offset + 1],
            self.pixels[offset + 2],
            self.pixels[offset + 3],
        ])
    }

    /// A GTK texture for this image (opaque white background, black modules).
    pub fn texture(&self) -> gtk::gdk::Texture {
        let bytes = glib::Bytes::from_owned(self.pixels.clone());
        gtk::gdk::MemoryTexture::new(
            self.size as i32,
            self.size as i32,
            gtk::gdk::MemoryFormat::R8g8b8a8,
            &bytes,
            4 * self.size,
        )
        .upcast()
    }

    /// A picture widget showing this image.
    pub fn picture(&self) -> gtk::Picture {
        let picture = gtk::Picture::new();
        picture.set_paintable(Some(&self.texture()));
        picture.set_can_shrink(false);
        picture.set_size_request(self.size as i32, self.size as i32);
        picture
    }
}

/// Render `text` as a QR image with a quiet zone of `quiet` modules.
///
/// Returns `None` when the payload does not fit a QR code (the pairing URI is
/// far below that limit, so a `None` here would be a daemon bug, not a user
/// error).
pub fn render(text: &str, scale: usize, quiet: usize) -> Option<QrImage> {
    if scale == 0 {
        return None;
    }
    let code =
        qrcode::QrCode::with_error_correction_level(text.as_bytes(), qrcode::EcLevel::M).ok()?;
    let side = code.width();
    let modules = code.to_colors();
    let total = side + 2 * quiet;
    let size = total * scale;

    let mut pixels = vec![255u8; size * size * 4];
    for (row, line) in modules.chunks(side).enumerate() {
        for (column, module) in line.iter().enumerate() {
            if *module != qrcode::Color::Dark {
                continue;
            }
            let x0 = (column + quiet) * scale;
            let y0 = (row + quiet) * scale;
            for y in y0..y0 + scale {
                let row_start = y * size * 4;
                for x in x0..x0 + scale {
                    let offset = row_start + x * 4;
                    pixels[offset] = 0;
                    pixels[offset + 1] = 0;
                    pixels[offset + 2] = 0;
                    pixels[offset + 3] = 255;
                }
            }
        }
    }
    Some(QrImage {
        pixels,
        size,
        modules: total,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A pairing URI, exactly as the daemon mints it.
    const PAIR_URI: &str = "zypherknot://pair?h=192.168.0.112&p=47891&fp=e3b0c44298fc1c14&c=123456";

    /// Write an image as a 24-bit BMP (no compression, no crate dependency).
    ///
    /// Used by `dump_pairing_qr_for_optical_check`, which hands the file to an
    /// external QR decoder so "the pixels look like a QR" is never confused
    /// with "a phone can scan it".
    fn write_bmp(image: &QrImage, path: &std::path::Path) -> std::io::Result<()> {
        use std::io::Write;
        let width = image.size as u32;
        let height = image.size as u32;
        let row_bytes = width * 3;
        let padded = (row_bytes + 3) & !3;
        let data_len = padded * height;
        let file_len = 54 + data_len;

        let mut out = Vec::with_capacity(file_len as usize);
        out.extend_from_slice(b"BM");
        out.extend_from_slice(&file_len.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&54u32.to_le_bytes());
        out.extend_from_slice(&40u32.to_le_bytes());
        out.extend_from_slice(&width.to_le_bytes());
        out.extend_from_slice(&height.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&24u16.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&data_len.to_le_bytes());
        out.extend_from_slice(&2835u32.to_le_bytes());
        out.extend_from_slice(&2835u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        // BMP stores rows bottom-up, BGR order, 4-byte aligned.
        for y in (0..image.size).rev() {
            let mut row = Vec::with_capacity(padded as usize);
            for x in 0..image.size {
                let pixel = image.pixel(x, y).expect("inside the image");
                row.extend_from_slice(&[pixel[2], pixel[1], pixel[0]]);
            }
            while row.len() < padded as usize {
                row.push(0);
            }
            out.extend_from_slice(&row);
        }
        let mut file = std::fs::File::create(path)?;
        file.write_all(&out)
    }

    #[test]
    fn renders_a_square_image_with_a_quiet_zone() {
        let image = render(PAIR_URI, 4, 2).expect("pairing URI must fit a QR code");
        assert_eq!(image.pixels.len(), image.size * image.size * 4);
        assert!(image.modules >= 33, "a version-3-ish code for ~70 chars");
        assert_eq!(image.size, image.modules * 4);
    }

    #[test]
    fn has_white_background_and_dark_modules() {
        let image = render(PAIR_URI, 3, 1).expect("renders");
        let corner = image.pixel(0, 0).expect("top-left is inside");
        assert_eq!(corner, [255, 255, 255, 255], "quiet zone stays white");
        let dark = (0..image.size)
            .flat_map(|y| (0..image.size).map(move |x| (x, y)))
            .map(|(x, y)| image.pixel(x, y).expect("inside"))
            .filter(|p| p[0] == 0)
            .count();
        assert!(dark > 100, "the payload must actually mark modules: {dark}");
    }

    #[test]
    fn a_zero_scale_is_refused_rather_than_panicking() {
        assert!(render(PAIR_URI, 0, 2).is_none());
    }

    #[test]
    fn an_overlong_payload_fails_honestly() {
        // Far past the largest QR capacity (version 40, EC level M).
        let giant = "z".repeat(10_000);
        assert!(render(&giant, 4, 2).is_none());
    }

    /// Offline parity check: dump the pairing QR where an external decoder
    /// can read it (`ZK_QR_DUMP=/tmp/pair.bmp cargo test -p zypherknot-ui qr::`).
    /// CI leaves this off: it is a manual, eyes-on verification step.
    #[test]
    fn dump_pairing_qr_for_optical_check() {
        let Ok(path) = std::env::var("ZK_QR_DUMP") else {
            return;
        };
        let image = render(PAIR_URI, 8, 2).expect("renders");
        write_bmp(&image, std::path::Path::new(&path)).expect("write the dump");
    }

    #[test]
    fn different_payloads_render_different_images() {
        let a = render(PAIR_URI, 4, 1).expect("a");
        let b = render("zypherknot://pair?h=other&p=47891&fp=", 4, 1).expect("b");
        assert_ne!(a.pixels, b.pixels);
    }
}