mod common;

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use alc_ng::cleaner::config::CleanerConfig;

    use crate::common::{is_pixel_identical, run_cleaner, write_project};

    const MAIN: &[u8] = br"\documentclass{article}
\usepackage{graphicx}
\begin{document}
\includegraphics{gamma.png}
\includegraphics{srgb.png}
\end{document}
";

    /// A 40x20 PNG at 300 dpi with an author and the color information set by `color`.
    fn png(color: impl Fn(&mut png::Info)) -> Vec<u8> {
        let mut info = png::Info::with_size(40, 20);
        info.color_type = png::ColorType::Rgb;
        info.bit_depth = png::BitDepth::Eight;
        info.pixel_dims = Some(png::PixelDimensions {
            xppu: 11811,
            yppu: 11811,
            unit: png::Unit::Meter,
        });
        color(&mut info);

        let mut output = Vec::new();
        let mut encoder = png::Encoder::with_info(&mut output, info).unwrap();
        encoder
            .add_text_chunk("Author".to_string(), "Jane Doe".to_string())
            .unwrap();
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&[90; 40 * 20 * 3]).unwrap();
        writer.finish().unwrap();
        output
    }

    fn read_info(data: &[u8]) -> png::Info<'static> {
        let reader = png::Decoder::new(Cursor::new(data)).read_info().unwrap();
        reader.info().clone()
    }

    /// XeTeX applies the gamma and sRGB chunks, so removing them changes the colors.
    #[test]
    fn strip_exif_keeps_png_colors_and_resolution() {
        let gamma = png(|info| info.source_gamma = Some(png::ScaledFloat::new(1.0)));
        let srgb = png(|info| info.srgb = Some(png::SrgbRenderingIntent::Perceptual));
        let input = write_project(&[
            ("main.tex", MAIN),
            ("gamma.png", &gamma),
            ("srgb.png", &srgb),
        ]);

        let config = CleanerConfig {
            force: true,
            strip_exif: true,
            skip_watermark: true,
            ..Default::default()
        };
        let (submission, output, result) = run_cleaner("strip_exif_png", input.path(), config);
        result.unwrap();

        for (name, original) in [("gamma.png", &gamma), ("srgb.png", &srgb)] {
            let original = read_info(original);
            assert_eq!(original.uncompressed_latin1_text.len(), 1, "{name}");

            let cleaned = read_info(&std::fs::read(output.join(name)).unwrap());
            assert!(cleaned.uncompressed_latin1_text.is_empty(), "{name}");
            assert_eq!(cleaned.gama_chunk, original.gama_chunk, "{name}");
            assert_eq!(cleaned.srgb, original.srgb, "{name}");
            let ppm = |info: &png::Info| info.pixel_dims.map(|dims| (dims.xppu, dims.yppu));
            assert_eq!(ppm(&cleaned), ppm(&original), "{name}");
        }
        assert!(read_info(&gamma).gama_chunk.is_some());
        assert!(read_info(&srgb).srgb.is_some());

        assert!(is_pixel_identical(&submission));
    }
}
