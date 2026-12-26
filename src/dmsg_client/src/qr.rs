//! Bounded QR rendering and image reading. A QR code transports text, never authority.
use base64::{Engine, engine::general_purpose::STANDARD};
use dmsg_types::{Error, Result, ensure};

/// A PNG data URL with a four-module quiet zone. Oversized tokens retain
/// their text/share transport instead of using a different protocol.
///
/// # Errors
/// Returns `QuotaExceeded` if the data does not fit a QR code.
pub fn png_data(text: &str) -> Result<String> {
    ensure(text.len() <= 4096, Error::QuotaExceeded)?;
    let code = qrcode::QrCode::new(text.as_bytes())
        .or_else(|_| {
            qrcode::QrCode::with_error_correction_level(text.as_bytes(), qrcode::EcLevel::L)
        })
        .map_err(|_| Error::QuotaExceeded)?;
    let width = code.width();
    let colors = code.to_colors();
    let scale = 6;
    let image = image::GrayImage::from_fn(
        ((width + 8) * scale) as u32,
        ((width + 8) * scale) as u32,
        |x, y| {
            let (x, y) = (x as usize / scale, y as usize / scale);
            image::Luma([
                if x >= 4
                    && y >= 4
                    && x < width + 4
                    && y < width + 4
                    && colors[(y - 4) * width + x - 4] == qrcode::Color::Dark
                {
                    0
                } else {
                    255
                },
            ])
        },
    );
    let mut output = std::io::Cursor::new(Vec::new());
    image
        .write_to(&mut output, image::ImageFormat::Png)
        .map_err(|_| Error::IntegrityFailed)?;
    Ok(format!(
        "data:image/png;base64,{}",
        STANDARD.encode(output.into_inner())
    ))
}

/// Largest image decoded by a QR reader.
const MAX_PIXELS: u64 = 40_000_000;

/// Largest camera luminance frame accepted directly by [`scan_luma`].
const MAX_LUMA_PIXELS: u64 = 4_000_000;

fn decode_grid(
    width: usize,
    height: usize,
    pixel: impl FnMut(usize, usize) -> u8,
) -> Option<String> {
    let mut prepared = rqrr::PreparedImage::prepare_from_greyscale(width, height, pixel);
    prepared
        .detect_grids()
        .into_iter()
        .find_map(|grid| grid.decode().ok().map(|(_, text)| text))
}

fn box2x2(pixels: &[u8], stride: usize, x: usize, y: usize) -> u8 {
    let row0 = (y * 2) * stride + x * 2;
    let row1 = row0 + stride;
    let sum = u16::from(pixels[row0])
        + u16::from(pixels[row0 + 1])
        + u16::from(pixels[row1])
        + u16::from(pixels[row1 + 1]);
    (sum >> 2) as u8
}

fn box_scale(pixels: &[u8], stride: usize, x: usize, y: usize, step: usize) -> u8 {
    let mut sum = 0u32;
    let base_y = y * step;
    let base_x = x * step;
    for dy in 0..step {
        let row = (base_y + dy) * stride + base_x;
        for dx in 0..step {
            sum += u32::from(pixels[row + dx]);
        }
    }
    (sum / (step * step) as u32) as u8
}

fn decode_luma(width: usize, height: usize, pixels: &[u8]) -> Result<String> {
    // 1. Direct full-resolution dark-on-light pass (fast path for clean frames).
    if let Some(text) = decode_grid(width, height, |x, y| pixels[y * width + x]) {
        return Ok(text);
    }

    // 2. 2x2 box-averaged pass smooths LCD screen moire, grain and large codes.
    let half = width >= 480 && height >= 480;
    let (hw, hh) = (width / 2, height / 2);
    if half && let Some(text) = decode_grid(hw, hh, |x, y| box2x2(pixels, width, x, y)) {
        return Ok(text);
    }

    // 3. Large static photos (>2400px) benefit from a 4x box-averaged pass.
    if width.max(height) > 2400 && width >= 960 && height >= 960 {
        let (qw, qh) = (width / 4, height / 4);
        if let Some(text) = decode_grid(qw, qh, |x, y| box_scale(pixels, width, x, y, 4)) {
            return Ok(text);
        }
    }

    // 4. Center crop tightens rqrr's horizontal adaptive threshold window when a
    // small QR card sits inside a dark-themed monitor or busy background.
    let short_side = width.min(height);
    let side = short_side * 3 / 4;
    let crop = short_side >= 320 && (side < width || side < height);
    let (x0, y0) = ((width - side) / 2, (height - side) / 2);
    if crop && let Some(text) = decode_grid(side, side, |x, y| pixels[(y0 + y) * width + (x0 + x)])
    {
        return Ok(text);
    }

    // 5. Inverted (light-on-dark) fallbacks for dark-mode QR displays.
    if half && let Some(text) = decode_grid(hw, hh, |x, y| 255 - box2x2(pixels, width, x, y)) {
        return Ok(text);
    }
    if (width as u64) * (height as u64) <= MAX_LUMA_PIXELS
        && let Some(text) = decode_grid(width, height, |x, y| 255 - pixels[y * width + x])
    {
        return Ok(text);
    }
    if crop
        && let Some(text) =
            decode_grid(side, side, |x, y| 255 - pixels[(y0 + y) * width + (x0 + x)])
    {
        return Ok(text);
    }

    Err(Error::NotFound)
}

/// The text of the first readable QR code in an image (PNG, JPEG, GIF or
/// WebP), such as an `otpauth://` URI.
///
/// # Errors
/// Returns `Error::InvalidInput("image")` for an unreadable or oversized
/// image and `Error::NotFound` when no QR code reads.
pub fn scan(image: &[u8]) -> Result<String> {
    let invalid = || Error::InvalidInput("image".into());
    let reader = image::ImageReader::new(std::io::Cursor::new(image))
        .with_guessed_format()
        .map_err(|_| invalid())?;
    let (width, height) = reader.into_dimensions().map_err(|_| invalid())?;
    ensure(
        u64::from(width) * u64::from(height) <= MAX_PIXELS,
        invalid(),
    )?;
    let luma = image::load_from_memory(image)
        .map_err(|_| invalid())?
        .to_luma8();
    decode_luma(luma.width() as usize, luma.height() as usize, luma.as_raw())
}

/// Decode a bounded camera luminance frame without encoding an intermediate
/// image. The frame is text transport only and cannot approve an operation.
///
/// # Errors
/// Invalid dimensions, more than four million pixels, or an unreadable code
/// are rejected before or during bounded image analysis.
pub fn scan_luma(width: u32, height: u32, pixels: &[u8]) -> Result<String> {
    let count = u64::from(width) * u64::from(height);
    ensure(
        width > 0 && height > 0 && count <= MAX_LUMA_PIXELS && count == pixels.len() as u64,
        Error::InvalidInput("QR frame".into()),
    )?;
    decode_luma(width as usize, height as usize, pixels)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pairing_text_round_trips_without_a_wrapper() {
        let text = "dmsg-device-request-fixture";
        let uri = png_data(text).unwrap();
        let bytes = STANDARD
            .decode(uri.strip_prefix("data:image/png;base64,").unwrap())
            .unwrap();
        let image = image::load_from_memory(&bytes).unwrap().into_luma8();
        let mut image = rqrr::PreparedImage::prepare_from_greyscale(
            image.width() as usize,
            image.height() as usize,
            |x, y| image.get_pixel(x as u32, y as u32)[0],
        );
        let grids = image.detect_grids();
        assert_eq!(grids.len(), 1);
        assert_eq!(grids[0].decode().unwrap().1, text);
        assert_eq!(png_data(&"x".repeat(4097)), Err(Error::QuotaExceeded));
    }

    #[test]
    fn camera_frames_round_trip_and_reject_mismatched_or_oversized_buffers() {
        let text = "dmsg-device-request-fixture";
        let uri = png_data(text).unwrap();
        let bytes = STANDARD.decode(uri.split_once(',').unwrap().1).unwrap();
        let frame = image::load_from_memory(&bytes).unwrap().into_luma8();
        assert_eq!(
            scan_luma(frame.width(), frame.height(), frame.as_raw()).unwrap(),
            text
        );
        assert!(scan_luma(0, 10, &[]).is_err());
        assert!(scan_luma(2, 2, &[0; 3]).is_err());
        assert!(scan_luma(u32::MAX, u32::MAX, &[0]).is_err());
        assert!(scan_luma(2001, 2000, &[0]).is_err());
    }

    #[test]
    fn camera_frames_decode_rotated_and_inverted_totp_codes() {
        let text = "otpauth://totp/dMsg:vlad@example.test?secret=JBSWY3DPEHPK3PXP&issuer=dMsg";
        let uri = png_data(text).unwrap();
        let bytes = STANDARD.decode(uri.split_once(',').unwrap().1).unwrap();
        let frame = image::load_from_memory(&bytes).unwrap().into_luma8();
        let (w, h) = (frame.width() as usize, frame.height() as usize);
        let raw = frame.as_raw();

        // 90° clockwise rotation (landscape camera sensor held in portrait).
        let mut rot90 = vec![255u8; w * h];
        for y in 0..h {
            for x in 0..w {
                rot90[x * h + (h - 1 - y)] = raw[y * w + x];
            }
        }
        assert_eq!(scan_luma(h as u32, w as u32, &rot90).unwrap(), text);

        // 180° rotation.
        let rot180: Vec<u8> = raw.iter().rev().copied().collect();
        assert_eq!(scan_luma(w as u32, h as u32, &rot180).unwrap(), text);

        // Inverted polarity (white modules on dark-mode page).
        let inverted: Vec<u8> = raw.iter().map(|&p| 255 - p).collect();
        assert_eq!(scan_luma(w as u32, h as u32, &inverted).unwrap(), text);
    }

    #[test]
    fn camera_frames_decode_embedded_dark_screen_and_moire_qr() {
        let text = "otpauth://totp/Example:user@example.com?secret=MFRGGZDFMZTWQ2LK&issuer=Example";
        let uri = png_data(text).unwrap();
        let bytes = STANDARD.decode(uri.split_once(',').unwrap().1).unwrap();
        let qr = image::load_from_memory(&bytes).unwrap().into_luma8();
        let (qw, qh) = (qr.width() as usize, qr.height() as usize);

        // Place an inverted QR code centered inside a 1280x960 dark-mode monitor frame
        // with subtle subpixel-style checkerboard ripple to exercise downscale + crop + invert.
        let (fw, fh) = (1280usize, 960usize);
        let mut frame = vec![24u8; fw * fh];
        let x0 = (fw - qw) / 2;
        let y0 = (fh - qh) / 2;
        for y in 0..qh {
            for x in 0..qw {
                let p = 255 - qr.get_pixel(x as u32, y as u32)[0];
                let ripple = if (x + y) % 2 == 0 { 16i16 } else { -16i16 };
                let noisy = (i16::from(p) + ripple).clamp(0, 255) as u8;
                frame[(y0 + y) * fw + (x0 + x)] = noisy;
            }
        }
        assert_eq!(scan_luma(fw as u32, fh as u32, &frame).unwrap(), text);
    }
}
