//! The document model: a rope, one caret, and undo.
//! The window draws this; it does not own a second copy of the text.

mod breakpoints;
mod buffer;
mod folding;
mod multi;
mod smart;

pub use buffer::{Buffer, Motion};
pub use folding::Folding;
