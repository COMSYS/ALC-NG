use std::path::Path;

use anyhow::{Context, Result};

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

pub fn clean_inplace(
    path: impl AsRef<Path>,
    exiftool_cmd: &str,
    exiftool_args: &[String],
) -> Result<()> {
    use std::process::{Command, Stdio};

    let mut cmd = Command::new(exiftool_cmd);
    cmd.arg("-all:all=");
    // Restore the tags that influence how the image is rendered. Besides the orientation, LaTeX
    // derives the natural size of an image from its resolution (JFIF density or EXIF resolution
    // for JPEGs, the pHYs chunk for PNGs) and falls back to 72 dpi without it. Dropping the
    // resolution changes the size of every image that is included without an explicit width or
    // height, or with `trim`/`viewport`/`scale`, and thus the layout of the document
    // (e.g. arXiv 2303.12712). The ICC profile defines the colors of the image and is embedded
    // into the PDF by XeTeX (dvipdfmx).
    //
    // Restoring the orientation recreates IFD0, for which exiftool adds a mandatory resolution of
    // 72 dpi. LuaTeX prefers that EXIF resolution over the JFIF density, so for images that only
    // had a JFIF density, IFD0 receives the JFIF values first. An original EXIF resolution is
    // copied afterwards and takes precedence, so every engine sees the same size as before.
    cmd.args([
        "-tagsFromFile",
        "@",
        "-exif:Orientation",
        "-JFIF:all",
        "-PNG-pHYs:all",
        "-ICC_Profile",
        "-IFD0:XResolution<JFIF:XResolution",
        "-IFD0:YResolution<JFIF:YResolution",
        "-IFD0:ResolutionUnit<JFIF:ResolutionUnit",
        "-IFD0:XResolution",
        "-IFD0:YResolution",
        "-IFD0:ResolutionUnit",
    ]);
    cmd.arg("-r");
    cmd.arg("-overwrite_original");
    cmd.args(exiftool_args);
    cmd.arg(path.as_ref());
    cmd.stdout(Stdio::null());
    cmd.stderr(Stdio::null());

    cmd.status().map(|_| ()).context("Failed to run exiftool")
}
