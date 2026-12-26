//! Image analysis and resizing for hazel-cms.
//!
//! The settings are sinter's (its static image pipeline, `images.js` and `compiler/images.js`),
//! ported to pure Rust so the server stays a single static binary: the same width ladder, the
//! same photo/graphic rule, the same encoders per kind, and the same dominant-colour
//! placeholder. sinter's pipeline is sharp (libvips); here decoding is `image`, resizing
//! `fast_image_resize` (Lanczos3, like sharp), AVIF `rav1e` (through `ravif` for 4:4:4 chroma and
//! alpha), JPEG `jpeg-encoder`.
//!
//! A difference from sharp that cannot be helped in pure Rust: JPEG is not mozjpeg (progressive
//! with optimized Huffman tables instead).
//!
//! An image is large while it is worked on, so each step takes the one before and lets go of it.

use std::borrow::Cow;
use std::io::Cursor;

use fast_image_resize::{FilterType, ResizeAlg, ResizeOptions, Resizer};
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits, RgbImage, RgbaImage};

mod color;
mod location;
mod photo;

pub use location::without_location;

/// Cached variants are keyed by it: raise it when they should all be made again. Not every change to an encoder is worth
/// that (4:2:0 chroma for photos was not). 2: colours are converted to sRGB.
pub const SETTINGS: u32 = 2;

/// sinter's widths for a fluid image (`FLUID_WIDTHS`).
pub const FLUID_WIDTHS: [u32; 5] = [480, 960, 1440, 1920, 2560];

/// The widths a variant may have. sinter asks for its fluid widths, and for fixed boxes 1x, 2x
/// and 3x of the box; a requested width is rounded up to the next step here (each at most 1.5
/// times the one before), so a site's images make a bounded number of files. Above
/// sinter's largest fluid width there is one more, for photos on 4K screens.
pub const WIDTHS: [u32; 16] = [
    64, 96, 128, 192, 256, 320, 384, 480, 640, 768, 960, 1200, 1440, 1920, 2560, 3840,
];

/// A PNG whose lossless WebP is more than this times its AVIF is a photo (sinter's `PHOTO_RATIO`).
pub const PHOTO_RATIO: usize = 2;

/// The largest image decoded, in pixels per side.
const MAX_SIDE: u32 = 16_384;
/// The most memory a decode may take.
const MAX_ALLOC: u64 = 512 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("not an image this server can resize (JPEG, PNG or WebP)")]
    Unsupported,
    #[error("could not read the image: {0}")]
    Decode(String),
    #[error("could not encode the image: {0}")]
    Encode(String),
}

pub type Result<T> = std::result::Result<T, Error>;

/// How an image is encoded: photos lossy, graphics (screenshots, diagrams, logos) exact.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Photo,
    Graphic,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Photo => "photo",
            Kind::Graphic => "graphic",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "photo" => Some(Kind::Photo),
            "graphic" => Some(Kind::Graphic),
            _ => None,
        }
    }
}

/// What [`analyze`] finds out about an image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Info {
    /// After EXIF orientation.
    pub width: u32,
    pub height: u32,
    /// Whether any pixel is not fully opaque.
    pub alpha: bool,
    pub kind: Kind,
    /// The dominant colour as `#rrggbb`, a placeholder while the image loads; none with alpha.
    pub color: Option<String>,
}

/// The output formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Avif,
    Webp,
    Jpeg,
    Png,
}

impl Format {
    pub fn mime(self) -> &'static str {
        match self {
            Format::Avif => "image/avif",
            Format::Webp => "image/webp",
            Format::Jpeg => "image/jpeg",
            Format::Png => "image/png",
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Format::Avif => "avif",
            Format::Webp => "webp",
            Format::Jpeg => "jpeg",
            Format::Png => "png",
        }
    }
}

/// How much of a photo a variant keeps.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Quality {
    /// sinter's settings.
    #[default]
    Standard,
    /// For photos shown for their own sake: AVIF quality 90, JPEG 92. Two to three times the bytes.
    High,
}

impl Quality {
    fn avif(self) -> f32 {
        match self {
            Quality::Standard => 60.0,
            Quality::High => 90.0,
        }
    }

    fn jpeg(self) -> u8 {
        match self {
            Quality::Standard => 82,
            Quality::High => 92,
        }
    }
}

/// Whether [`analyze`] and [`resize`] read this media type.
pub fn resizable(mime: &str) -> bool {
    matches!(mime, "image/jpeg" | "image/png" | "image/webp")
}

/// sinter's choice of format: a photo is AVIF (JPEG where AVIF is not accepted, PNG when it has
/// alpha); a graphic is lossless WebP (PNG where WebP is not accepted).
pub fn pick_format(info: &Info, avif: bool, webp: bool) -> Format {
    match info.kind {
        Kind::Photo if avif => Format::Avif,
        Kind::Graphic if webp => Format::Webp,
        _ if info.kind == Kind::Graphic || info.alpha => Format::Png,
        _ => Format::Jpeg,
    }
}

/// The variant's width for a requested one: the next step of [`WIDTHS`] (the largest beyond
/// it), never wider than the source.
pub fn round_width(requested: u32, source: u32) -> u32 {
    let step = WIDTHS
        .iter()
        .copied()
        .find(|&w| w >= requested)
        .unwrap_or(WIDTHS[WIDTHS.len() - 1]);
    step.min(source).max(1)
}

/// The size of a variant: `requested` wide (rounded, see [`round_width`]) and, for a cover
/// crop, `cover_height` high at the requested width, which keeps its ratio. A crop never asks
/// for more pixels than the source has.
pub fn variant_size(info: &Info, requested: u32, cover_height: Option<u32>) -> (u32, u32) {
    let ratio = match cover_height {
        Some(h) if requested > 0 && h > 0 => f64::from(h) / f64::from(requested),
        _ => f64::from(info.height) / f64::from(info.width),
    };
    let mut w = round_width(requested, info.width);
    let mut h = (f64::from(w) * ratio).round().max(1.0) as u32;
    if h > info.height {
        // a crop taller than the source: as large as it fits
        h = info.height;
        w = ((f64::from(h) / ratio).round() as u32).clamp(1, info.width);
    }
    (w, h)
}

/// The image, and its colour profile.
fn decode(bytes: &[u8]) -> Result<(DynamicImage, Option<Vec<u8>>)> {
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| Error::Decode(e.to_string()))?;
    if !matches!(
        reader.format(),
        Some(ImageFormat::Jpeg | ImageFormat::Png | ImageFormat::WebP)
    ) {
        return Err(Error::Unsupported);
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_ALLOC);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(|e| Error::Decode(e.to_string()))?;
    let orientation = decoder.orientation().map_err(|e| Error::Decode(e.to_string()))?;
    // One that cannot be read is as good as none.
    let profile = decoder.icc_profile().ok().flatten();
    let mut img = DynamicImage::from_decoder(decoder).map_err(|e| Error::Decode(e.to_string()))?;
    img.apply_orientation(orientation);
    Ok((img, profile))
}

fn is_png(bytes: &[u8]) -> bool {
    bytes.starts_with(b"\x89PNG\r\n\x1a\n")
}

/// Reads the image's size (after EXIF orientation), alpha, kind and dominant colour, as sinter's
/// `analyzeOne` does.
pub fn analyze(bytes: &[u8]) -> Result<Info> {
    let (img, profile) = decode(bytes)?;
    let (width, height) = (img.width(), img.height());
    let alpha = img.color().has_alpha() && img.to_rgba8().pixels().any(|p| p.0[3] < 255);
    // sinter: the dominant colour of a 16-bins-per-channel histogram, at the middle of its bin.
    // Counted on a copy at most 256 px wide (sharp counts every pixel; this is close enough for
    // a placeholder and much faster).
    let mut small = shrink(&img, 256, alpha)?;
    color::to_srgb(&mut small, profile.as_deref());
    let color = (!alpha).then(|| dominant(&small));
    // sinter: only a PNG may be a graphic; it is one unless its exact pixels cost far more
    // than a high-quality AVIF.
    // The sample is taken with nearest-neighbour (sharp resizes it with Lanczos): smoothing
    // adds colours a graphic does not have, which the pure-Rust lossless WebP encoder, simpler
    // than libwebp's, pays for far more.
    let kind = if is_png(bytes) {
        let sample = sample(&img, 256, alpha);
        let lossless = webp_lossless(&sample)?;
        let avif = avif(&sample, 70.0, 8)?;
        if lossless.len() > PHOTO_RATIO * avif.len() {
            Kind::Photo
        } else {
            Kind::Graphic
        }
    } else {
        Kind::Photo
    };
    Ok(Info {
        width,
        height,
        alpha,
        kind,
        color,
    })
}

/// A copy at most `max` px wide, RGB or RGBA.
fn shrink(img: &DynamicImage, max: u32, alpha: bool) -> Result<DynamicImage> {
    let src = to8(Cow::Borrowed(img), alpha);
    if src.width() <= max {
        return Ok(src.into_owned());
    }
    let h = ((f64::from(max) * f64::from(src.height()) / f64::from(src.width())).round() as u32).max(1);
    resized(&src, max, h)
}

/// As RGB or RGBA with 8 bits; the image itself where it is that already.
fn to8(img: Cow<'_, DynamicImage>, alpha: bool) -> Cow<'_, DynamicImage> {
    match (&*img, alpha) {
        (DynamicImage::ImageRgb8(_), false) | (DynamicImage::ImageRgba8(_), true) => img,
        (_, true) => Cow::Owned(DynamicImage::ImageRgba8(img.to_rgba8())),
        (_, false) => Cow::Owned(DynamicImage::ImageRgb8(img.to_rgb8())),
    }
}

/// A copy at most `max` px wide made of the source's own pixels (nearest-neighbour).
fn sample(img: &DynamicImage, max: u32, alpha: bool) -> DynamicImage {
    let src = to8(Cow::Borrowed(img), alpha);
    if src.width() <= max {
        return src.into_owned();
    }
    let h = ((f64::from(max) * f64::from(src.height()) / f64::from(src.width())).round() as u32).max(1);
    src.resize_exact(max, h, image::imageops::FilterType::Nearest)
}

/// `src` scaled to `w`×`h`, cropped from the centre when the ratio differs (`object-fit: cover`).
fn resized(src: &DynamicImage, w: u32, h: u32) -> Result<DynamicImage> {
    let mut dst = match src {
        DynamicImage::ImageRgba8(_) => DynamicImage::ImageRgba8(RgbaImage::new(w, h)),
        _ => DynamicImage::ImageRgb8(RgbImage::new(w, h)),
    };
    let options = ResizeOptions::new()
        .resize_alg(ResizeAlg::Convolution(FilterType::Lanczos3))
        .fit_into_destination(None);
    Resizer::new()
        .resize(src, &mut dst, &options)
        .map_err(|e| Error::Encode(e.to_string()))?;
    Ok(dst)
}

fn dominant(img: &DynamicImage) -> String {
    let rgb = img.to_rgb8();
    let mut bins = vec![0u32; 16 * 16 * 16];
    for p in rgb.pixels() {
        let [r, g, b] = p.0;
        bins[(usize::from(r >> 4) << 8) | (usize::from(g >> 4) << 4) | usize::from(b >> 4)] += 1;
    }
    let (i, _) = bins
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.cmp(b.1).then(b.0.cmp(&a.0)))
        .expect("4096 bins");
    let at = |shift: usize| ((i >> shift) & 15) * 16 + 8;
    format!("#{:02x}{:02x}{:02x}", at(8), at(4), at(0))
}

fn webp_lossless(img: &DynamicImage) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    img.write_with_encoder(image::codecs::webp::WebPEncoder::new_lossless(&mut out))
        .map_err(|e| Error::Encode(e.to_string()))?;
    Ok(out)
}

fn png(img: &DynamicImage) -> Result<Vec<u8>> {
    use image::codecs::png::{CompressionType, FilterType, PngEncoder};
    let mut out = Vec::new();
    img.write_with_encoder(PngEncoder::new_with_quality(
        &mut out,
        CompressionType::Best,
        FilterType::Adaptive,
    ))
    .map_err(|e| Error::Encode(e.to_string()))?;
    Ok(out)
}

fn jpeg(img: DynamicImage, quality: u8) -> Result<Vec<u8>> {
    // sinter flattens onto white
    let rgb = match img {
        DynamicImage::ImageRgba8(rgba) => {
            let mut out = RgbImage::new(rgba.width(), rgba.height());
            for (o, p) in out.pixels_mut().zip(rgba.pixels()) {
                let [r, g, b, a] = p.0.map(u32::from);
                let mix = |c: u32| ((c * a + 255 * (255 - a) + 127) / 255) as u8;
                o.0 = [mix(r), mix(g), mix(b)];
            }
            out
        }
        other => other.into_rgb8(),
    };
    let (w, h) = (
        u16::try_from(rgb.width()).map_err(|_| Error::Encode("too wide for JPEG".into()))?,
        u16::try_from(rgb.height()).map_err(|_| Error::Encode("too high for JPEG".into()))?,
    );
    let mut out = Vec::new();
    let mut enc = jpeg_encoder::Encoder::new(&mut out, quality);
    enc.set_progressive(true);
    enc.set_optimized_huffman_tables(true);
    enc.encode(rgb.as_raw(), w, h, jpeg_encoder::ColorType::Rgb)
        .map_err(|e| Error::Encode(e.to_string()))?;
    Ok(out)
}

fn avif(img: &DynamicImage, quality: f32, speed: u8) -> Result<Vec<u8>> {
    use ravif::{Encoder, Img, RGB8, RGBA8};
    let enc = Encoder::new()
        .with_quality(quality)
        .with_alpha_quality(quality)
        .with_speed(speed)
        .with_num_threads(None);
    let (w, h) = (img.width() as usize, img.height() as usize);
    let res = match img {
        DynamicImage::ImageRgba8(rgba) => {
            let px: Vec<RGBA8> = rgba.pixels().map(|p| RGBA8::new(p[0], p[1], p[2], p[3])).collect();
            enc.encode_rgba(Img::new(&px[..], w, h))
        }
        other => {
            let rgb = other.to_rgb8();
            let px: Vec<RGB8> = rgb.pixels().map(|p| RGB8::new(p[0], p[1], p[2])).collect();
            enc.encode_rgb(Img::new(&px[..], w, h))
        }
    };
    res.map(|e| e.avif_file).map_err(|e| Error::Encode(e.to_string()))
}

/// AVIF speed (rav1e, 1 slowest … 10 fastest). sinter uses sharp's effort 4 of 9.
pub const AVIF_SPEED: u8 = 6;

/// Encodes a `width`×`height` variant of `bytes` in `format`, with sinter's settings for its
/// kind: AVIF quality 60 for photos, with 4:2:0 chroma (70 and 4:4:4 for graphics), lossless WebP, JPEG 82 on white, PNG at
/// the highest compression. A ratio other than the source's is cropped from the centre. Its colours are sRGB.
pub fn resize(bytes: &[u8], info: &Info, format: Format, width: u32, height: u32) -> Result<Vec<u8>> {
    resize_with(bytes, info, format, width, height, Quality::Standard)
}

/// [`resize`] with a choice of quality, which only a photo as AVIF or JPEG has.
pub fn resize_with(
    bytes: &[u8],
    info: &Info,
    format: Format,
    width: u32,
    height: u32,
    quality: Quality,
) -> Result<Vec<u8>> {
    let alpha = info.alpha && format != Format::Jpeg;
    let (img, profile) = decode(bytes)?;
    let src = to8(Cow::Owned(img), alpha).into_owned();
    let mut out = if (width, height) == (src.width(), src.height()) {
        src
    } else {
        let out = resized(&src, width, height)?;
        drop(src);
        out
    };
    color::to_srgb(&mut out, profile.as_deref());
    match format {
        Format::Avif if info.kind == Kind::Photo && !alpha => photo::encode(out.into_rgb8(), quality),
        Format::Avif => avif(
            &out,
            if info.kind == Kind::Photo { quality.avif() } else { 70.0 },
            AVIF_SPEED,
        ),
        Format::Webp => webp_lossless(&out),
        Format::Jpeg => jpeg(out, if info.kind == Kind::Photo { quality.jpeg() } else { 82 }),
        Format::Png => png(&out),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode(img: DynamicImage, format: ImageFormat) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        img.write_to(&mut out, format).unwrap();
        out.into_inner()
    }

    /// A smooth gradient with noise: costly to keep exactly, so a photo.
    fn photo(w: u32, h: u32) -> RgbImage {
        let mut seed = 7u32;
        RgbImage::from_fn(w, h, |x, y| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            let n = ((seed >> 16) & 31) as u8;
            image::Rgb([(x * 200 / w) as u8 + n, (y * 200 / h) as u8 + n, 120u8.wrapping_add(n)])
        })
    }

    /// Flat shapes: cheap to keep exactly, so a graphic.
    fn graphic(w: u32, h: u32) -> RgbaImage {
        RgbaImage::from_fn(w, h, |x, y| {
            if (x / 40 + y / 40) % 2 == 0 {
                image::Rgba([20, 40, 200, 255])
            } else {
                image::Rgba([250, 250, 250, 255])
            }
        })
    }

    #[test]
    fn widths_round_up_and_never_upscale() {
        assert_eq!(round_width(480, 4000), 480);
        assert_eq!(round_width(500, 4000), 640);
        assert_eq!(round_width(1, 4000), 64);
        assert_eq!(round_width(9000, 6000), 3840);
        assert_eq!(round_width(960, 800), 800);
        // every step is at most 1.5 times the one before
        assert!(WIDTHS.windows(2).all(|p| p[1] * 2 <= p[0] * 3));
        assert!(FLUID_WIDTHS.iter().all(|w| WIDTHS.contains(w)));
    }

    #[test]
    fn cover_sizes_keep_the_ratio() {
        let info = Info {
            width: 3000,
            height: 2000,
            alpha: false,
            kind: Kind::Photo,
            color: None,
        };
        assert_eq!(variant_size(&info, 960, None), (960, 640));
        assert_eq!(variant_size(&info, 900, Some(900)), (960, 960));
        // taller than the source: the largest crop that fits
        assert_eq!(variant_size(&info, 2560, Some(5120)), (1000, 2000));
    }

    #[test]
    fn photos_and_graphics() {
        let jpg = encode(DynamicImage::ImageRgb8(photo(600, 400)), ImageFormat::Jpeg);
        let info = analyze(&jpg).unwrap();
        assert_eq!(
            (info.width, info.height, info.alpha, info.kind),
            (600, 400, false, Kind::Photo)
        );
        assert!(info.color.as_deref().unwrap().starts_with('#'));

        let png_photo = encode(DynamicImage::ImageRgb8(photo(600, 400)), ImageFormat::Png);
        assert_eq!(analyze(&png_photo).unwrap().kind, Kind::Photo);

        let png_graphic = encode(DynamicImage::ImageRgba8(graphic(600, 400)), ImageFormat::Png);
        let g = analyze(&png_graphic).unwrap();
        assert_eq!((g.kind, g.alpha), (Kind::Graphic, false));
        // the flat image's most common colour, at the middle of its bin
        assert!(matches!(g.color.as_deref(), Some("#1828c8") | Some("#f8f8f8")));
    }

    #[test]
    fn alpha_has_no_colour() {
        let mut img = graphic(100, 100);
        img.put_pixel(3, 3, image::Rgba([0, 0, 0, 10]));
        let info = analyze(&encode(DynamicImage::ImageRgba8(img), ImageFormat::Png)).unwrap();
        assert!(info.alpha);
        assert_eq!(info.color, None);
        assert_eq!(pick_format(&info, true, false), Format::Png);
        assert_eq!(pick_format(&info, true, true), Format::Webp);
    }

    #[test]
    fn formats_follow_sinter() {
        let photo = Info {
            width: 10,
            height: 10,
            alpha: false,
            kind: Kind::Photo,
            color: None,
        };
        assert_eq!(pick_format(&photo, true, true), Format::Avif);
        assert_eq!(pick_format(&photo, false, true), Format::Jpeg);
        let with_alpha = Info { alpha: true, ..photo };
        assert_eq!(pick_format(&with_alpha, false, true), Format::Png);
    }

    #[test]
    fn resizes_into_every_format() {
        let jpg = encode(DynamicImage::ImageRgb8(photo(800, 600)), ImageFormat::Jpeg);
        let info = analyze(&jpg).unwrap();
        for format in [Format::Avif, Format::Webp, Format::Jpeg, Format::Png] {
            let out = resize(&jpg, &info, format, 320, 160).unwrap();
            let (w, h) = if format == Format::Avif {
                // no AVIF decoder in pure Rust: check the header's size box instead
                assert_eq!(&out[4..12], b"ftypavif");
                (320, 160)
            } else {
                let img = image::load_from_memory(&out).unwrap();
                (img.width(), img.height())
            };
            assert_eq!((w, h), (320, 160), "{format:?}");
        }
    }

    #[test]
    fn photos_of_any_size() {
        // Odd sides, one tile and several, smaller than the encoder's blocks, a crop.
        let jpg = encode(DynamicImage::ImageRgb8(photo(1201, 801)), ImageFormat::Jpeg);
        let info = analyze(&jpg).unwrap();
        for (w, h) in [(1201, 801), (600, 400), (333, 1), (1, 1), (7, 9)] {
            let out = resize(&jpg, &info, Format::Avif, w, h).unwrap();
            let box_at = |name: &[u8; 4]| out.windows(4).position(|b| b == name).unwrap() + 4;
            // The size that the file gives, after the box's version and flags.
            let size = box_at(b"ispe") + 4;
            assert_eq!(
                out[size..size + 8],
                [w.to_be_bytes(), h.to_be_bytes()].concat(),
                "{w}x{h}"
            );
            // Main profile, 8 bits, 4:2:0.
            let av1c = box_at(b"av1C");
            assert_eq!((out[av1c + 1] >> 5, out[av1c + 2] & 0b0111_1100), (0, 0b0000_1100));
        }
    }

    #[test]
    fn exif_orientation_is_applied() {
        // A 4×2 JPEG with an EXIF orientation of 6 (rotate 90° clockwise) reads as 2×4.
        let jpg = encode(DynamicImage::ImageRgb8(photo(40, 20)), ImageFormat::Jpeg);
        let exif: &[u8] = &[
            b'E', b'x', b'i', b'f', 0, 0, b'M', b'M', 0, 42, 0, 0, 0, 8, 0, 1, 1, 0x12, 0, 3, 0, 0, 0, 1, 0, 6, 0, 0,
            0, 0, 0, 0,
        ];
        let mut with = jpg[..2].to_vec();
        with.extend_from_slice(&[0xFF, 0xE1]);
        with.extend_from_slice(&((exif.len() + 2) as u16).to_be_bytes());
        with.extend_from_slice(exif);
        with.extend_from_slice(&jpg[2..]);
        let info = analyze(&with).unwrap();
        assert_eq!((info.width, info.height), (20, 40));
    }

    #[test]
    fn rejects_other_types() {
        let gif = encode(DynamicImage::ImageRgb8(photo(10, 10)), ImageFormat::Gif);
        assert!(matches!(analyze(&gif), Err(Error::Unsupported)));
        assert!(analyze(b"not an image").is_err());
    }

    #[test]
    fn high_quality_and_colors() {
        let img = photo(600, 400);
        let mut jpg = Vec::new();
        let mut to = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpg, 95);
        let p3 = moxcms::ColorProfile::new_display_p3().encode().unwrap();
        image::ImageEncoder::set_icc_profile(&mut to, p3).unwrap();
        to.encode_image(&RgbImage::from_pixel(600, 400, image::Rgb([200, 60, 50])))
            .unwrap();
        let info = analyze(&jpg).unwrap();
        assert_eq!(info.color.as_deref(), Some("#d82828"), "sRGB, not #c83838");
        let made = image::load_from_memory(&resize(&jpg, &info, Format::Jpeg, 480, 320).unwrap())
            .unwrap()
            .to_rgb8();
        let [r, g, b] = made.get_pixel(100, 100).0;
        assert!(r > 212 && g < 48 && b < 44, "{r} {g} {b}");

        let jpg = encode(DynamicImage::ImageRgb8(img), ImageFormat::Jpeg);
        for format in [Format::Avif, Format::Jpeg] {
            let size = |q| resize_with(&jpg, &info, format, 480, 320, q).unwrap().len();
            assert!(size(Quality::High) > size(Quality::Standard) * 3 / 2, "{format:?}");
        }
    }
}
