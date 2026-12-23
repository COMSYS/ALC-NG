//! Locates the raster images drawn in a PDF and the resolution they are rendered at.

use std::path::Path;

use anyhow::Result;
use image::RgbImage;
use log::warn;
use pdfium_render::prelude::{
    PdfMatrix, PdfPageImageObject, PdfPageObject, PdfPageObjectCommon, PdfPageObjectsCommon,
    PdfQuadPoints,
};

use crate::compare::PixelPerfect;

/// A raster image drawn on a page of a PDF.
///
/// An image that is drawn several times (e.g. the same file included twice) is visited
/// once per placement.
pub struct ImagePlacement<'a> {
    object: &'a PdfPageImageObject<'a>,
    /// Index of the page (starting at 0).
    pub page: usize,
    /// Width of the image in pixels.
    pub width: u32,
    /// Height of the image in pixels.
    pub height: u32,
    /// Rendered resolution along the x axis of the image, in pixels per inch.
    pub dpi_x: f64,
    /// Rendered resolution along the y axis of the image, in pixels per inch.
    pub dpi_y: f64,
}

impl ImagePlacement<'_> {
    /// The image data as stored in the PDF, still encoded. For JPEGs, pdfTeX embeds the
    /// file unchanged.
    pub fn raw_data(&self) -> Result<Vec<u8>> {
        Ok(self.object.get_raw_image_data()?)
    }

    /// The decoded pixels of the image, without its soft mask (alpha channel).
    pub fn rgb8(&self) -> Result<RgbImage> {
        Ok(self.object.get_raw_image()?.to_rgb8())
    }

    /// The lower of the two rendered resolutions.
    pub fn min_dpi(&self) -> f64 {
        self.dpi_x.min(self.dpi_y)
    }
}

/// Calls `visit` for every raster image drawn in the PDF at `pdf`, including images in
/// form XObjects (e.g. included PDF figures or boxes).
pub fn visit_image_placements(pdf: &Path, mut visit: impl FnMut(&ImagePlacement)) -> Result<()> {
    let document = PixelPerfect::load_document(pdf)?;

    for (index, page) in document.pages().iter().enumerate() {
        let objects = page.objects();
        for object in objects.iter() {
            visit_object(&object, index, &[], &mut visit);
        }
    }

    Ok(())
}

/// Visits the image placements of `object`. `form_matrices` are the matrices of the
/// enclosing form XObjects, innermost last, since nested objects are given in form space.
fn visit_object(
    object: &PdfPageObject,
    page: usize,
    form_matrices: &[PdfMatrix],
    visit: &mut impl FnMut(&ImagePlacement),
) {
    match object {
        PdfPageObject::Image(image) => {
            let (Ok(width), Ok(height), Ok(bounds)) =
                (image.width(), image.height(), object.bounds())
            else {
                warn!("Failed to read an image on page {}", page + 1);
                return;
            };
            let bounds = form_matrices
                .iter()
                .rev()
                .fold(bounds, |quad, matrix| quad.transform(*matrix));
            let (width, height) = (width.max(0) as u32, height.max(0) as u32);
            let (extent_x, extent_y) = extents(&bounds);

            // An image that is not drawn with a positive size is not visible.
            if width == 0 || height == 0 || extent_x <= 0.0 || extent_y <= 0.0 {
                return;
            }

            visit(&ImagePlacement {
                object: image,
                page,
                width,
                height,
                dpi_x: width as f64 * 72.0 / extent_x,
                dpi_y: height as f64 * 72.0 / extent_y,
            });
        }
        PdfPageObject::XObjectForm(form) => {
            let Ok(matrix) = form.matrix() else {
                return;
            };
            let matrices = [form_matrices, &[matrix]].concat();
            for child in form.iter() {
                visit_object(&child, page, &matrices, visit);
            }
        }
        _ => {}
    }
}

/// Lengths (in points) of the edges of the transformed unit square of an image: the
/// first edge is the image's x axis, the second its y axis. Using the edges instead of the
/// bounding box keeps the result correct for rotated images.
fn extents(quad: &PdfQuadPoints) -> (f64, f64) {
    let distance = |(x1, y1): (f32, f32), (x2, y2): (f32, f32)| {
        ((x2 - x1) as f64).hypot((y2 - y1) as f64)
    };
    let p1 = (quad.x1().value, quad.y1().value);
    let p2 = (quad.x2().value, quad.y2().value);
    let p3 = (quad.x3().value, quad.y3().value);

    (distance(p1, p2), distance(p2, p3))
}
