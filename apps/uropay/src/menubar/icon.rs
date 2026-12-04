//! Menu-bar glyph, drawn in code: a bold "U" in black with alpha.
//!
//! It is handed to macOS as a *template* image, so the system recolors it for light and dark
//! menu bars. No image file in the repository, no decoder dependency.

/// Side of the square bitmap, in pixels (22 pt at 2x).
pub const SIZE: u32 = 44;

/// Supersampling per axis, for smooth edges.
const SAMPLES: u32 = 4;

/// RGBA pixels of the glyph, `SIZE * SIZE * 4` bytes.
#[must_use]
pub fn rgba() -> Vec<u8> {
    let mut pixels = Vec::with_capacity((SIZE * SIZE * 4) as usize);
    for y in 0..SIZE {
        for x in 0..SIZE {
            let mut covered = 0u32;
            for sy in 0..SAMPLES {
                for sx in 0..SAMPLES {
                    // Sample centers in 1/(2*SAMPLES) pixel units, kept in integers.
                    let px = (x * SAMPLES + sx) * 2 + 1;
                    let py = (y * SAMPLES + sy) * 2 + 1;
                    if inside(px, py) {
                        covered += 1;
                    }
                }
            }
            let alpha = covered * 255 / (SAMPLES * SAMPLES);
            pixels.extend_from_slice(&[0, 0, 0, u8::try_from(alpha).unwrap_or(u8::MAX)]);
        }
    }
    pixels
}

/// Whether a point, in units of `1 / (2 * SAMPLES)` pixel, lies inside the "U".
fn inside(px: u32, py: u32) -> bool {
    let unit = 2 * SAMPLES;
    let x = i64::from(px);
    let y = i64::from(py);
    let u = i64::from(unit);

    // Geometry in pixels: stems at x 9..17 and 27..35 from y 6 down to y 24, then a half ring
    // around (22, 24) with radii 5 and 13.
    let (left_a, left_b, right_a, right_b) = (9 * u, 17 * u, 27 * u, 35 * u);
    let (top, bend) = (6 * u, 24 * u);
    let (cx, cy) = (22 * u, 24 * u);
    let (inner, outer) = (5 * u, 13 * u);

    if (top..bend).contains(&y) {
        return (left_a..left_b).contains(&x) || (right_a..right_b).contains(&x);
    }
    if y >= bend {
        let d2 = (x - cx).pow(2) + (y - cy).pow(2);
        return d2 >= inner.pow(2) && d2 < outer.pow(2);
    }
    false
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::{rgba, SIZE};

    #[test]
    fn the_bitmap_has_the_declared_size_and_is_not_empty() {
        let pixels = rgba();
        assert_eq!(pixels.len(), (SIZE * SIZE * 4) as usize);
        let opaque = pixels.chunks(4).filter(|px| px[3] == 255).count();
        let clear = pixels.chunks(4).filter(|px| px[3] == 0).count();
        assert!(opaque > 100, "glyph too thin: {opaque}");
        assert!(clear > opaque, "glyph fills the square: {clear}");
        // Template image: only alpha carries the shape.
        assert!(pixels.chunks(4).all(|px| px[..3] == [0, 0, 0]));
    }
}
