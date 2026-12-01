//! Whisper ggml model catalogue + downloader.

use crate::{fetch, paths, Cancel, Progress};
use anyhow::{bail, Result};
use std::path::PathBuf;

pub const DEFAULT_MODEL: &str = "large-v3-turbo";

/// (name, size in bytes, sha256) from huggingface.co/ggerganov/whisper.cpp.
pub const MODELS: &[(&str, u64, &str)] = &[
    ("large-v3-turbo", 1_624_555_275, "1fc70f774d38eb169993ac391eea357ef47c88757ef72ee5943879b7e8e2bc69"),
    ("large-v3-turbo-q5_0", 574_041_195, "394221709cd5ad1f40c46e6031ca61bce88931e6e088c188294c6d5a55ffa7e2"),
    ("medium", 1_533_763_059, "6c14d5adee5f86394037b4e4e8b59f1673b6cee10e3cf0b11bbdbee79c156208"),
    ("small", 487_601_967, "1be3a9b2063867b937e64e2ec7483364a79917e157fa98c5d94b5c1fffea987b"),
    ("base", 147_951_465, "60ed5bc3dd14eea856493d334349b405782ddcaf0028d4b5df4088345fba2efe"),
    ("tiny", 77_691_713, "be07e048e1e599ad46341c8d2a135645097a538221678b7acdd1b1919c6e1b21"),
];

/// Silero voice-activity model used by whisper.cpp to skip music/silence (stops hallucinated text).
pub const VAD_FILE: &str = "ggml-silero-v6.2.0.bin";
const VAD_SHA: &str = "2aa269b785eeb53a82983a20501ddf7c1d9c48e33ab63a41391ac6c9f7fb6987";

pub async fn ensure_vad(cancel: &Cancel, on: Progress<'_>) -> Result<PathBuf> {
    let path = paths::models_dir().join(VAD_FILE);
    if !path.is_file() {
        let url = format!("https://huggingface.co/ggml-org/whisper-vad/resolve/main/{VAD_FILE}");
        fetch::download_verified(&url, &path, VAD_SHA, "Downloading VAD model", cancel, on).await?;
    }
    Ok(path)
}

pub fn model_path(name: &str) -> PathBuf {
    paths::models_dir().join(format!("ggml-{name}.bin"))
}

/// Returns the local model path, downloading + verifying it first if needed.
pub async fn ensure_model(name: &str, cancel: &Cancel, on: Progress<'_>) -> Result<PathBuf> {
    let Some(&(_, size, sha)) = MODELS.iter().find(|m| m.0 == name) else {
        let names: Vec<_> = MODELS.iter().map(|m| m.0).collect();
        bail!("unknown Whisper model '{name}'. Available: {}", names.join(", "));
    };
    let path = model_path(name);
    // Files only land at `path` after hash verification, so a matching size is enough here.
    if std::fs::metadata(&path).is_ok_and(|m| m.len() == size) {
        return Ok(path);
    }
    let url = format!("https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-{name}.bin");
    fetch::download_verified(&url, &path, sha, &format!("Downloading Whisper model {name}"), cancel, on).await?;
    Ok(path)
}
