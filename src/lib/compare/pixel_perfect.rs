use std::{
    fs::File,
    io::{BufWriter, Read, Write},
    path::Path,
    sync::{LazyLock, OnceLock},
};

use anyhow::{Context, Result};
use flate2::read::GzDecoder;
use image::DynamicImage;
use itertools::Itertools;
use log::warn;
use pdfium_render::prelude::{
    PdfDocument, PdfMatrix, PdfPage, PdfPageObject, PdfPageObjectCommon, PdfPageObjectsCommon,
    PdfPageRenderRotation, PdfPages, PdfQuadPoints, PdfRenderConfig, Pdfium,
};
use sha3::{Digest, Sha3_256};
use temp_dir::TempDir;

use crate::compare::{
    comparer::{Comparer, PageDiffs},
    page_diff::{PageDiff, PixelRect, RenderedPage, differing_pixels, excluded_mask},
};

static DY_LIB_GZ: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/libpdfium.gz"));
static EXPECTED_CHECKSUM: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/libpdfium.sha3"));
static BINDINGS: OnceLock<Pdfium> = OnceLock::new();
static LIB_PATH: LazyLock<TempDir> = LazyLock::new(|| TempDir::with_prefix("alc_ng-").unwrap());

fn set_library() -> anyhow::Result<()> {
    use pdfium_render::prelude::*;

    // Extracting and binding the library from several threads at once crashes.
    static LOADING: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = LOADING.lock().unwrap_or_else(|e| e.into_inner());

    if BINDINGS.get().is_none() {
        let mut decoder = GzDecoder::new(DY_LIB_GZ);
        // Use .dll extension for Windows support. Does not make any difference on other platforms.
        let lib_path = LIB_PATH.path().join("libpdfium.dll");
        let mut file = BufWriter::new(File::create(&lib_path)?);

        std::io::copy(&mut decoder, &mut file)?;

        // Flush the file to disk before verifying the checksum and drop handle to remove lock on Windows
        file.flush()?;
        drop(file);

        verify_checksum(&lib_path)?;

        let _ = BINDINGS.set(Pdfium::new(Pdfium::bind_to_library(lib_path)?));
    }

    Ok(())
}

fn verify_checksum(lib_path: &Path) -> Result<()> {
    let mut file = File::open(lib_path)?;
    let mut contents = Vec::new();
    file.read_to_end(&mut contents)?;
    let mut hasher = Sha3_256::new();
    hasher.update(&contents);

    let expected_checksum = EXPECTED_CHECKSUM;
    let actual_checksum = hasher.finalize();

    if &actual_checksum[..] != expected_checksum {
        anyhow::bail!("DLL checksum mismatch!");
    }

    Ok(())
}

static RENDER_CONFIG: LazyLock<PdfRenderConfig> = LazyLock::new(|| {
    PdfRenderConfig::new()
        .set_target_width(3000)
        .set_maximum_height(3000)
        .rotate_if_landscape(PdfPageRenderRotation::Degrees90, true)
});

/// Extra pixels added around every masked image to cover anti-aliased edges.
const IMAGE_MASK_PADDING: i32 = 2;

/// Maximum per-channel difference tolerated when images are masked.
///
/// Changing an image file (e.g. resizing it) can change the size TeX computes for it by
/// a few scaled points, even if its width is given explicitly. Everything after the image
/// is then shifted by a fraction of a pixel, which only changes the anti-aliasing of edges
/// slightly. Actual layout changes move edges by whole pixels and exceed this tolerance.
/// Inside image regions the tolerance applies to block averages instead of single pixels,
/// since resampling changes individual pixels while preserving their local average.
const MASKED_CHANNEL_TOLERANCE: u8 = 32;

pub struct PixelPerfect {}

impl PixelPerfect {
    /// Renders every page of the PDF.
    pub fn pdfimages<S>(src: S) -> Result<Vec<DynamicImage>>
    where
        S: AsRef<Path>,
    {
        Ok(Self::render_pages(src, false)?
            .into_iter()
            .map(|p| p.image)
            .collect())
    }

    /// Renders every page of the PDF. With `mask_images`, the regions of all raster images
    /// on a page (including images nested in form XObjects, e.g. included PDF figures) are
    /// recorded, so their content is compared by block averages with a looser tolerance
    /// instead of per pixel (see [`differing_pixels`]).
    pub fn render_pages<S>(src: S, mask_images: bool) -> Result<Vec<RenderedPage>>
    where
        S: AsRef<Path>,
    {
        let document = Self::load_document(src.as_ref())?;
        let pages = document.pages();

        Ok(Self::rendered_pages(pages, src.as_ref(), mask_images).collect())
    }

    pub(crate) fn load_document(src: &Path) -> Result<PdfDocument<'static>> {
        set_library()?;
        let pdfium = BINDINGS.get().unwrap();

        Ok(pdfium.load_pdf_from_file(src.to_str().unwrap(), None)?)
    }

    /// Lazily renders the pages of a document, one per iteration, so callers can drop a
    /// rendering again before the next page is rendered. Pages that fail to render are
    /// skipped.
    fn rendered_pages<'a>(
        pages: &'a PdfPages<'a>,
        src: &'a Path,
        mask_images: bool,
    ) -> impl Iterator<Item = RenderedPage> + 'a {
        pages.iter().enumerate().filter_map(move |(index, page)| {
            let image = match page
                .render_with_config(&RENDER_CONFIG)
                .and_then(|b| b.as_image())
            {
                Ok(image) => image,
                Err(e) => {
                    warn!("Failed to render page {} of {:?}: {}", index + 1, src, e);
                    return None;
                }
            };

            let excluded = if mask_images {
                image_regions(&page, image.width(), image.height()).unwrap_or_else(|e| {
                    warn!(
                        "Failed to locate images on page {} of {:?}: {}",
                        index + 1,
                        src,
                        e
                    );
                    Vec::new()
                })
            } else {
                Vec::new()
            };

            Some(RenderedPage { image, excluded })
        })
    }

    /// Compares the rendered pages of both PDFs. With `mask_images`, the content of
    /// raster images is compared with a looser block-averaged tolerance
    /// (see [`PixelPerfect::render_pages`]).
    pub fn diff_with<S: AsRef<Path>, T: AsRef<Path>>(
        left: S,
        right: T,
        mask_images: bool,
    ) -> Result<PageDiffs> {
        Self::diff_pages(left, right, mask_images, false)
    }

    /// Like [`Self::diff_with`], but pages that do not differ are kept as well, marked
    /// with [`PageDiff::identical`], so e.g. an image of them can be written even when
    /// the comparison found no problem.
    pub fn diff_all_pages<S: AsRef<Path>, T: AsRef<Path>>(
        left: S,
        right: T,
        mask_images: bool,
    ) -> Result<PageDiffs> {
        Self::diff_pages(left, right, mask_images, true)
    }

    fn diff_pages<S: AsRef<Path>, T: AsRef<Path>>(
        left: S,
        right: T,
        mask_images: bool,
        keep_identical: bool,
    ) -> Result<PageDiffs> {
        let left_document =
            Self::load_document(left.as_ref()).context("Failed to handle left images")?;
        let right_document =
            Self::load_document(right.as_ref()).context("Failed to handle right images")?;
        let (left_pages, right_pages) = (left_document.pages(), right_document.pages());

        // Pages are rendered and compared one at a time, so pages without differences
        // do not have to be held in memory unless they are kept.
        let left_pages = Self::rendered_pages(left_pages, left.as_ref(), mask_images);
        let right_pages = Self::rendered_pages(right_pages, right.as_ref(), mask_images);

        let tolerance = if mask_images {
            MASKED_CHANNEL_TOLERANCE
        } else {
            0
        };

        Ok(left_pages
            .into_iter()
            .zip_longest(right_pages)
            .enumerate()
            .filter_map(|(i, v)| {
                let (left, right, identical) = match v {
                    itertools::EitherOrBoth::Both(l, r) => {
                        let identical = pages_equal(&l, &r, tolerance);
                        if identical && !keep_identical {
                            return None;
                        }
                        (Some(l), Some(r), identical)
                    }
                    itertools::EitherOrBoth::Left(l) => (Some(l), None, false),
                    itertools::EitherOrBoth::Right(r) => (None, Some(r), false),
                };
                Some((
                    i,
                    PageDiff {
                        left,
                        right,
                        tolerance,
                        identical,
                    },
                ))
            })
            .collect())
    }
}

/// Returns `true` if both pages have the same size and no pixel differs beyond
/// `tolerance`, comparing excluded (image) regions by block averages instead of
/// per pixel.
fn pages_equal(left: &RenderedPage, right: &RenderedPage, tolerance: u8) -> bool {
    if tolerance == 0 && left.excluded.is_empty() && right.excluded.is_empty() {
        return left.image == right.image;
    }

    let (left_image, right_image) = (left.image.to_rgba8(), right.image.to_rgba8());
    if left_image.dimensions() != right_image.dimensions() {
        return false;
    }

    let (width, height) = left_image.dimensions();
    let mask = excluded_mask(width, height, &[left, right]);

    !differing_pixels(&left_image, &right_image, &mask, tolerance)
        .iter()
        .any(|d| *d)
}

/// Returns the regions (in pixels of a `width` x `height` rendering) covered by the image
/// objects of `page`, padded to cover anti-aliased edges.
fn image_regions(page: &PdfPage, width: u32, height: u32) -> Result<Vec<PixelRect>> {
    let mut quads = Vec::new();
    let objects = page.objects();
    for index in 0..objects.len() {
        collect_image_quads(objects.get(index)?, &[], &mut quads);
    }

    let clamp = |v: i32, max: u32| v.clamp(0, max as i32) as u32;

    quads
        .into_iter()
        .map(|quad| {
            let corners = [
                (quad.x1(), quad.y1()),
                (quad.x2(), quad.y2()),
                (quad.x3(), quad.y3()),
                (quad.x4(), quad.y4()),
            ]
            .into_iter()
            .map(|(x, y)| page.points_to_pixels(x, y, &RENDER_CONFIG))
            .collect::<Result<Vec<_>, _>>()?;

            let min_x = corners.iter().map(|c| c.0).min().unwrap() - IMAGE_MASK_PADDING;
            let max_x = corners.iter().map(|c| c.0).max().unwrap() + IMAGE_MASK_PADDING;
            let min_y = corners.iter().map(|c| c.1).min().unwrap() - IMAGE_MASK_PADDING;
            let max_y = corners.iter().map(|c| c.1).max().unwrap() + IMAGE_MASK_PADDING;

            Ok(PixelRect {
                left: clamp(min_x, width),
                top: clamp(min_y, height),
                right: clamp(max_x + 1, width),
                bottom: clamp(max_y + 1, height),
            })
        })
        .collect()
}

/// Collects the page-space bounds of every image object in `object`, descending into
/// form XObjects. `form_matrices` are the matrices of the enclosing form XObjects,
/// innermost last, since the bounds of nested objects are given in form space.
fn collect_image_quads(
    object: PdfPageObject,
    form_matrices: &[PdfMatrix],
    out: &mut Vec<PdfQuadPoints>,
) {
    match &object {
        PdfPageObject::Image(_) => {
            if let Ok(quad) = object.bounds() {
                out.push(
                    form_matrices
                        .iter()
                        .rev()
                        .fold(quad, |quad, matrix| quad.transform(*matrix)),
                );
            }
        }
        PdfPageObject::XObjectForm(form) => {
            let Ok(matrix) = form.matrix() else {
                return;
            };
            let matrices = [form_matrices, &[matrix]].concat();
            for index in 0..form.len() {
                if let Ok(child) = form.get(index) {
                    collect_image_quads(child, &matrices, out);
                }
            }
        }
        _ => {}
    }
}

impl Comparer for PixelPerfect {
    fn diff<S: AsRef<Path>, T: AsRef<Path>>(left: S, right: T) -> anyhow::Result<PageDiffs> {
        Self::diff_with(left, right, false)
    }

    fn are_equal<S: AsRef<Path>, T: AsRef<Path>>(left: S, right: T) -> bool {
        let left_images = Self::pdfimages(left).expect("Failed to load left images");
        let right_images = Self::pdfimages(right).expect("Failed to load right images");

        left_images
            .iter()
            .zip(right_images.iter())
            .all(|(left_image, right_image)| left_image == right_image)
    }
}

#[cfg(test)]
mod tests {
    use image::{DynamicImage, Rgba, RgbaImage};

    use super::{PixelRect, RenderedPage, pages_equal};

    fn page<F: Fn(u32, u32) -> [u8; 4]>(
        width: u32,
        height: u32,
        pixel: F,
        excluded: Vec<PixelRect>,
    ) -> RenderedPage {
        RenderedPage {
            image: DynamicImage::ImageRgba8(RgbaImage::from_fn(width, height, |x, y| {
                Rgba(pixel(x, y))
            })),
            excluded,
        }
    }

    const WHOLE: PixelRect = PixelRect {
        left: 0,
        top: 0,
        right: 16,
        bottom: 16,
    };

    #[test]
    fn pages_equal_uses_block_average_inside_excluded_region() {
        // Per-pixel differences of up to 127 are tolerated as long as each
        // block's average is preserved, as resampling does.
        let checker = page(
            16,
            16,
            |x, y| {
                if (x + y) % 2 == 0 {
                    [0, 0, 0, 255]
                } else {
                    [255, 255, 255, 255]
                }
            },
            vec![WHOLE],
        );
        let grey = page(16, 16, |_, _| [128, 128, 128, 255], vec![WHOLE]);

        assert!(pages_equal(&checker, &grey, 32));
    }

    #[test]
    fn pages_equal_detects_rearranged_content_inside_excluded_region() {
        // Left half red / right half green versus top half red / bottom half
        // green: the same colors, but arranged differently, as when an
        // orientation is baked into the pixels.
        let halves = page(
            16,
            16,
            |x, _| {
                if x < 8 {
                    [255, 0, 0, 255]
                } else {
                    [0, 255, 0, 255]
                }
            },
            vec![WHOLE],
        );
        let rotated = page(
            16,
            16,
            |_, y| {
                if y < 8 {
                    [255, 0, 0, 255]
                } else {
                    [0, 255, 0, 255]
                }
            },
            vec![WHOLE],
        );

        assert!(!pages_equal(&halves, &rotated, 32));
    }

    #[test]
    fn pages_equal_detects_change_outside_excluded_region() {
        let left = page(
            16,
            16,
            |_, _| [255, 255, 255, 255],
            vec![PixelRect {
                left: 0,
                top: 0,
                right: 8,
                bottom: 16,
            }],
        );
        let right = page(
            16,
            16,
            |x, _| {
                if x >= 8 {
                    [0, 0, 0, 255]
                } else {
                    [255, 255, 255, 255]
                }
            },
            vec![PixelRect {
                left: 0,
                top: 0,
                right: 8,
                bottom: 16,
            }],
        );

        assert!(!pages_equal(&left, &right, 32));
    }

    #[test]
    fn pages_equal_without_excluded_regions_is_exact() {
        let white = page(8, 8, |_, _| [255, 255, 255, 255], vec![]);
        let almost = page(
            8,
            8,
            |x, y| {
                if (x, y) == (0, 0) {
                    [254, 255, 255, 255]
                } else {
                    [255, 255, 255, 255]
                }
            },
            vec![],
        );

        assert!(!pages_equal(&white, &almost, 0));
    }
}
