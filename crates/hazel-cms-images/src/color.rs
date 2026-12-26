//! Colour profiles: variants are sRGB, whatever the original is in.
//!
//! An original keeps its profile, and a browser reads it. A variant has none, so its colours are converted; left as they
//! are, those of a photo in Display P3 or Adobe RGB would come out pale.

use image::DynamicImage;
use moxcms::{ColorProfile, DataColorSpace, Layout, TransformOptions};

/// `img` (RGB or RGBA with 8 bits) from the profile `icc` to sRGB. It stays as it is without a profile, with one that
/// cannot be read or is not for RGB (a decoder has made RGB of CMYK already), and with sRGB's own.
pub(crate) fn to_srgb(img: &mut DynamicImage, icc: Option<&[u8]>) {
    let Some(from) = icc
        .and_then(|i| ColorProfile::new_from_slice(i).ok())
        .filter(|p| p.color_space == DataColorSpace::Rgb)
    else {
        return;
    };
    let srgb = ColorProfile::new_srgb();
    let transform = |layout| from.create_transform_8bit(layout, &srgb, layout, TransformOptions::default());
    let Ok(rgb) = transform(Layout::Rgb) else { return };
    // Several versions of sRGB's profile are around, and their rounding would change exact pixels for nothing.
    let probe: Vec<u8> = (0..216u8)
        .flat_map(|i| [i / 36, i / 6 % 6, i % 6].map(|step| step * 51))
        .collect();
    let mut out = vec![0; probe.len()];
    if rgb.transform(&probe, &mut out).is_err() || probe.iter().zip(&out).all(|(a, b)| a.abs_diff(*b) <= 2) {
        return;
    }
    let (transform, bytes, width) = match img {
        DynamicImage::ImageRgb8(i) => (rgb, 3, i.width()),
        DynamicImage::ImageRgba8(i) => match transform(Layout::Rgba) {
            Ok(t) => (t, 4, i.width()),
            Err(_) => return,
        },
        _ => return,
    };
    let pixels: &mut [u8] = match img {
        DynamicImage::ImageRgb8(i) => i,
        DynamicImage::ImageRgba8(i) => i,
        _ => return,
    };
    // Row by row, for no second copy of the image.
    let mut row = vec![0; width as usize * bytes];
    for line in pixels.chunks_exact_mut(row.len()) {
        // The sizes are right, which is all that can fail.
        if transform.transform(line, &mut row).is_ok() {
            line.copy_from_slice(&row);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgb, RgbImage, Rgba, RgbaImage};

    #[test]
    fn wide_colors_become_srgb() {
        let p3 = ColorProfile::new_display_p3().encode().unwrap();
        let mut img = DynamicImage::ImageRgb8(RgbImage::from_pixel(3, 2, Rgb([200, 60, 50])));
        to_srgb(&mut img, Some(&p3));
        let [r, g, b] = img.to_rgb8().get_pixel(2, 1).0;
        assert!((214..=224).contains(&r) && g < 50 && b < 45, "{r} {g} {b}");

        // Grey stays grey, and what is seen through stays so.
        let mut img = DynamicImage::ImageRgba8(RgbaImage::from_pixel(3, 2, Rgba([120, 120, 120, 40])));
        to_srgb(&mut img, Some(&p3));
        let [r, g, b, a] = img.to_rgba8().get_pixel(0, 0).0;
        assert!(
            [r, g, b].iter().all(|c| c.abs_diff(120) <= 1) && a == 40,
            "{r} {g} {b} {a}"
        );
    }

    #[test]
    fn srgb_and_unreadable_profiles_change_nothing() {
        let before = DynamicImage::ImageRgb8(RgbImage::from_fn(16, 16, |x, y| {
            Rgb([(x * 16) as u8, (y * 16) as u8, 77])
        }));
        let srgb = ColorProfile::new_srgb().encode().unwrap();
        for icc in [None, Some(&srgb[..]), Some(&b"no profile"[..])] {
            let mut img = before.clone();
            to_srgb(&mut img, icc);
            assert_eq!(img, before);
        }
    }
}
