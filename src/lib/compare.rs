mod comparer;
mod page_diff;
mod pixel_perfect;

pub use comparer::{Comparer, PageDiffs};
pub use page_diff::{PageDiff, PixelRect, RenderedPage};
pub use pixel_perfect::PixelPerfect;
