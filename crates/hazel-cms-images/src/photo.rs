//! AVIF for photos, by rav1e: 8 bits with 4:2:0 chroma, as sinter makes them.
//!
//! `ravif` only encodes 10 bits with 4:4:4 chroma, which takes about three times the memory (over 500 MB for a phone's
//! photo at full size) and twice the time, for a larger file. It still makes what sinter keeps at 4:4:4, and pictures
//! with alpha.

use image::RgbImage;
use rav1e::prelude::*;

use crate::{Error, Quality, Result};

/// `ravif`'s steps for quality 60 and 90.
fn quantizer(quality: Quality) -> u8 {
    match quality {
        Quality::Standard => 147,
        Quality::High => 66,
    }
}
/// The picture is encoded in tiles of about this many pixels, each on one core. The encoder keeps a tile's symbols until
/// the tile is done, so fewer large ones take more memory; many small ones make the file larger (1 to 2 % at this size).
const TILE: usize = 512 * 512;

/// The encoder's settings are ravif's for the same speed and quality, except for its two filters for smoothing (`cdef`,
/// `lrf`): at this quality they make no difference to the picture or the file, and take as long as all the rest.
fn settings() -> SpeedSettings {
    let mut s = SpeedSettings::from_preset(6);
    s.multiref = false;
    s.rdo_lookahead_frames = 1;
    s.scene_detection_mode = SceneDetectionSpeed::None;
    s.cdef = false;
    s.lrf = false;
    s.fast_deblock = false;
    s.sgr_complexity = SGRComplexityLevel::Reduced;
    s.motion.include_near_mvs = false;
    s.motion.use_satd_subpel = false;
    s.partition.encode_bottomup = false;
    s.partition.partition_range = PartitionRange::new(BlockSize::BLOCK_8X8, BlockSize::BLOCK_16X16);
    s.prediction.fine_directional_intra = true;
    s.prediction.prediction_modes = PredictionModesSetting::Simple;
    s.transform.enable_inter_tx_split = false;
    s.transform.rdo_tx_decision = false;
    s.transform.reduced_tx_set = false;
    s.transform.tx_domain_rate = false;
    s
}

/// Encodes a photo, which is let go of as soon as the encoder has it.
pub(crate) fn encode(photo: RgbImage, quality: Quality) -> Result<Vec<u8>> {
    let failed = |e: &dyn std::fmt::Display| Error::Encode(format!("AVIF: {e}"));
    let (width, height) = (photo.width(), photo.height());
    let (w, h) = (width as usize, height as usize);
    let config = EncoderConfig {
        width: w,
        height: h,
        bit_depth: 8,
        chroma_sampling: ChromaSampling::Cs420,
        pixel_range: PixelRange::Full,
        color_description: Some(ColorDescription {
            color_primaries: ColorPrimaries::BT709,
            transfer_characteristics: TransferCharacteristics::SRGB,
            matrix_coefficients: MatrixCoefficients::BT601,
        }),
        still_picture: true,
        low_latency: false,
        quantizer: quantizer(quality).into(),
        min_quantizer: quantizer(quality),
        tiles: (w * h).div_ceil(TILE),
        speed_settings: settings(),
        ..Default::default()
    };
    let mut encoder: Context<u8> = Config::new()
        .with_encoder_config(config)
        .new_context()
        .map_err(|e| failed(&e))?;
    let mut frame = encoder.new_frame();
    fill(&mut frame, &photo);
    drop(photo);
    encoder.send_frame(frame).map_err(|e| failed(&e))?;
    encoder.flush();
    let mut data = Vec::new();
    loop {
        match encoder.receive_packet() {
            Ok(mut packet) => data.append(&mut packet.data),
            Err(EncoderStatus::Encoded) => {}
            Err(EncoderStatus::LimitReached) => break,
            Err(e) => return Err(failed(&e)),
        }
    }
    Ok(avif_serialize::Aviffy::new()
        .matrix_coefficients(avif_serialize::constants::MatrixCoefficients::Bt601)
        .set_seq_profile(0)
        .set_chroma_subsampling((true, true))
        .to_vec(&data, None, width, height, 8))
}

/// Brightness for each pixel, and colour for each four (their mean), by BT.601.
fn fill(frame: &mut Frame<u8>, photo: &RgbImage) {
    let (w, h) = (photo.width() as usize, photo.height() as usize);
    let raw = photo.as_raw();
    let at = |x: usize, y: usize| {
        let i = (y * w + x) * 3;
        [f32::from(raw[i]), f32::from(raw[i + 1]), f32::from(raw[i + 2])]
    };
    let brightness = |[r, g, b]: [f32; 3]| 0.299 * r + 0.587 * g + 0.114 * b;
    let [luma, blue, red] = &mut frame.planes;
    for (y, row) in luma.mut_slice(Default::default()).rows_iter_mut().take(h).enumerate() {
        for (x, to) in row[..w].iter_mut().enumerate() {
            *to = brightness(at(x, y)).round() as u8;
        }
    }
    let (mut blue, mut red) = (blue.mut_slice(Default::default()), red.mut_slice(Default::default()));
    for (y, (blue, red)) in blue
        .rows_iter_mut()
        .zip(red.rows_iter_mut())
        .take(h.div_ceil(2))
        .enumerate()
    {
        // At an odd edge, the last pixel counts twice.
        let ys = [y * 2, (y * 2 + 1).min(h - 1)];
        for (x, (blue, red)) in blue.iter_mut().zip(red).take(w.div_ceil(2)).enumerate() {
            let xs = [x * 2, (x * 2 + 1).min(w - 1)];
            let four = [at(xs[0], ys[0]), at(xs[1], ys[0]), at(xs[0], ys[1]), at(xs[1], ys[1])];
            let mean: [f32; 3] = std::array::from_fn(|c| four.iter().map(|p| p[c]).sum::<f32>() / 4.0);
            let l = brightness(mean);
            // `as` stays within 0 to 255.
            *blue = ((mean[2] - l) * (0.5 / (1.0 - 0.114)) + 128.0).round() as u8;
            *red = ((mean[0] - l) * (0.5 / (1.0 - 0.299)) + 128.0).round() as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours() {
        let config = EncoderConfig {
            width: 3,
            height: 3,
            still_picture: true,
            ..Default::default()
        };
        let encoder: Context<u8> = Config::new().with_encoder_config(config).new_context().unwrap();
        let mut frame = encoder.new_frame();
        for (rgb, yuv) in [
            ([255, 255, 255], [255, 128, 128]),
            ([0, 0, 0], [0, 128, 128]),
            ([255, 0, 0], [76, 85, 255]),
            ([0, 0, 255], [29, 255, 107]),
        ] {
            fill(&mut frame, &RgbImage::from_pixel(3, 3, image::Rgb(rgb)));
            let at = |plane: usize, i: isize| frame.planes[plane].p(i as usize, i as usize);
            assert_eq!([at(0, 2), at(1, 1), at(2, 1)], yuv, "{rgb:?}");
        }
    }
}
