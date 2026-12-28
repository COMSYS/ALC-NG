//! Downscaling of raster images to the resolution they are rendered at.
//!
//! The rendered size of every image is measured in the PDF of the original project, so
//! each image is only reduced as far as its largest placement allows (`target_dpi`).
//!
//! TeX does not see the pixels of an image, but it derives the natural size of an image
//! from its pixel count and resolution, and every size it computes for the image (also
//! for a given `width`, due to fixed-point arithmetic) depends on the natural size. A
//! resized image therefore keeps its natural size exactly: pixel count and resolution are
//! scaled by the same factor, which is only possible for some factors, as pdfTeX reads
//! the resolution in whole dpi (see [`choose_size`]).
//!
//! Besides the size, everything else that affects rendering is kept: the ICC profile
//! and PNG color chunks are copied, alpha is resampled premultiplied, and images whose
//! colors cannot be kept (e.g. CMYK JPEGs) are not resized. The stored pixels are
//! never rotated: no TeX engine applies the EXIF orientation tag, so the tag can
//! simply be stripped without changing the rendering.

use std::{
    borrow::Cow,
    collections::HashMap,
    io::Cursor,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use image::{
    DynamicImage, ImageDecoder, ImageEncoder,
    codecs::jpeg::{JpegDecoder, JpegEncoder, PixelDensity, PixelDensityUnit},
    imageops::FilterType,
};
use log::{debug, info, warn};
use sha3::{Digest, Sha3_256};

use crate::{compare::visit_image_placements, helper::SourceFile};

/// Quality of re-encoded JPEGs.
const JPEG_QUALITY: u8 = 92;

/// Filter used to resample images.
const FILTER: FilterType = FilterType::Lanczos3;

/// Resolution pdfTeX assumes for images without one (`\pdfimageresolution`).
const DEFAULT_DPI: u32 = 72;

/// Image formats that are resized. Other formats cannot be included by pdfTeX directly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageFormat {
    Png,
    Jpeg,
}

impl ImageFormat {
    /// The format of a file, judged by its extension.
    pub fn from_path(path: &Path) -> Option<Self> {
        match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
            "png" => Some(Self::Png),
            "jpg" | "jpeg" => Some(Self::Jpeg),
            _ => None,
        }
    }
}

/// The resolution of an image as pdfTeX reads it, which determines its natural size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Density {
    /// Pixels per inch along the x and y axis.
    Known(u32, u32),
    /// The image has no resolution, so pdfTeX uses `\pdfimageresolution` (72 dpi by default).
    Missing,
    /// The resolution cannot be kept exactly or TeX engines read different values.
    Unknown,
}

/// The properties of an image file that decide how it can be resized.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageInfo {
    pub format: ImageFormat,
    pub width: u32,
    pub height: u32,
    pub density: Density,
    /// Why the image cannot be resized without changing its colors, if it cannot.
    pub unsupported: Option<&'static str>,
}

/// Reads the size, resolution and color properties of a PNG or JPEG file.
pub fn read_image_info(data: &[u8], format: ImageFormat) -> Result<ImageInfo> {
    match format {
        ImageFormat::Png => read_png_info(data),
        ImageFormat::Jpeg => read_jpeg_info(data),
    }
}

fn read_png_info(data: &[u8]) -> Result<ImageInfo> {
    let reader = png::Decoder::new(Cursor::new(data)).read_info()?;
    let info = reader.info();

    // pdfTeX only reads a resolution given in pixels per meter and rounds it to whole dpi
    let density = match info.pixel_dims {
        Some(png::PixelDimensions {
            xppu,
            yppu,
            unit: png::Unit::Meter,
        }) => {
            let (x, y) = (ppm_to_dpi(xppu), ppm_to_dpi(yppu));
            if x > 0 && y > 0 {
                Density::Known(x, y)
            } else {
                Density::Missing
            }
        }
        _ => Density::Missing,
    };

    Ok(ImageInfo {
        format: ImageFormat::Png,
        width: info.width,
        height: info.height,
        density,
        unsupported: info
            .animation_control
            .is_some()
            .then_some("it is an animated PNG"),
    })
}

/// The resolution in dpi pdfTeX derives from a PNG resolution in pixels per meter.
fn ppm_to_dpi(ppm: u32) -> u32 {
    (ppm as f64 * 0.0254).round() as u32
}

/// The resolution in pixels per meter that pdfTeX reads as `dpi`.
fn dpi_to_ppm(dpi: u32) -> u32 {
    (dpi as f64 / 0.0254).round() as u32
}

fn read_jpeg_info(data: &[u8]) -> Result<ImageInfo> {
    if !data.starts_with(&[0xFF, 0xD8]) {
        bail!("Not a JPEG file");
    }

    let be16 = |bytes: &[u8]| u16::from_be_bytes([bytes[0], bytes[1]]);
    // (units, x density, y density) of the JFIF header
    let mut jfif: Option<(u8, u16, u16)> = None;
    let mut exif: Option<Density> = None;
    let mut exif_before_jfif = false;
    let mut has_exif = false;
    // (width, height, number of components)
    let mut frame: Option<(u32, u32, u8)> = None;

    let mut pos = 2;
    while pos + 4 <= data.len() {
        if data[pos] != 0xFF {
            bail!("Invalid JPEG marker at byte {pos}");
        }
        let marker = data[pos + 1];
        if marker == 0xFF {
            // Fill byte
            pos += 1;
            continue;
        }
        pos += 2;

        match marker {
            // Markers without a segment
            0x01 | 0xD0..=0xD8 => continue,
            // Start of scan or end of image: all headers were read
            0xD9 | 0xDA => break,
            _ => {}
        }

        let length = be16(&data[pos..]) as usize;
        if length < 2 || pos + length > data.len() {
            bail!("Truncated JPEG segment at byte {pos}");
        }
        let segment = &data[pos + 2..pos + length];
        pos += length;

        match marker {
            0xE0 if jfif.is_none() && segment.len() >= 12 && segment.starts_with(b"JFIF\0") => {
                jfif = Some((segment[7], be16(&segment[8..]), be16(&segment[10..])));
            }
            0xE1 if !has_exif && segment.starts_with(b"Exif\0\0") => {
                has_exif = true;
                exif_before_jfif = jfif.is_none();
                exif = exif_density(&segment[6..]);
            }
            // Start of frame (except DHT, JPG and DAC, which share the range)
            0xC0..=0xCF if !matches!(marker, 0xC4 | 0xC8 | 0xCC) && segment.len() >= 6 => {
                frame = Some((
                    be16(&segment[3..]) as u32,
                    be16(&segment[1..]) as u32,
                    segment[5],
                ));
            }
            _ => {}
        }
    }

    let Some((width, height, components)) = frame else {
        bail!("JPEG file without frame header");
    };

    // XeTeX reads the JFIF density and only falls back to the EXIF resolution without JFIF
    // header. LuaTeX uses whichever comes last, and pdfTeX whichever comes first, even if that
    // is an EXIF block without resolution (all measured). The density is only known if all
    // engines agree.
    let jfif_density = match jfif {
        Some((0, _, _)) => Density::Missing,
        Some((1, x, y)) if x > 0 && y > 0 => Density::Known(x as u32, y as u32),
        // Dots per centimeter, converted to dpi
        Some((2, x, y))
            if x > 0 && y > 0 && (x as u32 * 254) % 100 == 0 && (y as u32 * 254) % 100 == 0 =>
        {
            Density::Known(x as u32 * 254 / 100, y as u32 * 254 / 100)
        }
        Some(_) => Density::Unknown,
        None => exif.unwrap_or(Density::Missing),
    };
    let density = match (jfif_density, exif) {
        (Density::Known(..), None) if exif_before_jfif => Density::Unknown,
        (Density::Unknown, _) | (_, Some(Density::Unknown)) => Density::Unknown,
        (Density::Missing, Some(Density::Known(..))) => Density::Unknown,
        (Density::Known(..), Some(exif)) if exif != jfif_density => Density::Unknown,
        (density, _) => density,
    };

    Ok(ImageInfo {
        format: ImageFormat::Jpeg,
        width,
        height,
        density,
        unsupported: match components {
            1 | 3 => None,
            4 => Some("it is a CMYK JPEG"),
            _ => Some("its color format is not supported"),
        },
    })
}

/// Reads the resolution from the IFD0 of an EXIF block (a TIFF structure). Returns `None`
/// if it has no resolution.
fn exif_density(tiff: &[u8]) -> Option<Density> {
    let little_endian = match tiff.get(..2)? {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    let u16_at = |pos: usize| -> Option<u16> {
        let bytes: [u8; 2] = tiff.get(pos..pos + 2)?.try_into().ok()?;
        Some(if little_endian {
            u16::from_le_bytes(bytes)
        } else {
            u16::from_be_bytes(bytes)
        })
    };
    let u32_at = |pos: usize| -> Option<u32> {
        let bytes: [u8; 4] = tiff.get(pos..pos + 4)?.try_into().ok()?;
        Some(if little_endian {
            u32::from_le_bytes(bytes)
        } else {
            u32::from_be_bytes(bytes)
        })
    };

    let ifd = u32_at(4)? as usize;
    let mut x = None;
    let mut y = None;
    // Resolution unit: 2 = inch (default), 3 = centimeter
    let mut unit = 2;

    for index in 0..u16_at(ifd)? as usize {
        let entry = ifd + 2 + 12 * index;
        let tag = u16_at(entry)?;
        let rational = || -> Option<(u32, u32)> {
            let offset = u32_at(entry + 8)? as usize;
            Some((u32_at(offset)?, u32_at(offset + 4)?))
        };
        match tag {
            0x011A => x = Some(rational()),
            0x011B => y = Some(rational()),
            0x0128 => unit = u16_at(entry + 8)?,
            _ => {}
        }
    }

    // A resolution that is not a whole number of dpi is read differently by the engines
    let whole = |value: Option<(u32, u32)>| match value {
        Some((numerator, denominator)) if denominator > 0 && numerator % denominator == 0 => {
            Some(numerator / denominator).filter(|v| *v > 0)
        }
        _ => None,
    };

    match (x, y) {
        (None, None) => None,
        (Some(x), Some(y)) if unit == 2 => match (whole(x), whole(y)) {
            (Some(x), Some(y)) => Some(Density::Known(x, y)),
            _ => Some(Density::Unknown),
        },
        _ => Some(Density::Unknown),
    }
}

/// The size an image is resized to.
#[derive(Debug, Clone, PartialEq)]
pub struct ResizePlan {
    pub format: ImageFormat,
    /// Size of the original image in pixels.
    pub original: (u32, u32),
    /// Size of the resized image in pixels.
    pub width: u32,
    pub height: u32,
    /// Resolution (dpi) written into the resized image.
    pub density: (u32, u32),
    /// The lowest resolution the original is rendered at (in its largest placement).
    pub rendered_dpi: f64,
}

/// Chooses the size and resolution of a downscaled image that has exactly the same natural
/// size as the original. `scale` is the factor that brings the image to the target
/// resolution; the chosen factor is never smaller, so the target is kept.
///
/// pdfTeX computes the natural size as pixels / dpi with whole dpi, so pixels and
/// resolution must keep their ratio exactly (w'/d' = w/d with whole numbers): the factor
/// is a multiple of 1/gcd(w, h, dx, dy). Returns `None` if no such factor is a reduction.
///
/// Keeping only the aspect ratio (for images included with a fixed width) is not enough:
/// graphicx scales from the natural size in fixed-point arithmetic, so the computed size
/// changes in the last digits.
pub fn choose_size(
    width: u32,
    height: u32,
    density: Density,
    scale: f64,
) -> Option<(u32, u32, (u32, u32))> {
    if !(scale > 0.0 && scale < 1.0) || width == 0 || height == 0 {
        return None;
    }

    let (dx, dy) = match density {
        Density::Known(x, y) => (x, y),
        Density::Missing => (DEFAULT_DPI, DEFAULT_DPI),
        Density::Unknown => return None,
    };
    let divisor = gcd(gcd(width, height), gcd(dx, dy));
    // The smallest number of steps of 1/`divisor` that is at least `scale`
    let steps = ((scale * divisor as f64) - 1e-9).ceil().max(1.0) as u32;
    if steps >= divisor {
        return None;
    }

    let step = |v: u32| v / divisor * steps;
    Some((step(width), step(height), (step(dx), step(dy))))
}

fn gcd(mut a: u32, mut b: u32) -> u32 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

/// Measures the lowest rendered resolution of every placement of the `images` (full
/// paths) in the `pdfs`. Placements are matched to files by content: pdfTeX embeds JPEG
/// files unchanged, other images are compared by their decoded pixels. Images that cannot
/// be matched exactly are not measured.
fn measure_placements(
    pdfs: &[PathBuf],
    images: &[(&Path, &ImageInfo)],
) -> Result<HashMap<PathBuf, Vec<f64>>> {
    let hash = |data: &[u8]| -> [u8; 32] { Sha3_256::digest(data).into() };

    // Candidates by their size in pixels
    let mut by_size: HashMap<(u32, u32), Vec<usize>> = HashMap::new();
    for (index, (_, info)) in images.iter().enumerate() {
        by_size
            .entry((info.width, info.height))
            .or_default()
            .push(index);
    }

    // Hashes of the JPEG files and (computed on demand) of the decoded pixels of all files
    let mut file_hashes: HashMap<usize, [u8; 32]> = HashMap::new();
    let mut pixel_hashes: HashMap<usize, Option<[u8; 32]>> = HashMap::new();
    let mut dpis: HashMap<PathBuf, Vec<f64>> = HashMap::new();

    for pdf in pdfs {
        visit_image_placements(pdf, |placement| {
            let Some(candidates) = by_size.get(&(placement.width, placement.height)) else {
                return;
            };

            let mut matched: Vec<usize> = Vec::new();
            if candidates
                .iter()
                .any(|i| images[*i].1.format == ImageFormat::Jpeg)
                && let Ok(raw) = placement.raw_data()
            {
                let raw = hash(&raw);
                matched.extend(candidates.iter().copied().filter(|i| {
                    images[*i].1.format == ImageFormat::Jpeg
                        && *file_hashes.entry(*i).or_insert_with(|| {
                            std::fs::read(images[*i].0)
                                .map(|data| hash(&data))
                                .unwrap_or_default()
                        }) == raw
                }));
            }

            if matched.is_empty()
                && let Ok(pixels) = placement.rgb8()
            {
                let pixels = hash(pixels.as_raw());
                matched.extend(candidates.iter().copied().filter(|i| {
                    pixel_hashes
                        .entry(*i)
                        .or_insert_with(|| {
                            image::open(images[*i].0)
                                .ok()
                                .map(|image| hash(image.to_rgb8().as_raw()))
                        })
                        .is_some_and(|h| h == pixels)
                }));
            }

            for index in matched {
                dpis.entry(images[index].0.to_path_buf())
                    .or_default()
                    .push(placement.min_dpi());
            }
        })
        .with_context(|| format!("Failed to read images of {}", pdf.display()))?;
    }

    Ok(dpis)
}

/// Settings for resizing images.
#[derive(Debug, Clone, Copy)]
pub struct ResizeSettings {
    /// Resolution (in pixels per inch, as rendered) that resized images keep at least.
    pub target_dpi: u32,
}

/// Decides which of the `images` are resized and to which size.
///
/// - `sources`: content of all LaTeX files used in the build,
/// - `pdfs`: the PDFs compiled from the original project.
///
/// Returns the plans by relative path of the image.
pub fn plan(
    images: &[&SourceFile],
    sources: &[&[u8]],
    pdfs: &[PathBuf],
    settings: ResizeSettings,
) -> HashMap<PathBuf, ResizePlan> {
    // Read the properties of every image that can be resized
    let infos: Vec<(&SourceFile, ImageInfo)> = images
        .iter()
        .filter_map(|file| {
            let format = ImageFormat::from_path(file.relative())?;
            let info = std::fs::read(file.full())
                .map_err(anyhow::Error::from)
                .and_then(|data| read_image_info(&data, format));
            match info {
                Ok(info) => Some((*file, info)),
                Err(e) => {
                    warn!(
                        "Not resizing {}: failed to read the image: {}",
                        file.relative().display(),
                        e
                    );
                    None
                }
            }
        })
        .collect();

    let measured = {
        let images: Vec<_> = infos
            .iter()
            .map(|(file, info)| (file.full().as_path(), info))
            .collect();
        match measure_placements(pdfs, &images) {
            Ok(measured) => measured,
            Err(e) => {
                warn!("Not resizing images: {e:#}");
                return HashMap::new();
            }
        }
    };

    // `\pdfimageresolution` changes the resolution of images without one
    let needle = b"pdfimageresolution";
    let sets_image_resolution = sources
        .iter()
        .any(|content| content.windows(needle.len()).any(|window| window == needle));

    let mut plans = HashMap::new();
    for (file, info) in &infos {
        let name = file.relative().display();
        if let Some(reason) = info.unsupported {
            debug!("Not resizing {name}: {reason}");
            continue;
        }
        let Some(dpis) = measured.get(file.full()) else {
            debug!("Not resizing {name}: it was not found in the compiled PDF");
            continue;
        };
        let rendered_dpi = dpis.iter().copied().fold(f64::INFINITY, f64::min);

        // The largest placement decides how far the image can be reduced
        let scale = settings.target_dpi as f64 / rendered_dpi;

        let density = match info.density {
            Density::Missing if sets_image_resolution => Density::Unknown,
            density => density,
        };

        let Some((width, height, density)) = choose_size(info.width, info.height, density, scale)
        else {
            debug!(
                "Not resizing {name} ({}x{}, {:?}, rendered at {rendered_dpi:.0} dpi): \
                 no smaller size keeps its natural size and the target resolution",
                info.width, info.height, info.density
            );
            continue;
        };

        // JFIF stores the density in 16 bits
        if info.format == ImageFormat::Jpeg && density.0.max(density.1) > u16::MAX as u32 {
            debug!("Not resizing {name}: its resolution cannot be stored");
            continue;
        }

        plans.insert(
            file.relative().clone(),
            ResizePlan {
                format: info.format,
                original: (info.width, info.height),
                width,
                height,
                density,
                rendered_dpi,
            },
        );
    }

    info!(
        "Resizing {} of {} image(s) to at least {} dpi as rendered",
        plans.len(),
        infos.len(),
        settings.target_dpi
    );

    plans
}

/// Resamples `image` to `width` x `height`, keeping its color type. Images with an alpha
/// channel are resampled premultiplied, so transparent pixels do not bleed into the edges.
fn resample(image: &DynamicImage, width: u32, height: u32) -> DynamicImage {
    if !image.color().has_alpha() {
        return image.resize_exact(width, height, FILTER);
    }

    let mut premultiplied = image.to_rgba32f();
    for pixel in premultiplied.pixels_mut() {
        let alpha = pixel[3];
        for channel in &mut pixel.0[..3] {
            *channel *= alpha;
        }
    }

    let mut resized = image::imageops::resize(&premultiplied, width, height, FILTER);
    for pixel in resized.pixels_mut() {
        let alpha = pixel[3].clamp(0.0, 1.0);
        pixel[3] = alpha;
        for channel in &mut pixel.0[..3] {
            *channel = if alpha > 0.0 {
                (*channel / alpha).clamp(0.0, 1.0)
            } else {
                0.0
            };
        }
    }

    let resized = DynamicImage::ImageRgba32F(resized);
    match image.color() {
        image::ColorType::La8 => resized.to_luma_alpha8().into(),
        image::ColorType::La16 => resized.to_luma_alpha16().into(),
        image::ColorType::Rgba16 => resized.to_rgba16().into(),
        _ => resized.to_rgba8().into(),
    }
}

/// Encodes a resized version of the image file `data` according to `plan`.
pub fn resize(data: &[u8], plan: &ResizePlan) -> Result<Vec<u8>> {
    match plan.format {
        ImageFormat::Png => resize_png(data, plan),
        ImageFormat::Jpeg => resize_jpeg(data, plan),
    }
}

fn resize_png(data: &[u8], plan: &ResizePlan) -> Result<Vec<u8>> {
    let source = read_png_source(data)?;
    let image = image::load_from_memory_with_format(data, image::ImageFormat::Png)?;
    let image = resample(&image, plan.width, plan.height);

    encode_png(
        image,
        png::PixelDimensions {
            xppu: dpi_to_ppm(plan.density.0),
            yppu: dpi_to_ppm(plan.density.1),
            unit: png::Unit::Meter,
        },
        &source,
    )
}

/// The PNG color information that `image` does not keep when decoding.
struct PngSourceInfo {
    gamma: Option<png::ScaledFloat>,
    chromaticities: Option<png::SourceChromaticities>,
    srgb: Option<png::SrgbRenderingIntent>,
    icc_profile: Option<Vec<u8>>,
}

fn read_png_source(data: &[u8]) -> Result<PngSourceInfo> {
    let reader = png::Decoder::new(Cursor::new(data)).read_info()?;
    let info = reader.info();
    Ok(PngSourceInfo {
        gamma: info.gama_chunk,
        chromaticities: info.chrm_chunk,
        srgb: info.srgb,
        icc_profile: info.icc_profile.as_ref().map(|icc| icc.to_vec()),
    })
}

fn encode_png(
    image: DynamicImage,
    pixel_dims: png::PixelDimensions,
    source: &PngSourceInfo,
) -> Result<Vec<u8>> {
    let be16 =
        |samples: &[u16]| -> Vec<u8> { samples.iter().flat_map(|s| s.to_be_bytes()).collect() };
    use png::{BitDepth::*, ColorType::*};
    let (color_type, bit_depth, samples) = match &image {
        DynamicImage::ImageLuma8(i) => (Grayscale, Eight, i.as_raw().clone()),
        DynamicImage::ImageLumaA8(i) => (GrayscaleAlpha, Eight, i.as_raw().clone()),
        DynamicImage::ImageRgb8(i) => (Rgb, Eight, i.as_raw().clone()),
        DynamicImage::ImageRgba8(i) => (Rgba, Eight, i.as_raw().clone()),
        DynamicImage::ImageLuma16(i) => (Grayscale, Sixteen, be16(i.as_raw())),
        DynamicImage::ImageLumaA16(i) => (GrayscaleAlpha, Sixteen, be16(i.as_raw())),
        DynamicImage::ImageRgb16(i) => (Rgb, Sixteen, be16(i.as_raw())),
        DynamicImage::ImageRgba16(i) => (Rgba, Sixteen, be16(i.as_raw())),
        other => (Rgba, Eight, other.to_rgba8().into_raw()),
    };

    let mut info = png::Info::with_size(image.width(), image.height());
    info.color_type = color_type;
    info.bit_depth = bit_depth;
    info.pixel_dims = Some(pixel_dims);
    info.source_gamma = source.gamma;
    info.source_chromaticities = source.chromaticities;
    info.srgb = source.srgb;
    info.icc_profile = source.icc_profile.clone().map(Cow::Owned);

    let mut output = Vec::new();
    let mut encoder = png::Encoder::with_info(&mut output, info)?;
    encoder.set_compression(png::Compression::High);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(&samples)?;
    writer.finish()?;

    Ok(output)
}

fn resize_jpeg(data: &[u8], plan: &ResizePlan) -> Result<Vec<u8>> {
    let mut decoder = JpegDecoder::new(Cursor::new(data))?;
    let icc_profile = decoder.icc_profile()?;
    let image = DynamicImage::from_decoder(decoder)?;
    let image = resample(&image, plan.width, plan.height);

    let mut output = Vec::new();
    let mut encoder = JpegEncoder::new_with_quality(&mut output, JPEG_QUALITY);
    encoder.set_pixel_density(PixelDensity {
        density: (plan.density.0.try_into()?, plan.density.1.try_into()?),
        unit: PixelDensityUnit::Inches,
    });
    if let Some(icc_profile) = icc_profile {
        encoder
            .set_icc_profile(icc_profile)
            .map_err(|e| anyhow::anyhow!("Failed to keep the ICC profile: {e}"))?;
    }
    image.write_with_encoder(encoder)?;

    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn natural_size_uses_exact_factors() {
        // 3840x2160 without resolution, rendered at 1393 dpi (arXiv 2303.12712)
        assert_eq!(
            choose_size(3840, 2160, Density::Missing, 300.0 / 1393.0),
            Some((960, 540, (18, 18)))
        );
        // 1464x976 at 240 dpi, rendered at 498 dpi
        assert_eq!(
            choose_size(1464, 976, Density::Known(240, 240), 300.0 / 498.0),
            Some((915, 610, (150, 150)))
        );
        // 1502x1002 at 240 dpi: only 1/2 keeps the natural size, which is too small
        assert_eq!(
            choose_size(1502, 1002, Density::Known(240, 240), 300.0 / 511.0),
            None
        );
        // Unknown resolution
        assert_eq!(choose_size(3840, 2160, Density::Unknown, 0.2), None);
    }

    #[test]
    fn natural_size_stays_identical() {
        let (width, height, density) = (1200, 900, Density::Known(100, 100));
        let (w, h, (dx, dy)) = choose_size(width, height, density, 0.37).unwrap();
        assert!(w as f64 / width as f64 >= 0.37);
        assert_eq!(w as u64 * 100, width as u64 * dx as u64);
        assert_eq!(h as u64 * 100, height as u64 * dy as u64);
    }

    #[test]
    fn needs_a_common_divisor() {
        // gcd(3577, 2033, 96) = 1: no smaller size has the same natural size
        assert_eq!(choose_size(3577, 2033, Density::Known(96, 96), 0.23), None);
        // gcd(1600, 1000, 100) = 100: steps of 1/100
        assert_eq!(
            choose_size(1600, 1000, Density::Known(100, 100), 0.2215),
            Some((368, 230, (23, 23)))
        );
    }

    #[test]
    fn never_upscales() {
        assert_eq!(choose_size(640, 480, Density::Missing, 1.5), None);
        assert_eq!(choose_size(640, 480, Density::Missing, 1.0), None);
    }

    fn jpeg(density: Option<PixelDensity>) -> Vec<u8> {
        let mut output = Vec::new();
        let mut encoder = JpegEncoder::new(&mut output);
        if let Some(density) = density {
            encoder.set_pixel_density(density);
        }
        image::RgbImage::new(30, 20)
            .write_with_encoder(encoder)
            .unwrap();
        output
    }

    /// Inserts an EXIF segment (big endian) with the given resolution after the SOI marker.
    fn with_exif(jpeg: &[u8], x: (u32, u32), y: (u32, u32), unit: u16) -> Vec<u8> {
        let mut tiff = b"MM\0\x2a\0\0\0\x08".to_vec();
        tiff.extend(3u16.to_be_bytes());
        let data_offset = 8 + 2 + 3 * 12 + 4;
        for (tag, typ, value) in [
            (0x011Au16, 5u16, data_offset as u32),
            (0x011B, 5, data_offset as u32 + 8),
            (0x0128, 3, (unit as u32) << 16),
        ] {
            tiff.extend(tag.to_be_bytes());
            tiff.extend(typ.to_be_bytes());
            tiff.extend(1u32.to_be_bytes());
            tiff.extend(value.to_be_bytes());
        }
        tiff.extend(0u32.to_be_bytes());
        for v in [x.0, x.1, y.0, y.1] {
            tiff.extend(v.to_be_bytes());
        }

        let mut segment = b"Exif\0\0".to_vec();
        segment.extend(tiff);
        let mut output = jpeg[..2].to_vec();
        output.extend([0xFF, 0xE1]);
        output.extend((segment.len() as u16 + 2).to_be_bytes());
        output.extend(segment);
        output.extend(&jpeg[2..]);
        output
    }

    #[test]
    fn reads_jpeg_density_as_pdftex() {
        let inches = |x| PixelDensity {
            density: (x, x),
            unit: PixelDensityUnit::Inches,
        };
        let info = read_image_info(&jpeg(Some(inches(240))), ImageFormat::Jpeg).unwrap();
        assert_eq!((info.width, info.height), (30, 20));
        assert_eq!(info.density, Density::Known(240, 240));
        assert_eq!(info.unsupported, None);

        // JFIF without unit (the default of `image`) means 72 dpi
        let info = read_image_info(&jpeg(None), ImageFormat::Jpeg).unwrap();
        assert_eq!(info.density, Density::Missing);

        // Dots per centimeter
        let cm = PixelDensity {
            density: (100, 100),
            unit: PixelDensityUnit::Centimeters,
        };
        let info = read_image_info(&jpeg(Some(cm)), ImageFormat::Jpeg).unwrap();
        assert_eq!(info.density, Density::Known(254, 254));

        // EXIF that agrees with JFIF
        let data = with_exif(&jpeg(Some(inches(240))), (240, 1), (240, 1), 2);
        let info = read_image_info(&data, ImageFormat::Jpeg).unwrap();
        assert_eq!(info.density, Density::Known(240, 240));

        // EXIF that disagrees: LuaTeX would use it, pdfTeX not
        let data = with_exif(&jpeg(Some(inches(240))), (72, 1), (72, 1), 2);
        let info = read_image_info(&data, ImageFormat::Jpeg).unwrap();
        assert_eq!(info.density, Density::Unknown);

        // EXIF next to a JFIF header without unit
        let data = with_exif(&jpeg(None), (300, 1), (300, 1), 2);
        let info = read_image_info(&data, ImageFormat::Jpeg).unwrap();
        assert_eq!(info.density, Density::Unknown);

        // EXIF without resolution: pdfTeX ignores the JFIF density if the block comes first
        let no_resolution = b"\xFF\xE1\0\x16Exif\0\0MM\0\x2a\0\0\0\x08\0\0\0\0\0\0";
        let insert = |jpeg: &[u8], pos: usize| [&jpeg[..pos], no_resolution, &jpeg[pos..]].concat();
        let source = jpeg(Some(inches(240)));
        let jfif_end = 4 + u16::from_be_bytes([source[4], source[5]]) as usize;
        for (data, density) in [
            (insert(&source, 2), Density::Unknown),
            (insert(&source, jfif_end), Density::Known(240, 240)),
            (insert(&jpeg(None), 2), Density::Missing),
        ] {
            let info = read_image_info(&data, ImageFormat::Jpeg).unwrap();
            assert_eq!(info.density, density);
        }

        // Fractional EXIF resolution
        let data = with_exif(&jpeg(Some(inches(72))), (145, 2), (145, 2), 2);
        let info = read_image_info(&data, ImageFormat::Jpeg).unwrap();
        assert_eq!(info.density, Density::Unknown);
    }

    #[test]
    fn reads_png_density_as_pdftex() {
        let png = |ppm: Option<u32>| {
            let mut output = Vec::new();
            let mut encoder = png::Encoder::new(&mut output, 4, 2);
            encoder.set_color(png::ColorType::Rgb);
            encoder.set_pixel_dims(ppm.map(|ppm| png::PixelDimensions {
                xppu: ppm,
                yppu: ppm,
                unit: png::Unit::Meter,
            }));
            let mut writer = encoder.write_header().unwrap();
            writer.write_image_data(&[0; 24]).unwrap();
            writer.finish().unwrap();
            output
        };

        // pdfTeX rounds to whole dpi: 3937 ppm = 99.9998 dpi, 3900 ppm = 99.06 dpi
        let info = read_image_info(&png(Some(3937)), ImageFormat::Png).unwrap();
        assert_eq!(info.density, Density::Known(100, 100));
        let info = read_image_info(&png(Some(3900)), ImageFormat::Png).unwrap();
        assert_eq!(info.density, Density::Known(99, 99));
        let info = read_image_info(&png(None), ImageFormat::Png).unwrap();
        assert_eq!(
            (info.width, info.height, info.density),
            (4, 2, Density::Missing)
        );

        for dpi in [18, 80, 99, 100, 150, 300, 1200] {
            assert_eq!(ppm_to_dpi(dpi_to_ppm(dpi)), dpi);
        }
    }

    #[test]
    fn resized_png_keeps_color_type_and_resolution() {
        let mut source = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut source, 40, 20);
            encoder.set_color(png::ColorType::GrayscaleAlpha);
            encoder.set_depth(png::BitDepth::Sixteen);
            encoder.set_source_gamma(png::ScaledFloat::new(0.45455));
            let mut writer = encoder.write_header().unwrap();
            writer.write_image_data(&[0x80; 40 * 20 * 4]).unwrap();
            writer.finish().unwrap();
        }

        let plan = ResizePlan {
            format: ImageFormat::Png,
            original: (40, 20),
            width: 20,
            height: 10,
            density: (50, 50),
            rendered_dpi: 600.0,
        };
        let resized = resize(&source, &plan).unwrap();

        let reader = png::Decoder::new(Cursor::new(&resized))
            .read_info()
            .unwrap();
        let info = reader.info();
        assert_eq!((info.width, info.height), (20, 10));
        assert_eq!(info.color_type, png::ColorType::GrayscaleAlpha);
        assert_eq!(info.bit_depth, png::BitDepth::Sixteen);
        assert_eq!(info.gama_chunk, Some(png::ScaledFloat::new(0.45455)));
        assert_eq!(
            read_image_info(&resized, ImageFormat::Png).unwrap().density,
            Density::Known(50, 50)
        );
    }

    #[test]
    fn resized_jpeg_keeps_resolution_and_icc_profile() {
        let mut source = Vec::new();
        {
            let mut encoder = JpegEncoder::new(&mut source);
            encoder.set_icc_profile(vec![1, 2, 3, 4]).unwrap();
            image::RgbImage::from_pixel(60, 40, image::Rgb([200, 30, 60]))
                .write_with_encoder(encoder)
                .unwrap();
        }

        let plan = ResizePlan {
            format: ImageFormat::Jpeg,
            original: (60, 40),
            width: 30,
            height: 20,
            density: (36, 36),
            rendered_dpi: 600.0,
        };
        let resized = resize(&source, &plan).unwrap();

        let info = read_image_info(&resized, ImageFormat::Jpeg).unwrap();
        assert_eq!((info.width, info.height), (30, 20));
        assert_eq!(info.density, Density::Known(36, 36));
        let mut decoder = JpegDecoder::new(Cursor::new(&resized)).unwrap();
        assert_eq!(decoder.icc_profile().unwrap(), Some(vec![1, 2, 3, 4]));
    }

    #[test]
    fn premultiplied_resampling_keeps_transparent_edges_clean() {
        // Left half opaque white, right half transparent black
        let image = image::RgbaImage::from_fn(8, 2, |x, _| {
            if x < 4 {
                image::Rgba([255, 255, 255, 255])
            } else {
                image::Rgba([0, 0, 0, 0])
            }
        });
        let resized = resample(&DynamicImage::ImageRgba8(image), 4, 1).to_rgba8();

        for pixel in resized.pixels().filter(|p| p[3] > 0) {
            assert!(pixel[0] > 250, "dark fringe: {pixel:?}");
        }
    }
}
