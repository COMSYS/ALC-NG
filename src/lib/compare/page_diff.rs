use image::{DynamicImage, RgbaImage};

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

/// A rendered PDF page together with the regions compared with a looser tolerance.
#[derive(Debug, Clone)]
pub struct RenderedPage {
    /// The unmodified rendering of the page.
    pub image: DynamicImage,
    /// Regions (e.g. raster images) whose content is compared by block averages
    /// instead of per pixel, since resizing or re-encoding an image changes its
    /// pixels while preserving their local average.
    pub excluded: Vec<PixelRect>,
}

/// Side length of the square blocks that excluded regions are compared in.
const MASKED_BLOCK_SIZE: u32 = 8;

/// Marks every pixel covered by an excluded region of any of `pages`.
pub(crate) fn excluded_mask(width: u32, height: u32, pages: &[&RenderedPage]) -> Vec<bool> {
    let mut mask = vec![false; width as usize * height as usize];
    for rect in pages.iter().flat_map(|p| &p.excluded) {
        for y in rect.top..rect.bottom.min(height) {
            for x in rect.left..rect.right.min(width) {
                mask[y as usize * width as usize + x as usize] = true;
            }
        }
    }
    mask
}

/// Returns, for every pixel of `left` and `right`, whether it differs beyond
/// `tolerance`. Pixels outside excluded regions are compared per channel, as
/// before. Blocks fully inside an excluded region are compared by their mean
/// channel values instead, so resampling that preserves local averages passes
/// while a change of the content's arrangement (e.g. a baked rotation) does
/// not. Excluded pixels in blocks that only partly lie inside a region are not
/// compared, since they are anti-aliased edges whose sampling depends on the
/// source resolution.
///
/// Two consequences of this:
/// - The position and size of a region are not compared themselves. A moved image is
///   only detected by its content, so moving one that looks like the page background
///   (e.g. a white image) is not reported.
/// - Images resized to a low resolution can be reported as different: once a source
///   pixel is not much smaller than a block, sharp details such as thin lines change
///   the block averages.
///
/// Both images must have the same dimensions.
pub(crate) fn differing_pixels(
    left: &RgbaImage,
    right: &RgbaImage,
    excluded: &[bool],
    tolerance: u8,
) -> Vec<bool> {
    let (width, height) = left.dimensions();
    debug_assert_eq!(left.dimensions(), right.dimensions());
    debug_assert_eq!(excluded.len(), width as usize * height as usize);

    let mut differs = vec![false; width as usize * height as usize];
    let (left_raw, right_raw) = (left.as_raw(), right.as_raw());
    let (left_stride, right_stride) = (width as usize * 4, width as usize * 4);

    for block_top in (0..height).step_by(MASKED_BLOCK_SIZE as usize) {
        for block_left in (0..width).step_by(MASKED_BLOCK_SIZE as usize) {
            let block_right = (block_left + MASKED_BLOCK_SIZE).min(width);
            let block_bottom = (block_top + MASKED_BLOCK_SIZE).min(height);

            let fully_excluded = (block_top..block_bottom).all(|y| {
                (block_left..block_right)
                    .all(|x| excluded[y as usize * width as usize + x as usize])
            });

            if fully_excluded {
                let mut left_sums = [0u32; 4];
                let mut right_sums = [0u32; 4];
                for y in block_top..block_bottom {
                    for x in block_left..block_right {
                        let l = &left_raw[y as usize * left_stride + x as usize * 4..][..4];
                        let r = &right_raw[y as usize * right_stride + x as usize * 4..][..4];
                        for (sum, value) in left_sums.iter_mut().zip(l) {
                            *sum += u32::from(*value);
                        }
                        for (sum, value) in right_sums.iter_mut().zip(r) {
                            *sum += u32::from(*value);
                        }
                    }
                }
                let count = f64::from((block_right - block_left) * (block_bottom - block_top));
                if left_sums.iter().zip(right_sums.iter()).any(|(l, r)| {
                    f64::from((*l as i32 - *r as i32).unsigned_abs()) / count > f64::from(tolerance)
                }) {
                    for y in block_top..block_bottom {
                        for x in block_left..block_right {
                            differs[y as usize * width as usize + x as usize] = true;
                        }
                    }
                }
            } else {
                for y in block_top..block_bottom {
                    for x in block_left..block_right {
                        let index = y as usize * width as usize + x as usize;
                        if excluded[index] {
                            continue;
                        }
                        let l = &left_raw[y as usize * left_stride + x as usize * 4..][..4];
                        let r = &right_raw[y as usize * right_stride + x as usize * 4..][..4];
                        if l.iter().zip(r).any(|(l, r)| l.abs_diff(*r) > tolerance) {
                            differs[index] = true;
                        }
                    }
                }
            }
        }
    }

    differs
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
                flags[y as usize * width as usize + x as usize] |=
                    if rect.on_border(x, y, EXCLUDED_OUTLINE_WIDTH) {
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
    /// Maximum per-channel difference that was tolerated in the comparison:
    /// per pixel outside excluded regions, as block averages inside them.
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

        let left_image = left.image.to_rgba8();
        let right_image = right.image.to_rgba8();

        let width = left_image.width().max(right_image.width());
        let height = left_image.height().max(right_image.height());
        let mask = excluded_mask(width, height, &[left, right]);

        let differs = if left_image.dimensions() == right_image.dimensions() {
            differing_pixels(&left_image, &right_image, &mask, self.tolerance)
        } else {
            // Pages of different sizes cannot be compared by blocks; fall back to
            // a per-pixel comparison over the overlapping area.
            let mut differs = vec![false; width as usize * height as usize];
            let (left_raw, right_raw) = (left_image.as_raw(), right_image.as_raw());
            for y in 0..height {
                for x in 0..width {
                    let index = y as usize * width as usize + x as usize;
                    let in_left = x < left_image.width() && y < left_image.height();
                    let in_right = x < right_image.width() && y < right_image.height();
                    if !in_left || !in_right {
                        differs[index] = true;
                    } else if !mask[index] {
                        let l = &left_raw
                            [y as usize * left_image.width() as usize * 4 + x as usize * 4..][..4];
                        let r = &right_raw
                            [y as usize * right_image.width() as usize * 4 + x as usize * 4..][..4];
                        differs[index] = l
                            .iter()
                            .zip(r)
                            .any(|(l, r)| l.abs_diff(*r) > self.tolerance);
                    }
                }
            }
            differs
        };

        let right_rgb = right.image.to_rgb8();
        let (right_raw, right_rgb_stride) = (right_rgb.as_raw(), right_rgb.width() as usize * 3);

        compose(width, height, &[left, right], changed_color, |x, y| {
            if x >= right_rgb.width() || y >= right_rgb.height() {
                return ([0; 3], true);
            }
            // Show the original (unmasked) content of the cleaned version.
            let base = &right_raw[y as usize * right_rgb_stride + x as usize * 3..][..3];
            (
                [base[0], base[1], base[2]],
                differs[y as usize * width as usize + x as usize],
            )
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

    fn rgba_image<F: Fn(u32, u32) -> [u8; 4]>(width: u32, height: u32, pixel: F) -> RgbaImage {
        RgbaImage::from_fn(width, height, |x, y| image::Rgba(pixel(x, y)))
    }

    #[test]
    fn differing_pixels_compares_fully_masked_blocks_by_average() {
        let white = rgba_image(8, 8, |_, _| [255, 255, 255, 255]);
        let one_black = rgba_image(8, 8, |x, y| {
            if (x, y) == (0, 0) {
                [0, 0, 0, 255]
            } else {
                [255, 255, 255, 255]
            }
        });
        let half_black = rgba_image(8, 8, |x, _| {
            if x < 4 {
                [0, 0, 0, 255]
            } else {
                [255, 255, 255, 255]
            }
        });
        let mask = vec![true; 64];

        // A single resampled pixel does not move the block average beyond the tolerance.
        assert!(
            !differing_pixels(&white, &one_black, &mask, 32)
                .iter()
                .any(|d| *d)
        );
        // Swapping half of a block's pixels does.
        assert!(
            differing_pixels(&white, &half_black, &mask, 32)
                .iter()
                .all(|d| *d)
        );
    }

    #[test]
    fn differing_pixels_ignores_masked_pixels_in_partly_masked_blocks() {
        let left = rgba_image(16, 8, |_, _| [255, 255, 255, 255]);
        let right = rgba_image(16, 8, |x, y| {
            if (x, y) == (4, 0) {
                [0, 0, 0, 255]
            } else {
                [255, 255, 255, 255]
            }
        });
        // The region covers the middle of the page, so no block lies fully inside it.
        let mask = excluded_mask(
            16,
            8,
            &[&RenderedPage {
                image: DynamicImage::ImageRgba8(left.clone()),
                excluded: vec![PixelRect {
                    left: 4,
                    top: 0,
                    right: 12,
                    bottom: 8,
                }],
            }],
        );

        assert!(
            !differing_pixels(&left, &right, &mask, 32)
                .iter()
                .any(|d| *d)
        );
    }

    #[test]
    fn differing_pixels_respects_tolerance_outside_masked_regions() {
        let left = rgba_image(8, 8, |_, _| [100, 100, 100, 255]);
        let right = rgba_image(8, 8, |_, _| [110, 100, 100, 255]);
        let mask = vec![false; 64];

        assert!(
            !differing_pixels(&left, &right, &mask, 16)
                .iter()
                .any(|d| *d)
        );
        assert!(differing_pixels(&left, &right, &mask, 8).iter().all(|d| *d));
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
    fn visualize_marks_excluded_block_with_changed_average_as_changed() {
        let whole = PixelRect {
            left: 0,
            top: 0,
            right: 20,
            bottom: 20,
        };
        let diff = PageDiff {
            left: Some(page([255, 255, 255], vec![whole])),
            right: Some(page([0, 0, 0], vec![whole])),
            tolerance: 32,
            identical: false,
        };
        let image = diff.visualize([255, 0, 0]).to_rgb8();

        // Inside a block whose average changed beyond the tolerance
        assert_eq!(image.get_pixel(10, 10).0, [255, 0, 0]);
    }

    #[test]
    fn visualize_keeps_excluded_block_within_tolerance_unmarked() {
        let whole = PixelRect {
            left: 0,
            top: 0,
            right: 20,
            bottom: 20,
        };
        let right = RenderedPage {
            image: DynamicImage::ImageRgba8(rgba_image(20, 20, |x, y| {
                if (x, y) == (0, 0) {
                    [0, 0, 0, 255]
                } else {
                    [255, 255, 255, 255]
                }
            })),
            excluded: vec![whole],
        };
        let diff = PageDiff {
            left: Some(page([255, 255, 255], vec![whole])),
            right: Some(right),
            tolerance: 32,
            identical: true,
        };
        let image = diff.visualize([255, 0, 0]).to_rgb8();

        // Tinted, but not marked as differing: one pixel does not move the average.
        assert_eq!(image.get_pixel(10, 10).0, [178, 209, 255]);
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
