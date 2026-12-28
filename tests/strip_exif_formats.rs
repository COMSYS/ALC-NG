mod common;

#[cfg(test)]
mod tests {
    use std::io::Cursor;
    use std::path::Path;
    use std::process::Command;
    use std::sync::Arc;

    use alc_ng::cleaner::config::CleanerConfig;
    use alc_ng::cleaner::submission::Submission;
    use alc_ng::exif_tool::clean_inplace;
    use image::codecs::jpeg::{JpegEncoder, PixelDensity, PixelDensityUnit};
    use image::{ImageFormat, Rgb, RgbImage};
    use temp_dir::TempDir;

    use crate::common::{is_pixel_identical, test_output_dir, write_project};

    const SECRET: &str = "JaneDoeSecret";

    fn picture() -> RgbImage {
        RgbImage::from_fn(100, 50, |x, _| {
            Rgb(if x < 50 { [255, 0, 0] } else { [0, 255, 0] })
        })
    }

    fn contains_secret(path: &Path) -> bool {
        let data = std::fs::read(path).unwrap();
        data.windows(SECRET.len())
            .any(|window| window == SECRET.as_bytes())
    }

    /// An EXIF segment with an orientation, the given resolution tags and an artist.
    fn exif(resolution: &[(u16, u32)]) -> Vec<u8> {
        let count = resolution.len() + 2;
        let offset = 8 + 2 + 12 * count + 4;
        let mut tiff = b"MM\0\x2a\0\0\0\x08".to_vec();
        let mut data = Vec::new();
        let mut entry = |tag: u16, typ: u16, count: u32, value: u32| {
            tiff.extend(tag.to_be_bytes());
            tiff.extend(typ.to_be_bytes());
            tiff.extend(count.to_be_bytes());
            tiff.extend(value.to_be_bytes());
        };
        // The number of entries is inserted below
        entry(0x0112, 3, 1, 6 << 16);
        for (tag, value) in resolution {
            entry(*tag, 5, 1, (offset + data.len()) as u32);
            data.extend(value.to_be_bytes());
            data.extend(1u32.to_be_bytes());
        }
        entry(
            0x013B,
            2,
            SECRET.len() as u32 + 1,
            (offset + data.len()) as u32,
        );
        data.extend(SECRET.as_bytes());
        data.push(0);
        tiff.splice(8..8, (count as u16).to_be_bytes());
        tiff.extend(0u32.to_be_bytes());
        tiff.extend(data);

        let mut segment = b"\xFF\xE1".to_vec();
        segment.extend((tiff.len() as u16 + 8).to_be_bytes());
        segment.extend(b"Exif\0\0");
        segment.extend(tiff);
        segment
    }

    /// A JPEG with 100 dpi in the JFIF header and an EXIF block before or after it.
    fn jpeg(exif: &[u8], before_jfif: bool) -> Vec<u8> {
        let mut data = Vec::new();
        let mut encoder = JpegEncoder::new_with_quality(&mut data, 95);
        encoder.set_pixel_density(PixelDensity {
            density: (100, 100),
            unit: PixelDensityUnit::Inches,
        });
        picture().write_with_encoder(encoder).unwrap();

        let jfif_end = 4 + u16::from_be_bytes([data[4], data[5]]) as usize;
        let position = if before_jfif { 2 } else { jfif_end };
        [&data[..position], exif, &data[position..]].concat()
    }

    /// Images without an explicit size have to keep it, although the engines read the
    /// resolution differently.
    fn assert_natural_size_is_kept(engine: &str) {
        const X: u16 = 0x011A;
        const Y: u16 = 0x011B;
        let images = [
            ("first-none.jpg", jpeg(&exif(&[]), true)),
            ("first-full.jpg", jpeg(&exif(&[(X, 50), (Y, 50)]), true)),
            ("first-partial.jpg", jpeg(&exif(&[(X, 50)]), true)),
            ("last-full.jpg", jpeg(&exif(&[(X, 50), (Y, 50)]), false)),
            ("last-partial.jpg", jpeg(&exif(&[(X, 50)]), false)),
        ];
        let includes: String = images
            .iter()
            .map(|(name, _)| format!("\\fbox{{\\includegraphics{{{name}}}}}\\par\n"))
            .collect();
        let main = format!(
            "\\documentclass{{article}}\n\\usepackage{{graphicx}}\n\\begin{{document}}\n\
             {includes}Text after.\n\\end{{document}}\n"
        );
        let mut files: Vec<(&str, &[u8])> = vec![("main.tex", main.as_bytes())];
        files.extend(images.iter().map(|(name, data)| (*name, data.as_slice())));
        let input = write_project(&files);

        let target = test_output_dir().join(format!("strip_exif_natural_size{engine}"));
        let _ = std::fs::remove_dir_all(&target);
        let config = CleanerConfig {
            force: true,
            strip_exif: true,
            skip_watermark: true,
            ..Default::default()
        };
        let mut submission = Submission::new(
            Arc::new(config),
            input.path(),
            &target,
            "latexmk",
            &vec![engine.to_string()],
        )
        .unwrap();
        submission.run().unwrap();

        for (name, _) in &images {
            assert!(contains_secret(&input.path().join(name)), "{name}");
            assert!(!contains_secret(&target.join(name)), "{name}");
        }
        assert!(is_pixel_identical(&submission));
    }

    #[test]
    fn natural_size_of_jpegs_is_kept_in_pdflatex() {
        assert_natural_size_is_kept("-pdf");
    }

    #[test]
    fn natural_size_of_jpegs_is_kept_in_lualatex() {
        assert_natural_size_is_kept("-lualatex");
    }

    #[test]
    fn metadata_of_other_formats_is_removed() {
        let dir = TempDir::with_prefix("alc-ng-test-").unwrap();
        let formats = [
            ("image.webp", ImageFormat::WebP),
            ("image.avif", ImageFormat::Avif),
            ("image.tif", ImageFormat::Tiff),
        ];
        for (name, format) in formats {
            let mut data = Cursor::new(Vec::new());
            picture().write_to(&mut data, format).unwrap();
            let path = dir.path().join(name);
            std::fs::write(&path, data.into_inner()).unwrap();

            let status = Command::new("exiftool")
                .args(["-q", "-overwrite_original"])
                .args(
                    ["IFD0:Artist", "IFD0:HostComputer", "XMP-dc:Creator"]
                        .map(|tag| format!("-{tag}={SECRET}")),
                )
                .arg(&path)
                .status()
                .unwrap();
            assert!(status.success() && contains_secret(&path), "{name}");
        }
        let eps = dir.path().join("image.eps");
        std::fs::write(
            &eps,
            format!(
                "%!PS-Adobe-3.0 EPSF-3.0\n%%Creator: {SECRET}\n%%BoundingBox: 0 0 10 10\n\
                 %%EndComments\n0 0 10 10 rectfill\n%%EOF\n"
            ),
        )
        .unwrap();

        clean_inplace(dir.path(), "exiftool", &[]).unwrap();

        for (name, _) in formats {
            assert!(!contains_secret(&dir.path().join(name)), "{name}");
        }
        assert!(!contains_secret(&eps));
        let tiff = image::open(dir.path().join("image.tif")).unwrap();
        assert_eq!(tiff.to_rgb8(), picture());
    }
}
