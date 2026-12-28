mod common;

#[cfg(test)]
mod tests {
    use std::io::Cursor;
    use std::path::Path;

    use alc_ng::cleaner::config::CleanerConfig;
    use alc_ng::cleaner::submission::image_resize::{
        Density, ImageFormat, ImageInfo, read_image_info,
    };
    use image::codecs::jpeg::{JpegEncoder, PixelDensity, PixelDensityUnit};
    use image::{Rgb, RgbImage, Rgba, RgbaImage};

    use crate::common::{is_pixel_identical, run_cleaner, write_project};

    /// A noisy RGB image (so PNG compression cannot hide the size difference).
    fn noise(width: u32, height: u32) -> RgbImage {
        let mut state = 0x2545_f491_u32;
        RgbImage::from_fn(width, height, |x, y| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            Rgb([(x * 7) as u8 ^ state as u8, (y * 3) as u8, (state >> 8) as u8])
        })
    }

    fn png(image: impl Into<image::DynamicImage>, ppm: Option<u32>) -> Vec<u8> {
        let image: image::DynamicImage = image.into();
        let (color, samples) = match &image {
            image::DynamicImage::ImageRgba8(i) => (png::ColorType::Rgba, i.as_raw().clone()),
            other => (png::ColorType::Rgb, other.to_rgb8().into_raw()),
        };
        let mut output = Vec::new();
        let mut encoder = png::Encoder::new(&mut output, image.width(), image.height());
        encoder.set_color(color);
        encoder.set_pixel_dims(ppm.map(|ppm| png::PixelDimensions {
            xppu: ppm,
            yppu: ppm,
            unit: png::Unit::Meter,
        }));
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&samples).unwrap();
        writer.finish().unwrap();
        output
    }

    fn jpeg(image: &RgbImage, dpi: u16) -> Vec<u8> {
        let mut output = Vec::new();
        let mut encoder = JpegEncoder::new_with_quality(&mut output, 95);
        encoder.set_pixel_density(PixelDensity {
            density: (dpi, dpi),
            unit: PixelDensityUnit::Inches,
        });
        image.write_with_encoder(encoder).unwrap();
        output
    }

    fn info(dir: &Path, name: &str) -> ImageInfo {
        let format = ImageFormat::from_path(Path::new(name)).unwrap();
        read_image_info(&std::fs::read(dir.join(name)).unwrap(), format).unwrap()
    }

    const MAIN: &[u8] = br"\documentclass{article}
\usepackage{graphicx}
\begin{document}
% Natural size matters: 1200x900 without resolution (72 dpi), drawn at 720 dpi
Before \includegraphics[scale=0.1]{natural.png} after.\par
% Fixed width (1600x1000 at 100 dpi, drawn at about 1355 dpi)
\includegraphics[width=3cm]{fixed.png}\par
% Trimmed JPEG at 240 dpi, drawn at about 854 dpi
\includegraphics[trim=1cm 0 0 0,clip,width=4cm]{photo.jpg}\par
% Transparent image with a fixed width
\includegraphics[width=2cm]{alpha.png}\par
% Rotated and stretched: 508 dpi along the image's x axis, 1016 dpi along its y axis
\rotatebox{90}{\includegraphics[width=4cm,height=0.5cm]{stretched.png}}\par
% Already below the target resolution
\includegraphics[width=10cm]{small.png}\par
Text after all images.
\end{document}
";

    #[test]
    fn resizes_images_to_the_rendered_resolution_without_changing_the_layout() {
        let base = noise(600, 400);
        let alpha = RgbaImage::from_fn(600, 400, |x, y| {
            let [r, g, b] = base.get_pixel(x, y).0;
            Rgba([r, g, b, if x < 300 { 255 } else { (y % 256) as u8 }])
        });
        let input = write_project(&[
            ("main.tex", MAIN),
            ("natural.png", &png(noise(1200, 900), None)),
            ("fixed.png", &png(noise(1600, 1000), Some(3937))),
            ("photo.jpg", &jpeg(&noise(1440, 960), 240)),
            ("alpha.png", &png(alpha, None)),
            ("stretched.png", &png(noise(800, 200), None)),
            ("small.png", &png(noise(300, 200), None)),
        ]);

        let config = CleanerConfig {
            force: true,
            resize_images: true,
            target_dpi: 300,
            skip_watermark: true,
            ..Default::default()
        };
        let (submission, output, result) = run_cleaner("resize_images", input.path(), config);
        result.unwrap();

        // Every resized image keeps its natural size: pixels and resolution are scaled by
        // the same factor, a multiple of 1/gcd(width, height, dpi), at least target/rendered.
        let expect = |name: &str, size: (u32, u32), dpi: u32| {
            let info = info(&output, name);
            assert_eq!((info.width, info.height), size, "{name}");
            assert_eq!(info.density, Density::Known(dpi, dpi), "{name}");
        };
        // 1200x900 at 72 dpi (none given), drawn at 720 dpi: 5/12 (gcd 12)
        expect("natural.png", (500, 375), 30);
        // 1600x1000 at 100 dpi, drawn at about 1355 dpi: 23/100 (gcd 100)
        expect("fixed.png", (368, 230), 23);
        // 1440x960 at 240 dpi, trimmed and drawn at about 854 dpi: 85/240 (gcd 240)
        expect("photo.jpg", (510, 340), 85);
        // 600x400 at 72 dpi, drawn at about 762 dpi: 4/8 (gcd 8)
        expect("alpha.png", (300, 200), 36);
        // 800x200 at 72 dpi, drawn at 508 dpi along the image's x axis and 1016 dpi along
        // its y axis: 5/8 (gcd 8). Measuring along the wrong axes would give 127 dpi and
        // leave the image unchanged.
        expect("stretched.png", (500, 125), 45);

        let small = std::fs::read(output.join("small.png")).unwrap();
        assert_eq!(small, png(noise(300, 200), None));

        // Only the pixels of the images changed: the layout is identical.
        assert!(is_pixel_identical(&submission));

        // The colors of the resized images still match the originals closely.
        let original = image::load(
            Cursor::new(std::fs::read(input.path().join("natural.png")).unwrap()),
            image::ImageFormat::Png,
        )
        .unwrap();
        let resized = image::open(output.join("natural.png")).unwrap();
        let mean = |image: &image::DynamicImage| {
            let rgb = image.to_rgb8();
            rgb.as_raw().iter().map(|v| *v as f64).sum::<f64>() / rgb.as_raw().len() as f64
        };
        assert!((mean(&original) - mean(&resized)).abs() < 2.0);
    }
}
