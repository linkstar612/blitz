//! Text painting.

mod parley;
mod snap;

pub(crate) use self::parley::*;
pub(crate) use self::snap::{RunSnaps, dom_text_raster};
