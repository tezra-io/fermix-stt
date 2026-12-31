//! TinyASR over a pack folder: `model.tzf` and `silero_vad.onnx`.
//!
//! One thread (TinyASR's default): a live stream needs about a quarter of one
//! core on an Apple M-series machine, and more threads would only make a
//! second stream compete with the first. The paragraph model and the language
//! detector are not loaded, so recognition never rewrites settled words
//! (`Event::Replace`) and never picks a language.

use std::path::Path;
use std::time::Instant;

use crate::asr::{Engine, EngineError, Listener, Pack};

/// The recognizer's file in a pack folder.
pub const MODEL_FILE: &str = "model.tzf";
/// The voice detector's file in a pack folder.
pub const VAD_FILE: &str = "silero_vad.onnx";

/// The TinyASR engine.
pub struct TinyAsr;

impl Engine for TinyAsr {
    fn load(&self, dir: &Path) -> Result<Box<dyn Pack>, EngineError> {
        let (model, vad) = (dir.join(MODEL_FILE), dir.join(VAD_FILE));
        for file in [&model, &vad] {
            if !file.is_file() {
                return Err(pack_error(dir, format!("{} is missing", file.display())));
            }
        }
        let models = tinyasr::Models::load_file(&model, &vad).map_err(|e| pack_error(dir, e))?;
        Ok(Box::new(TinyPack { models }))
    }
}

fn pack_error(dir: &Path, detail: impl Into<String>) -> EngineError {
    EngineError::PackLoad {
        dir: dir.display().to_string(),
        detail: detail.into(),
    }
}

struct TinyPack {
    models: tinyasr::Models,
}

impl Pack for TinyPack {
    fn transcribe(&self, language: &str, pcm: &[f32]) -> Result<Vec<tinyasr::Word>, EngineError> {
        let mut transcription =
            tinyasr::Transcription::new(&self.models, language, tinyasr::DEFAULT_BEAM)
                .map_err(EngineError::Language)?;
        transcription.push(pcm);
        transcription.finish();
        Ok(transcription.flatten().collect())
    }

    fn listen<'p>(&'p self, language: &str) -> Result<Box<dyn Listener + 'p>, EngineError> {
        // Re-checks are spaced by how long they took, measured on this clock.
        let start = Instant::now();
        let options = tinyasr::Options {
            clock: Some(Box::new(move || start.elapsed().as_secs_f64())),
            ..Default::default()
        };
        let session = tinyasr::Session::new(&self.models, language, options)
            .map_err(EngineError::Language)?;
        Ok(Box::new(TinyListener { session }))
    }
}

struct TinyListener<'p> {
    session: tinyasr::Session<'p>,
}

impl Listener for TinyListener<'_> {
    fn push(&mut self, pcm: &[f32]) -> Vec<tinyasr::Event> {
        self.session.push(pcm)
    }

    fn finish(&mut self) -> Vec<tinyasr::Event> {
        self.session.finish()
    }
}
