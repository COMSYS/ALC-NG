use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use log::{debug, error, warn};

use crate::{eps_header::blank_private_comments, jpeg_exif::ResolutionExif};

pub fn ensure_requirements(exiftool_cmd: &str) {
    use std::process::{Command, Stdio};

    let mut cmd = Command::new(exiftool_cmd);
    cmd.arg("--version");
    cmd.stdout(Stdio::null());
    cmd.stderr(Stdio::null());

    let status = cmd.status().is_ok_and(|v| v.success());

    if !status {
        panic!("The exiftool command is not available. Please check the configuration.");
    }
}

/// Strips the metadata of all files in the directory `path`, without changing how they are
/// rendered.
pub fn clean_inplace(
    path: impl AsRef<Path>,
    exiftool_cmd: &str,
    exiftool_args: &[String],
) -> Result<()> {
    let path = path.as_ref();
    let resolutions = read_jpeg_resolutions(path);

    run_exiftool(path, exiftool_cmd, exiftool_args)?;

    for (file, resolution) in resolutions {
        if let Err(e) = restore_jpeg_resolution(&file, &resolution) {
            warn!(
                "The size of {} may have changed, as its resolution could not be restored: {e:#}",
                file.display()
            );
        }
    }
    for file in files_with_extension(path, &["eps", "epsf", "epsi"]) {
        let mut data = std::fs::read(&file)
            .with_context(|| format!("Failed to read file {}", file.display()))?;
        if blank_private_comments(&mut data) {
            std::fs::write(&file, data)
                .with_context(|| format!("Failed to write file {}", file.display()))?;
        }
    }

    let pdfs = files_with_extension(path, &["pdf"]);
    if !pdfs.is_empty() {
        warn!(
            "The metadata of {} PDF file(s) was not removed reliably: exiftool only hides it, so \
             it can be recovered, and it does not strip images embedded in the PDF. Please check: {}",
            pdfs.len(),
            pdfs.iter()
                .map(|pdf| pdf.strip_prefix(path).unwrap_or(pdf).display().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        );
    }

    Ok(())
}

fn run_exiftool(path: &Path, exiftool_cmd: &str, exiftool_args: &[String]) -> Result<()> {
    use std::process::Command;

    let mut cmd = Command::new(exiftool_cmd);
    cmd.arg("-all:all=");
    // The metadata of TIFF files is stored next to the properties of the image, so exiftool
    // does not delete it with the argument above.
    cmd.args([
        "-CommonIFD0=",
        "-IFD0:DocumentName=",
        "-IFD0:HostComputer=",
        "-IFD0:PageName=",
    ]);
    // Restore the tags that influence how the image is rendered. LaTeX derives the natural size
    // of an image from its resolution (JFIF density or EXIF resolution for JPEGs, the pHYs chunk
    // for PNGs) and falls back to 72 dpi without it. Dropping the resolution changes the size of
    // every image that is included without an explicit width or height, or with
    // `trim`/`viewport`/`scale`, and thus the layout of the document (e.g. arXiv 2303.12712).
    // The ICC profile defines the colors of the image and is embedded into the PDF by XeTeX,
    // which also applies the gamma and sRGB chunks of PNGs.
    //
    // The EXIF resolution of JPEGs is restored separately (see `jpeg_exif`), as exiftool can
    // neither keep the position of the EXIF block nor an incomplete resolution. The EXIF
    // orientation is not restored: no TeX engine applies the tag, so removing it does not change
    // the rendering.
    cmd.args([
        "-tagsFromFile",
        "@",
        "-JFIF:all",
        "-PNG-pHYs:all",
        "-ICC_Profile",
        "-PNG:Gamma",
        "-PNG:SRGBRendering",
    ]);
    cmd.arg("-r");
    cmd.arg("-overwrite_original");
    cmd.args(exiftool_args);
    cmd.arg(path);

    let output = cmd.output().context("Failed to run exiftool")?;
    let messages = String::from_utf8_lossy(&output.stderr);
    if !output.status.success() {
        // exiftool processes the remaining files after an error
        error!("exiftool failed, so some files may still contain metadata:");
    }
    for message in messages.lines() {
        if message.starts_with("Error") || !output.status.success() {
            error!("  {message}");
        } else {
            debug!("exiftool: {message}");
        }
    }

    Ok(())
}

/// Reads the EXIF resolution of all JPEG files in `dir` that have one.
fn read_jpeg_resolutions(dir: &Path) -> Vec<(PathBuf, ResolutionExif)> {
    files_with_extension(dir, &["jpg", "jpeg", "jpe"])
        .into_iter()
        .filter_map(|file| {
            let resolution = std::fs::read(&file)
                .map_err(anyhow::Error::from)
                .and_then(|data| ResolutionExif::read(&data));
            match resolution {
                Ok(resolution) => Some((file, resolution?)),
                Err(e) => {
                    warn!(
                        "Stripping metadata may change the size of {}, as its resolution could \
                         not be read: {e:#}",
                        file.display()
                    );
                    None
                }
            }
        })
        .collect()
}

fn restore_jpeg_resolution(file: &Path, resolution: &ResolutionExif) -> Result<()> {
    let stripped = std::fs::read(file)?;
    let Some(restored) = resolution.insert_into(&stripped)? else {
        bail!("it still has EXIF data (set by --exiftool-args, or exiftool failed)");
    };
    Ok(std::fs::write(file, restored)?)
}

/// Returns the files in `dir` (recursively) with one of the (lowercase) `extensions`, sorted.
fn files_with_extension(dir: &Path, extensions: &[&str]) -> Vec<PathBuf> {
    let mut files: Vec<_> = walkdir::WalkDir::new(dir)
        .into_iter()
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.file_type().is_file())
        .map(|entry| entry.into_path())
        .filter(|path| {
            path.extension().is_some_and(|extension| {
                extensions.iter().any(|e| extension.eq_ignore_ascii_case(e))
            })
        })
        .collect();
    files.sort();
    files
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_are_found_recursively() {
        let dir = temp_dir::TempDir::new().unwrap();
        std::fs::create_dir(dir.path().join("figures")).unwrap();
        for name in ["b.PDF", "main.tex", "pdf", "figures/a.pdf"] {
            std::fs::write(dir.path().join(name), "").unwrap();
        }

        assert_eq!(
            files_with_extension(dir.path(), &["pdf"]),
            ["b.PDF", "figures/a.pdf"].map(|name| dir.path().join(name))
        );
    }
}
