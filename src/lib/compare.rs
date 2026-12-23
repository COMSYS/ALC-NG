mod comparer;
mod image_placements;
mod page_diff;
mod pixel_perfect;

pub use comparer::{Comparer, PageDiffs};
pub use image_placements::{ImagePlacement, visit_image_placements};
pub use page_diff::{PageDiff, PixelRect, RenderedPage};
pub use pixel_perfect::PixelPerfect;
