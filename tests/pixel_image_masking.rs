mod common;

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};
    use std::sync::Mutex;

    use alc_ng::compare::PixelPerfect;
    use image::{ImageFormat, RgbImage, imageops::FilterType};

    use crate::common::write_project;

    // Loading pdfium from several threads at once crashes the test process
    static PDFIUM: Mutex<()> = Mutex::new(());

    /// Encodes a 120x80 PNG with a gradient, optionally downscaled by `factor`.
    fn gradient_png(factor: u32) -> Vec<u8> {
        let image = RgbImage::from_fn(120, 80, |x, y| {
            image::Rgb([(x * 2) as u8, (y * 3) as u8, 90])
        });
        let image =
            image::imageops::resize(&image, 120 / factor, 80 / factor, FilterType::Triangle);

        let mut bytes = std::io::Cursor::new(Vec::new());
        image.write_to(&mut bytes, ImageFormat::Png).unwrap();
        bytes.into_inner()
    }

    /// Compiles `main.tex` (and `fig.tex`, if present, first) in `dir` with pdflatex.
    fn compile(dir: &Path) -> PathBuf {
        for name in ["fig", "main"] {
            if !dir.join(format!("{name}.tex")).exists() {
                continue;
            }
            let status = Command::new("pdflatex")
                .args(["-interaction=nonstopmode", &format!("{name}.tex")])
                .current_dir(dir)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .unwrap();
            assert!(status.success(), "Failed to compile {name}.tex");
        }
        dir.join("main.pdf")
    }

    /// Compiles both versions of the document and returns the number of differing pages
    /// without and with masked images.
    fn differing_pages(left: &[(&str, &[u8])], right: &[(&str, &[u8])]) -> (usize, usize) {
        let (left, right) = (write_project(left), write_project(right));
        let (left, right) = (compile(left.path()), compile(right.path()));

        let _guard = PDFIUM.lock().unwrap_or_else(|e| e.into_inner());
        (
            PixelPerfect::diff_with(&left, &right, false).unwrap().len(),
            PixelPerfect::diff_with(&left, &right, true).unwrap().len(),
        )
    }

    const FIXED_WIDTH: &[u8] = br"\documentclass{article}
\usepackage{graphicx}
\begin{document}
Text before.\par
\includegraphics[width=5cm]{img.png}\par
Rotated: \includegraphics[width=2cm,angle=30]{img.png}\par
\fbox{Text after.}
\end{document}
";

    /// Resizing an image that is included with a fixed width only changes its
    /// pixels, but not their block averages, so the masked comparison passes.
    #[test]
    fn resized_image_with_fixed_width_is_within_tolerance() {
        let (unmasked, masked) = differing_pages(
            &[("main.tex", FIXED_WIDTH), ("img.png", &gradient_png(1))],
            &[("main.tex", FIXED_WIDTH), ("img.png", &gradient_png(2))],
        );

        assert_eq!(unmasked, 1);
        assert_eq!(masked, 0);
    }

    /// Images in included PDF figures are drawn inside form XObjects.
    #[test]
    fn resized_image_inside_included_pdf_is_within_tolerance() {
        let fig: &[u8] = br"\documentclass{standalone}
\usepackage{graphicx}
\begin{document}
\fbox{\includegraphics[width=3cm]{img.png}}
\end{document}
";
        let main: &[u8] = br"\documentclass{article}
\usepackage{graphicx}
\begin{document}
Text before.\par
\includegraphics[width=6cm]{fig.pdf}\par
Text after.
\end{document}
";

        let (unmasked, masked) = differing_pages(
            &[
                ("main.tex", main),
                ("fig.tex", fig),
                ("img.png", &gradient_png(1)),
            ],
            &[
                ("main.tex", main),
                ("fig.tex", fig),
                ("img.png", &gradient_png(2)),
            ],
        );

        assert_eq!(unmasked, 1);
        assert_eq!(masked, 0);
    }

    /// Without an explicit size, a resized image takes up a different amount of space,
    /// which must still be detected.
    #[test]
    fn resized_image_with_natural_size_is_detected() {
        let main: &[u8] = br"\documentclass{article}
\usepackage{graphicx}
\begin{document}
Text before.\par
\includegraphics{img.png}\par
Text after.
\end{document}
";

        let (_, masked) = differing_pages(
            &[("main.tex", main), ("img.png", &gradient_png(1))],
            &[("main.tex", main), ("img.png", &gradient_png(2))],
        );

        assert_eq!(masked, 1);
    }

    /// Masking images must not hide changes of the surrounding content.
    #[test]
    fn changed_text_next_to_image_is_detected() {
        let changed = String::from_utf8_lossy(FIXED_WIDTH).replace("Text before.", "Text b4.");

        let (_, masked) = differing_pages(
            &[("main.tex", FIXED_WIDTH), ("img.png", &gradient_png(1))],
            &[
                ("main.tex", changed.as_bytes()),
                ("img.png", &gradient_png(1)),
            ],
        );

        assert_eq!(masked, 1);
    }

    /// A 120x80 PNG with a red and a green half, split vertically or horizontally.
    fn halves_png(horizontal: bool) -> Vec<u8> {
        let image = RgbImage::from_fn(120, 80, |x, y| {
            let red = if horizontal { y < 40 } else { x < 60 };
            image::Rgb(if red { [255, 0, 0] } else { [0, 255, 0] })
        });
        let mut bytes = std::io::Cursor::new(Vec::new());
        image.write_to(&mut bytes, ImageFormat::Png).unwrap();
        bytes.into_inner()
    }

    /// Rearranging an image's content (as rotating it does) changes
    /// the block averages, so the masked comparison detects it even with a fixed
    /// bounding box.
    #[test]
    fn rearranged_image_content_is_detected() {
        let main: &[u8] = br"\documentclass{article}
\usepackage{graphicx}
\begin{document}
Text before.\par
\includegraphics[width=5cm,height=3cm]{img.png}\par
Text after.
\end{document}
";

        let (_, masked) = differing_pages(
            &[("main.tex", main), ("img.png", &halves_png(false))],
            &[("main.tex", main), ("img.png", &halves_png(true))],
        );

        assert_eq!(masked, 1);
    }

    /// The all-pages comparison keeps pages that do not differ, marked as identical,
    /// so an image of them can be written even when there is no problem.
    #[test]
    fn all_pages_comparison_keeps_identical_pages() {
        let (left, right) = (
            write_project(&[("main.tex", FIXED_WIDTH), ("img.png", &gradient_png(1))]),
            write_project(&[("main.tex", FIXED_WIDTH), ("img.png", &gradient_png(2))]),
        );
        let (left, right) = (compile(left.path()), compile(right.path()));

        let _guard = PDFIUM.lock().unwrap_or_else(|e| e.into_inner());
        let pages = PixelPerfect::diff_all_pages(&left, &right, true).unwrap();

        assert_eq!(pages.len(), 1);
        assert!(pages.values().all(|diff| diff.identical));
    }
}
