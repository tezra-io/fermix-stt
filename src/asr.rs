//! The recognition seam.
//!
//! [`Engine`] loads the process's one language pack; a [`Pack`] recognizes a
//! recording whole or opens one live [`Listener`]. The binary's engine is
//! TinyASR (`crate::engine`); the seam exists so the session's protocol
//! obligations can be driven by a scripted engine in tests, with no pack.
//!
//! What crosses the seam is TinyASR's own vocabulary ([`tinyasr::Word`],
//! [`tinyasr::Event`]): a scripted engine says exactly what TinyASR would.

use std::path::Path;

use crate::protocol::ErrorCode;

/// Why recognition could not do its job.
#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    /// The pack is missing, incomplete, or unreadable.
    #[error("cannot load the pack in {dir}: {detail}")]
    PackLoad {
        /// The pack folder that was rejected.
        dir: String,
        /// Why it was rejected.
        detail: String,
    },
    /// The language is not one the pack has, or more than one was given.
    #[error("{0}")]
    Language(String),
    /// Recognition itself broke a rule it keeps.
    #[error("recognition failed: {0}")]
    Recognition(String),
}

impl EngineError {
    /// The wire error code this maps to.
    pub fn code(&self) -> ErrorCode {
        match self {
            EngineError::PackLoad { .. } => ErrorCode::ModelLoadFailed,
            EngineError::Language(_) => ErrorCode::BadRequest,
            EngineError::Recognition(_) => ErrorCode::Internal,
        }
    }
}

/// The compiled-in backend: loads the process's pack.
pub trait Engine {
    /// Load the pack in `dir`. Called per request, never at startup: `hello`
    /// must go out before the pack touches disk.
    fn load(&self, dir: &Path) -> Result<Box<dyn Pack>, EngineError>;
}

/// A loaded pack: recognition in any one of its languages.
pub trait Pack {
    /// A whole recording, 16 kHz mono f32 in [-1, 1], in `language`: its words, in order.
    fn transcribe(&self, language: &str, pcm: &[f32]) -> Result<Vec<tinyasr::Word>, EngineError>;

    /// A live stream in `language`, borrowing the pack while it runs.
    fn listen<'p>(&'p self, language: &str) -> Result<Box<dyn Listener + 'p>, EngineError>;
}

/// One live stream: audio in, TinyASR's events out.
pub trait Listener {
    /// More audio, 16 kHz mono f32 in [-1, 1].
    fn push(&mut self, pcm: &[f32]) -> Vec<tinyasr::Event>;

    /// No more audio: whatever is open is settled.
    fn finish(&mut self) -> Vec<tinyasr::Event>;
}
