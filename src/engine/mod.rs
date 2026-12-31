//! The engine this binary recognizes with: TinyASR, always. There is no
//! runtime switch and no feature flag; tests drive the session with a
//! scripted engine through the `crate::asr` seam instead.

pub mod tinyasr;

use crate::asr::Engine;

/// Build the backend this binary was compiled with.
pub fn compiled_in() -> Box<dyn Engine> {
    Box::new(tinyasr::TinyAsr)
}
