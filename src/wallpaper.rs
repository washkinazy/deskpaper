use std::{
    fs,
    io::{BufReader, Read},
    os::unix::fs::OpenOptionsExt,
    path::Path,
};

use anyhow::{Context, Result, ensure};
use image::{GenericImageView, ImageFormat, ImageReader, Limits, Rgba, RgbaImage, imageops};

use crate::config::Scale;

const MAX_DIMENSION: u32 = 16_384;
const MAX_PIXELS: u64 = 32 * 1024 * 1024;
const MAX_FILE_SIZE: u64 = 128 * 1024 * 1024;

pub(crate) fn check_size(width: u32, height: u32) -> Result<()> {
    ensure!(
        width != 0
            && height != 0
            && width <= MAX_DIMENSION
            && height <= MAX_DIMENSION
            && u64::from(width) * u64::from(height) <= MAX_PIXELS,
        "unsupported image or surface size {width} × {height}"
    );
    Ok(())
}

pub fn load(path: &Path) -> Result<RgbaImage> {
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32)
        .open(path)
        .with_context(|| format!("open {}", path.display()))?;
    let metadata = file.metadata()?;
    ensure!(metadata.is_file(), "choose a regular PNG or JPEG file");
    ensure!(
        metadata.len() <= MAX_FILE_SIZE,
        "wallpaper file exceeds 128 MiB"
    );
    let source = BufReader::new(file).take(MAX_FILE_SIZE);
    let mut reader = ImageReader::new(source).with_guessed_format()?;
    ensure!(
        matches!(reader.format(), Some(ImageFormat::Png | ImageFormat::Jpeg)),
        "Deskpaper supports PNG and JPEG wallpapers"
    );
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_DIMENSION);
    limits.max_image_height = Some(MAX_DIMENSION);
    limits.max_alloc = Some(MAX_PIXELS * 8);
    reader.limits(limits);
    let decoder = reader
        .into_decoder()
        .with_context(|| format!("read {}", path.display()))?;
    let (width, height) = image::ImageDecoder::dimensions(&decoder);
    check_size(width, height)?;
    Ok(image::DynamicImage::from_decoder(decoder)
        .with_context(|| format!("decode {}", path.display()))?
        .into_rgba8())
}

// Compare aspect ratios as integers and crop before scaling to avoid oversized intermediates.
pub fn fill(image: &RgbaImage, width: u32, height: u32) -> Result<RgbaImage> {
    check_size(width, height)?;
    let (source_width, source_height) = image.dimensions();
    let (crop_width, crop_height) = if u64::from(source_width) * u64::from(height)
        > u64::from(source_height) * u64::from(width)
    {
        (
            (u64::from(source_height) * u64::from(width) / u64::from(height)).max(1) as u32,
            source_height,
        )
    } else {
        (
            source_width,
            (u64::from(source_width) * u64::from(height) / u64::from(width)).max(1) as u32,
        )
    };
    let cropped = imageops::crop_imm(
        image,
        (source_width - crop_width) / 2,
        (source_height - crop_height) / 2,
        crop_width,
        crop_height,
    );
    resize(&*cropped, width, height)
}

pub fn layout(image: &RgbaImage, width: u32, height: u32, scale: Scale) -> Result<RgbaImage> {
    check_size(image.width(), image.height())?;
    check_size(width, height)?;
    match scale {
        Scale::Crop => fill(image, width, height),
        Scale::Fit => {
            let source_width = u64::from(image.width());
            let source_height = u64::from(image.height());
            let target_width = u64::from(width);
            let target_height = u64::from(height);
            let (fit_width, fit_height) =
                if source_width * target_height > source_height * target_width {
                    (
                        width,
                        (source_height * target_width / source_width).max(1) as u32,
                    )
                } else {
                    (
                        (source_width * target_height / source_height).max(1) as u32,
                        height,
                    )
                };
            let fitted = resize(image, fit_width, fit_height)?;
            if (fit_width, fit_height) == (width, height) {
                Ok(fitted)
            } else {
                Ok(centered(&fitted, width, height))
            }
        }
        Scale::Center => Ok(centered(image, width, height)),
    }
}

fn resize(
    image: &impl GenericImageView<Pixel = Rgba<u8>>,
    width: u32,
    height: u32,
) -> Result<RgbaImage> {
    // The image crate resamples vertically into a floating-point image first.
    // Its width is the input width, even when downscaling a very wide image.
    ensure!(
        image.dimensions() == (width, height)
            || u64::from(image.width()) * u64::from(height) <= MAX_PIXELS,
        "the source and target dimensions require too much resize memory"
    );
    Ok(imageops::resize(
        image,
        width,
        height,
        imageops::FilterType::Triangle,
    ))
}

fn centered(image: &RgbaImage, width: u32, height: u32) -> RgbaImage {
    let mut canvas = RgbaImage::new(width, height);
    // Negative offsets let replace clip an image larger than the surface.
    let x = (i64::from(width) - i64::from(image.width())) / 2;
    let y = (i64::from(height) - i64::from(image.height())) / 2;
    imageops::replace(&mut canvas, image, x, y);
    canvas
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    #[test]
    fn center_crops_before_scaling() -> Result<()> {
        let image = RgbaImage::from_fn(6, 2, |x, _| Rgba([x as u8, 0, 0, 255]));
        let output = layout(&image, 2, 2, Scale::Crop)?;
        assert_eq!(output.get_pixel(0, 0)[0], 2);
        assert_eq!(output.get_pixel(1, 0)[0], 3);
        Ok(())
    }

    #[test]
    fn fit_preserves_aspect_ratio_and_centers_on_both_axes() -> Result<()> {
        let color = Rgba([120, 80, 40, 128]);
        for (source, margins) in [((12, 4), (0, 2)), ((1, 3), (2, 0))] {
            let image = RgbaImage::from_pixel(source.0, source.1, color);
            let output = layout(&image, 6, 6, Scale::Fit)?;
            for (x, y, pixel) in output.enumerate_pixels() {
                let inside = (margins.0..6 - margins.0).contains(&x)
                    && (margins.1..6 - margins.1).contains(&y);
                assert_eq!(*pixel, if inside { color } else { Rgba([0; 4]) });
            }
        }
        Ok(())
    }

    #[test]
    fn center_keeps_native_pixels_and_clips_only_the_overflowing_axis() -> Result<()> {
        let image = RgbaImage::from_fn(5, 2, |x, y| Rgba([x as u8, y as u8, 0, 200]));
        let output = layout(&image, 3, 4, Scale::Center)?;
        for (x, y, pixel) in output.enumerate_pixels() {
            let expected = if (1..3).contains(&y) {
                *image.get_pixel(x + 1, y - 1)
            } else {
                Rgba([0; 4])
            };
            assert_eq!(*pixel, expected);
        }
        Ok(())
    }

    #[test]
    fn rejects_non_image_data_and_oversized_surfaces() -> Result<()> {
        let file = tempfile::NamedTempFile::new()?;
        fs::write(file.path(), b"not a PNG")?;
        assert!(load(file.path()).is_err());
        assert!(check_size(MAX_DIMENSION, MAX_DIMENSION).is_err());
        assert!(layout(&RgbaImage::new(0, 1), 1, 1, Scale::Fit).is_err());
        assert!(layout(&RgbaImage::new(1, 1), 0, 1, Scale::Center).is_err());
        Ok(())
    }

    #[test]
    fn rejects_oversized_resize_intermediate_with_small_input_and_output() {
        let wide = RgbaImage::new(MAX_DIMENSION, 1);
        assert!(resize(&wide, 1, MAX_DIMENSION).is_err());
    }
}
