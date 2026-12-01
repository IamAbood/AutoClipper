//! Clipper pipeline library. No UI code lives here.

pub mod analyze;
pub mod audio;
pub mod avatar;
pub mod captions;
pub mod export;
pub mod fetch;
pub mod follow;
pub mod ideas;
pub mod job;
pub mod models;
pub mod paths;
pub mod render;
pub mod score;
pub mod settings;
pub mod signals;
pub mod tools;
pub mod transcribe;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// Shared cancel flag. Set it to `true` from any thread to stop the running operation.
pub type Cancel = Arc<AtomicBool>;

/// Progress callback: (stage label, fraction 0..=1, or NaN when unknown).
pub type Progress<'a> = &'a (dyn Fn(&str, f64) + Send + Sync);

/// Returned (wrapped in anyhow) when an operation stops because the user cancelled.
#[derive(Debug, thiserror::Error)]
#[error("cancelled")]
pub struct Cancelled;

pub fn check_cancel(cancel: &Cancel) -> anyhow::Result<()> {
    if cancel.load(Ordering::Relaxed) {
        return Err(Cancelled.into());
    }
    Ok(())
}
