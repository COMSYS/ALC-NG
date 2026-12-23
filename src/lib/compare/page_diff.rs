use std::borrow::Cow;

use image::{DynamicImage, Rgba, RgbaImage};

/// Color used to paint over excluded regions before comparing pages.
const EXCLUDED_FILL_COLOR: Rgba<u8> = Rgba([255, 0, 255, 255]);

/// Color used to highlight excluded regions in visualizations.
const EXCLUDED_OVERLAY_COLOR: [u8; 3] = [0, 102, 255];

/// Opacity of the tint over excluded regions in visualizations.
const EXCLUDED_OVERLAY_ALPHA: f32 = 0.3;

/// Width (in pixels) of the outline around excluded regions in visualizations.
const EXCLUDED_OUTLINE_WIDTH: u32 = 3;

/// An axis-aligned rectangle in pixel coordinates; `right` and `bottom` are exclusive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PixelRect {
    pub left: u32,
    pub top: u32,
    pub right: u32,
    pub bottom: u32,
}

impl PixelRect {
    pub fn contains(&self, x: u32, y: u32) -> bool {
        (self.left..self.right).contains(&x) && (self.top..self.bottom).contains(&y)
    }

    /// Returns `true` if the pixel lies within `width` pixels of the rectangle's border
    /// (inside the rectangle).
    fn on_border(&self, x: u32, y: u32, width: u32) -> bool {
        self.contains(x, y)
            && (x < self.left + width
                || x + width >= self.right
                || y < self.top + width
                || y + width >= self.bottom)
    }
}

/// A rendered PDF page together with the regions excluded from the comparison.
#[derive(Debug, Clone)]
pub struct RenderedPage {
    /// The unmodified rendering of the page.
    pub image: DynamicImage,
    /// Regions (e.g. raster images) whose content is not compared.
    pub excluded: Vec<PixelRect>,
}

impl RenderedPage {
    /// Returns the rendering with all excluded regions painted over with a solid color.
    /// Comparing these images ignores the content of excluded regions, but not their
    /// position and size.
    pub fn masked(&self) -> RgbaImage {
        let mut image = self.image.to_rgba8();
        for rect in &self.excluded {
            for y in rect.top..rect.bottom.min(image.height()) {
                for x in rect.left..rect.right.min(image.width()) {
                    image.put_pixel(x, y, EXCLUDED_FILL_COLOR);
                }
            }
        }
        image
    }

    /// Like [`Self::masked`], but borrows the rendering instead of copying it if there
    /// is nothing to paint over.
    pub(crate) fn masked_view(&self) -> Cow<'_, RgbaImage> {
        match self.image.as_rgba8() {
            Some(image) if self.excluded.is_empty() => Cow::Borrowed(image),
            _ => Cow::Owned(self.masked()),
        }
    }
}

const FLAG_EXCLUDED: u8 = 1;
const FLAG_BORDER: u8 = 2;

/// Marks, for every pixel of a `width` x `height` image, whether it lies within an
/// excluded region of any of `pages` and whether it is on the outline of one.
fn region_flags(width: u32, height: u32, pages: &[&RenderedPage]) -> Vec<u8> {
    let mut flags = vec![0u8; width as usize * height as usize];
    for rect in pages.iter().flat_map(|p| &p.excluded) {
        for y in rect.top..rect.bottom.min(height) {
            for x in rect.left..rect.right.min(width) {
                flags[y as usize * width as usize + x as usize] |= if rect.on_border(
                    x,
                    y,
                    EXCLUDED_OUTLINE_WIDTH,
                ) {
                    FLAG_EXCLUDED | FLAG_BORDER
                } else {
                    FLAG_EXCLUDED
                };
            }
        }
    }
    flags
}

/// The pages of one page number in the left and right PDF (either of which may be
/// missing) and the result of their comparison.
#[derive(Debug, Clone)]
pub struct PageDiff {
    pub left: Option<RenderedPage>,
    pub right: Option<RenderedPage>,
    /// Maximum per-channel difference that was tolerated in the comparison.
    pub tolerance: u8,
    /// `true` if the pages exist on both sides and do not differ beyond `tolerance`,
    /// i.e. the comparison found no problem with this page.
    pub identical: bool,
}

impl PageDiff {
    /// Number of regions excluded from the comparison on either side.
    pub fn excluded_count(&self) -> usize {
        [&self.left, &self.right]
            .into_iter()
            .flatten()
            .map(|p| p.excluded.len())
            .sum()
    }

    /// Renders an image of the difference: the cleaned (right) page, or whichever page
    /// exists, with excluded regions of both sides tinted and outlined in blue and
    /// differing pixels in `changed_color`.
    pub fn visualize(&self, changed_color: [u8; 3]) -> DynamicImage {
        let (left, right) = match (&self.left, &self.right) {
            (Some(l), Some(r)) => (l, r),
            (Some(p), None) | (None, Some(p)) => {
                let image = p.image.to_rgb8();
                return compose(
                    image.width(),
                    image.height(),
                    &[p],
                    changed_color,
                    |x, y| (image.get_pixel(x, y).0, false),
                );
            }
            (None, None) => return DynamicImage::new_rgb8(0, 0),
        };

        let (left_masked, right_masked) = (left.masked_view(), right.masked_view());
        let right_image = right.image.to_rgb8();

        let width = left_masked.width().max(right_masked.width());
        let height = left_masked.height().max(right_masked.height());

        let (left_raw, right_raw) = (left_masked.as_raw(), right_masked.as_raw());
        let (left_stride, right_stride) = (
            left_masked.width() as usize * 4,
            right_masked.width() as usize * 4,
        );
        let right_rgb = right_image.as_raw();
        let right_rgb_stride = right_image.width() as usize * 3;

        compose(width, height, &[left, right], changed_color, |x, y| {
            let (x, y) = (x as usize, y as usize);
            let in_bounds = |i: &RgbaImage| x < i.width() as usize && y < i.height() as usize;

            if !in_bounds(&left_masked) || !in_bounds(&right_masked) {
                return ([0; 3], true);
            }

            let l = &left_raw[y * left_stride + x * 4..][..4];
            let r = &right_raw[y * right_stride + x * 4..][..4];
            let differs = l
                .iter()
                .zip(r)
                .any(|(l, r)| l.abs_diff(*r) > self.tolerance);

            // Show the original (unmasked) content of the cleaned version.
            let base = &right_rgb[y * right_rgb_stride + x * 3..][..3];
            ([base[0], base[1], base[2]], differs)
        })
    }
}

/// Builds a `width` x `height` image from the base color of every pixel and whether it
/// differs (as returned by `pixel`). Layers, from bottom to top: the base color, a tint
/// over the excluded regions of all `pages`, `changed_color` for differing pixels, and
/// the outlines of the excluded regions.
fn compose(
    width: u32,
    height: u32,
    pages: &[&RenderedPage],
    changed_color: [u8; 3],
    pixel: impl Fn(u32, u32) -> ([u8; 3], bool),
) -> DynamicImage {
    let blend = |c: u8, o: u8| {
        (f32::from(c) * (1.0 - EXCLUDED_OVERLAY_ALPHA) + f32::from(o) * EXCLUDED_OVERLAY_ALPHA)
            as u8
    };

    let flags = region_flags(width, height, pages);
    let mut buffer = Vec::with_capacity(flags.len() * 3);

    for y in 0..height {
        for x in 0..width {
            let flag = flags[y as usize * width as usize + x as usize];
            if flag & FLAG_BORDER != 0 {
                buffer.extend_from_slice(&EXCLUDED_OVERLAY_COLOR);
                continue;
            }

            let (base, differs) = pixel(x, y);
            if differs {
                buffer.extend_from_slice(&changed_color);
            } else if flag & FLAG_EXCLUDED != 0 {
                buffer.extend([0, 1, 2].map(|i| blend(base[i], EXCLUDED_OVERLAY_COLOR[i])));
            } else {
                buffer.extend_from_slice(&base);
            }
        }
    }

    DynamicImage::ImageRgb8(
        image::RgbImage::from_raw(width, height, buffer)
            .expect("buffer holds exactly width * height pixels"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(color: [u8; 3], excluded: Vec<PixelRect>) -> RenderedPage {
        RenderedPage {
            image: DynamicImage::ImageRgb8(image::RgbImage::from_pixel(20, 20, image::Rgb(color))),
            excluded,
        }
    }

    const RECT: PixelRect = PixelRect {
        left: 5,
        top: 5,
        right: 15,
        bottom: 15,
    };

    #[test]
    fn masked_paints_excluded_regions() {
        let masked = page([255, 255, 255], vec![RECT]).masked();

        assert_eq!(*masked.get_pixel(10, 10), EXCLUDED_FILL_COLOR);
        assert_eq!(*masked.get_pixel(2, 2), Rgba([255, 255, 255, 255]));
    }

    #[test]
    fn visualize_tints_and_outlines_excluded_regions() {
        let diff = PageDiff {
            left: Some(page([255, 255, 255], vec![RECT])),
            right: Some(page([255, 255, 255], vec![RECT])),
            tolerance: 0,
            identical: false,
        };
        let image = diff.visualize([255, 0, 0]).to_rgb8();

        // Outside: unchanged
        assert_eq!(image.get_pixel(0, 0).0, [255, 255, 255]);
        // Border: outline color
        assert_eq!(image.get_pixel(5, 10).0, EXCLUDED_OVERLAY_COLOR);
        // Inside: tinted, but neither white nor the diff color
        let inside = image.get_pixel(10, 10).0;
        assert_ne!(inside, [255, 255, 255]);
        assert_ne!(inside, [255, 0, 0]);
    }

    #[test]
    fn visualize_marks_moved_excluded_regions_as_changed() {
        let moved = PixelRect {
            left: 0,
            right: 10,
            ..RECT
        };
        let diff = PageDiff {
            left: Some(page([255, 255, 255], vec![RECT])),
            right: Some(page([255, 255, 255], vec![moved])),
            tolerance: 0,
            identical: false,
        };
        let image = diff.visualize([255, 0, 0]).to_rgb8();

        // Only covered on the left (and not on an outline)
        assert_eq!(image.get_pixel(11, 10).0, [255, 0, 0]);
        // Covered on both sides
        assert_ne!(image.get_pixel(7, 10).0, [255, 0, 0]);
    }

    #[test]
    fn visualize_respects_tolerance() {
        let diff = PageDiff {
            left: Some(page([100, 100, 100], vec![])),
            right: Some(page([110, 100, 100], vec![])),
            tolerance: 16,
            identical: false,
        };

        assert_eq!(
            diff.visualize([255, 0, 0]).to_rgb8().get_pixel(3, 3).0,
            [110, 100, 100]
        );
    }
}
