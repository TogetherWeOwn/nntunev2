//! Cover dominant colour, computed once when a release's 250 px front cover
//! is written to the cache. Reads only return the stored value.

use image::{DynamicImage, GenericImageView};

/// Sample grid side: at most `GRID * GRID` pixels, whatever the decoded
/// dimensions.
const GRID: u32 = 64;
const ALPHA_FLOOR: u8 = 128;

/// Pixel coordinates of a bounded, evenly spaced grid over the image.
fn grid(width: u32, height: u32) -> impl Iterator<Item = (u32, u32)> {
    let columns = width.min(GRID);
    let rows = height.min(GRID);
    (0..rows).flat_map(move |row| {
        let y = (u64::from(row) * u64::from(height) / u64::from(rows)) as u32;
        (0..columns).map(move |column| {
            let x = (u64::from(column) * u64::from(width) / u64::from(columns)) as u32;
            (x, y)
        })
    })
}

/// The mean colour of the most populated 3-bit-per-channel bucket of a
/// bounded sample. Ties go to the lowest bucket, so the result is
/// deterministic. `None` when no sampled pixel is mostly opaque.
pub(super) fn dominant(image: &DynamicImage) -> Option<String> {
    let (width, height) = image.dimensions();
    if width == 0 || height == 0 {
        return None;
    }
    let mut buckets = [[0u32; 4]; 512];
    for (x, y) in grid(width, height) {
        let [r, g, b, a] = image.get_pixel(x, y).0;
        if a < ALPHA_FLOOR {
            continue;
        }
        let index = usize::from(r >> 5) << 6 | usize::from(g >> 5) << 3 | usize::from(b >> 5);
        let bucket = &mut buckets[index];
        bucket[0] += 1;
        bucket[1] += u32::from(r);
        bucket[2] += u32::from(g);
        bucket[3] += u32::from(b);
    }
    let [count, r, g, b] = buckets
        .iter()
        .rev()
        .max_by_key(|bucket| bucket[0])
        .copied()
        .filter(|bucket| bucket[0] > 0)?;
    let mean = |sum: u32| (sum + count / 2) / count;
    Some(format!("#{:02x}{:02x}{:02x}", mean(r), mean(g), mean(b)))
}

/// A stored value is served only if it is exactly `#rrggbb`.
pub(super) fn valid(value: &str) -> bool {
    value.len() == 7
        && value.starts_with('#')
        && value[1..]
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use image::{ImageFormat, Rgba, RgbaImage};
    use std::io::Cursor;

    const MAX_SAMPLES: u32 = GRID * GRID;

    pub fn encode(image: &RgbaImage, format: ImageFormat) -> Vec<u8> {
        let mut bytes = Cursor::new(Vec::new());
        match format {
            ImageFormat::Jpeg => DynamicImage::ImageRgba8(image.clone())
                .to_rgb8()
                .write_to(&mut bytes, format)
                .unwrap(),
            _ => image.write_to(&mut bytes, format).unwrap(),
        }
        bytes.into_inner()
    }

    fn split(width: u32, left: [u8; 4], right: [u8; 4], cut: u32) -> DynamicImage {
        DynamicImage::ImageRgba8(RgbaImage::from_fn(width, width, |x, _| {
            Rgba(if x < cut { left } else { right })
        }))
    }

    #[test]
    fn solid_and_majority_colours_are_exact_and_deterministic() {
        let solid = split(250, [0x12, 0x34, 0x56, 255], [0x12, 0x34, 0x56, 255], 0);
        assert_eq!(dominant(&solid).as_deref(), Some("#123456"));
        let mostly_blue = split(250, [200, 30, 30, 255], [20, 40, 220, 255], 75);
        assert_eq!(dominant(&mostly_blue).as_deref(), Some("#1428dc"));
        for _ in 0..3 {
            assert_eq!(dominant(&mostly_blue).as_deref(), Some("#1428dc"));
        }
    }

    #[test]
    fn equal_halves_break_ties_towards_the_lower_bucket() {
        let halves = split(250, [250, 250, 250, 255], [5, 5, 5, 255], 125);
        assert_eq!(dominant(&halves).as_deref(), Some("#050505"));
    }

    #[test]
    fn transparent_or_empty_images_have_no_colour() {
        let clear = split(250, [255, 0, 0, 0], [255, 0, 0, 10], 100);
        assert_eq!(dominant(&clear), None);
        assert_eq!(dominant(&DynamicImage::new_rgba8(0, 0)), None);
    }

    #[test]
    fn sampling_is_bounded_for_any_shape() {
        for (width, height) in [(250, 250), (1, 1), (8_000, 1), (1, 8_000), (2_828, 2_828)] {
            let points: Vec<_> = grid(width, height).collect();
            assert!(points.len() as u32 <= MAX_SAMPLES);
            assert!(points.iter().all(|&(x, y)| x < width && y < height));
        }
        assert_eq!(grid(250, 250).count() as u32, MAX_SAMPLES);
    }

    #[test]
    fn lossy_fixture_keeps_a_close_colour() {
        let base = RgbaImage::from_pixel(250, 250, Rgba([180, 60, 90, 255]));
        let bytes = encode(&base, ImageFormat::Jpeg);
        let decoded = image::load_from_memory(&bytes).unwrap();
        let colour = dominant(&decoded).unwrap();
        let channel = |i: usize| i32::from_str_radix(&colour[i..i + 2], 16).unwrap();
        for (i, expected) in [(1, 180), (3, 60), (5, 90)] {
            assert!((channel(i) - expected).abs() <= 4, "{colour}");
        }
    }

    #[test]
    fn only_lowercase_six_digit_hex_is_valid() {
        assert!(valid("#00ff7a"));
        for bad in ["#00FF7A", "00ff7a", "#00ff7", "#00ff7a0", "#00fg7a", ""] {
            assert!(!valid(bad), "{bad}");
        }
    }
}
