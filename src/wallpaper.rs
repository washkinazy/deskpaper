use std::{fs, io::BufReader, os::unix::fs::OpenOptionsExt, path::Path};

use anyhow::{Context, Result, ensure};
use image::{ImageFormat, ImageReader, Limits, RgbaImage, imageops};

const MAX_DIMENSION: u32 = 16_384;
const MAX_PIXELS: u64 = 32 * 1024 * 1024;
const MAX_FILE_SIZE: u64 = 128 * 1024 * 1024;

fn check_size(width: u32, height: u32) -> Result<()> {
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
    let mut reader = ImageReader::new(BufReader::new(file)).with_guessed_format()?;
    ensure!(
        matches!(reader.format(), Some(ImageFormat::Png | ImageFormat::Jpeg)),
        "Veil supports PNG and JPEG wallpapers"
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
    Ok(imageops::resize(
        &*cropped,
        width,
        height,
        imageops::FilterType::Triangle,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    #[test]
    fn center_crops_before_scaling() -> Result<()> {
        let image = RgbaImage::from_fn(6, 2, |x, _| Rgba([x as u8, 0, 0, 255]));
        let output = fill(&image, 2, 2)?;
        assert_eq!(output.get_pixel(0, 0)[0], 2);
        assert_eq!(output.get_pixel(1, 0)[0], 3);
        Ok(())
    }

    #[test]
    fn rejects_non_image_data_and_oversized_surfaces() -> Result<()> {
        let file = tempfile::NamedTempFile::new()?;
        fs::write(file.path(), b"not a PNG")?;
        assert!(load(file.path()).is_err());
        assert!(check_size(MAX_DIMENSION, MAX_DIMENSION).is_err());
        Ok(())
    }
}
