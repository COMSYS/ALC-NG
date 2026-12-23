use std::path::PathBuf;

#[derive(Debug)]
pub struct CleanerConfig {
    pub strip_exif: bool,
    /// Preserve .bib files
    pub keep_bib: bool,
    /// Resize images to preserve space
    pub resize_images: bool,
    /// Resolution (in pixels per inch, as rendered in the PDF) that resized images keep at
    /// least. Each image is reduced according to the size of its largest placement.
    pub target_dpi: u32,
    /// Optional upper bound for the longest side of resized images (in pixels).
    pub im_size: Option<u32>,
    /// Also clean .sty and .cls latex files.
    pub clean_classes: bool,
    /// Ignore the 00readme even though it is defined.
    pub no_zzrm: bool,
    /// Scan every file and directory, ignoring gitignore rules and hidden
    /// files. By default files that git would ignore (and `.git`) are skipped.
    pub no_ignore: bool,
    /// Create a tar archive that is ready to be uploaded.
    /// If the value is '-' then the archive is piped to stdout.
    pub tar: Option<String>,
    /// Rename files in the cleaned project: spaces in file names are replaced
    /// with underscores (as arXiv does on upload) and references to the
    /// renamed files are updated. Disabled by default.
    pub rename_files: bool,
    /// Continue cleaning despite hitting errors.
    pub force: bool,
    /// The command for exiftool.
    pub exiftool_cmd: String,
    /// Additional parameters to pass to exiftool.
    pub exiftool_args: Vec<String>,
    /// Do not attach watermark to end of main files
    pub skip_watermark: bool,
    /// Main files override
    pub user_provided_main_files: Option<Vec<PathBuf>>,
    /// Print full LaTeX compiler output on failure.
    pub verbose: bool,
}

impl Default for CleanerConfig {
    fn default() -> Self {
        Self {
            strip_exif: false,
            keep_bib: false,
            resize_images: false,
            target_dpi: 300,
            im_size: None,
            clean_classes: false,
            no_zzrm: false,
            no_ignore: false,
            tar: None,
            rename_files: false,
            force: false,
            exiftool_cmd: "exiftool".to_string(),
            exiftool_args: Vec::new(),
            skip_watermark: false,
            user_provided_main_files: None,
            verbose: false,
        }
    }
}
