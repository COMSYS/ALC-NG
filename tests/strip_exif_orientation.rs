mod common;

#[cfg(test)]
mod tests {
    use alc_ng::cleaner::config::CleanerConfig;
    use alc_ng::cleaner::submission::image_resize::{Density, ImageFormat, read_image_info};
    use image::codecs::jpeg::JpegDecoder;
    use image::codecs::jpeg::{JpegEncoder, PixelDensity, PixelDensityUnit};
    use image::metadata::Orientation;
    use image::{ImageDecoder, Rgb, RgbImage};

    use crate::common::{is_pixel_identical, run_cleaner, write_project};

    /// A JPEG stored 40x20 (left half red, right half green) at the given dpi,
    /// with the given EXIF orientation.
    fn oriented_jpeg(orientation: u16, dpi: (u16, u16)) -> Vec<u8> {
        let mut output = Vec::new();
        {
            let mut encoder = JpegEncoder::new_with_quality(&mut output, 95);
            encoder.set_pixel_density(PixelDensity {
                density: dpi,
                unit: PixelDensityUnit::Inches,
            });
            RgbImage::from_fn(40, 20, |x, _| {
                Rgb(if x < 20 { [255, 0, 0] } else { [0, 255, 0] })
            })
            .write_with_encoder(encoder)
            .unwrap();
        }
        with_orientation(&output, orientation)
    }

    /// A big-endian TIFF block with a single `Orientation` entry.
    fn orientation_tiff(orientation: u16) -> Vec<u8> {
        let mut tiff = b"MM\0\x2a\0\0\0\x08".to_vec();
        tiff.extend(1u16.to_be_bytes()); // One entry
        tiff.extend(0x0112u16.to_be_bytes()); // Orientation
        tiff.extend(3u16.to_be_bytes()); // SHORT
        tiff.extend(1u32.to_be_bytes()); // Count
        tiff.extend(((orientation as u32) << 16).to_be_bytes()); // Inline value
        tiff.extend(0u32.to_be_bytes()); // No next IFD
        tiff
    }

    /// Inserts an EXIF segment with the given orientation after the JFIF segment, which has
    /// to come first (pdfTeX ignores its density otherwise).
    fn with_orientation(jpeg: &[u8], orientation: u16) -> Vec<u8> {
        let mut segment = b"Exif\0\0".to_vec();
        segment.extend(orientation_tiff(orientation));
        assert_eq!(jpeg[2..4], [0xFF, 0xE0], "JFIF segment expected after SOI");
        let jfif_end = 4 + usize::from(u16::from_be_bytes([jpeg[4], jpeg[5]]));
        let mut output = jpeg[..jfif_end].to_vec();
        output.extend([0xFF, 0xE1]);
        output.extend((segment.len() as u16 + 2).to_be_bytes());
        output.extend(segment);
        output.extend(&jpeg[jfif_end..]);
        output
    }

    /// The orientation according to the EXIF tag of a JPEG.
    fn orientation(jpeg: &[u8]) -> Orientation {
        JpegDecoder::new(std::io::Cursor::new(jpeg))
            .unwrap()
            .orientation()
            .unwrap()
    }

    const MAIN: &[u8] = br"\documentclass{article}
\usepackage{graphicx}
\begin{document}
\includegraphics[width=4cm]{photo.jpg}\par
Text after the image.
\end{document}
";

    #[test]
    fn strip_exif_removes_orientation_without_changing_the_rendering() {
        // The EXIF orientation is not applied: no TeX engine reads the tag, so
        // stripping the metadata must not change the stored pixels or the
        // resolution, and the rendered PDF is unaffected.
        let photo = oriented_jpeg(6, (240, 120));
        assert_eq!(orientation(&photo), Orientation::Rotate90);
        let input = write_project(&[("main.tex", MAIN), ("photo.jpg", &photo)]);

        let config = CleanerConfig {
            force: true,
            strip_exif: true,
            skip_watermark: true,
            ..Default::default()
        };
        let (submission, output, result) =
            run_cleaner("strip_exif_orientation", input.path(), config);
        result.unwrap();

        let cleaned = std::fs::read(output.join("photo.jpg")).unwrap();
        assert_eq!(orientation(&cleaned), Orientation::NoTransforms);
        let info = read_image_info(&cleaned, ImageFormat::Jpeg).unwrap();
        assert_eq!((info.width, info.height), (40, 20));
        assert_eq!(info.density, Density::Known(240, 120));

        // Left half red, right half green, as stored.
        let image = image::load_from_memory_with_format(&cleaned, image::ImageFormat::Jpeg)
            .unwrap()
            .to_rgb8();
        let top_left = image.get_pixel(0, 0).0;
        assert!(
            top_left[0] > 150 && top_left[1] < 110,
            "top-left should be red: {top_left:?}"
        );
        let bottom_right = image.get_pixel(image.width() - 1, image.height() - 1).0;
        assert!(
            bottom_right[1] > 150 && bottom_right[0] < 110,
            "bottom-right should be green: {bottom_right:?}"
        );

        // Images are not masked without `resize_images`, so this compares every pixel.
        assert!(is_pixel_identical(&submission));
    }

    #[test]
    fn without_strip_exif_the_oriented_image_is_copied_unchanged() {
        let photo = oriented_jpeg(6, (240, 120));
        let input = write_project(&[("main.tex", MAIN), ("photo.jpg", &photo)]);

        let config = CleanerConfig {
            force: true,
            skip_watermark: true,
            ..Default::default()
        };
        let (_submission, output, result) =
            run_cleaner("strip_exif_orientation_unchanged", input.path(), config);
        result.unwrap();

        let copied = std::fs::read(output.join("photo.jpg")).unwrap();
        assert_eq!(copied, photo);
    }
}
