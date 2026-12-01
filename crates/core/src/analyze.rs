//! Signals → combined score → candidates.json with a per-signal breakdown.

use crate::job::Job;
use crate::score::{self, Clip};
use crate::settings::Settings;
use crate::signals::{self, smooth, Signals};
use crate::transcribe::Transcript;
use crate::{audio, Cancel, Progress};
use anyhow::Result;
use serde::{Deserialize, Serialize};

/// Per-second z-scores are clamped to this before weighting so one outlier can't dominate.
const Z_CAP: f64 = 6.0;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SignalPart {
    pub name: String,
    pub weight: f64,
    /// z-score at the peak second.
    pub at_peak: f64,
    /// Mean z-score over the clip.
    pub mean: f64,
    /// weight × mean(clamped z) — this signal's share of the clip's score.
    pub contribution: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Candidate {
    pub id: usize,
    #[serde(flatten)]
    pub clip: Clip,
    /// Mean combined score over the clip.
    pub score: f64,
    pub breakdown: Vec<SignalPart>,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Candidates {
    pub baseline: f64,
    pub signals_used: Vec<String>,
    pub missing: Vec<(String, String)>,
    pub candidates: Vec<Candidate>,
}

impl Candidates {
    pub fn load(job: &Job) -> Result<Candidates> {
        Ok(serde_json::from_slice(&std::fs::read(job.dir().join("candidates.json"))?)?)
    }
}

fn weight(s: &Settings, name: &str) -> f64 {
    let w = &s.weights;
    match name {
        "loudness" => w.loudness,
        "chat" => w.chat,
        "keywords" => w.keywords,
        "heatmap" => w.heatmap,
        _ => w.speech_rate,
    }
}

/// Weighted sum of clamped z-scores, smoothed over 3 s.
pub fn combined_score(sig: &Signals, s: &Settings) -> Vec<f64> {
    let mut total = vec![0.0; sig.len];
    for (name, series) in sig.named() {
        let Some(series) = series else { continue };
        let w = weight(s, name);
        for (t, z) in total.iter_mut().zip(series) {
            *t += w * z.clamp(0.0, Z_CAP);
        }
    }
    smooth(&total, 1)
}

/// Run signals + scoring for a job and write signals.json + candidates.json.
pub async fn analyze(job: &Job, settings: &Settings, count: usize, cancel: &Cancel, on: Progress<'_>) -> Result<Candidates> {
    let transcript = match Transcript::load(job) {
        Ok(t) => Some(t),
        Err(e) => {
            tracing::warn!("no transcript, keyword/speech signals skipped: {e:#}");
            None
        }
    };
    let env = match audio::ensure_audio(job, cancel, on).await.and_then(|_| audio::ensure_envelope(job)) {
        Ok(e) => Some(e),
        Err(e) if e.is::<crate::Cancelled>() => return Err(e),
        Err(e) => {
            tracing::warn!("no audio envelope, loudness signals skipped: {e:#}");
            None
        }
    };
    on("Scoring", f64::NAN);
    let sig = signals::compute(job, transcript.as_ref(), env.as_deref(), settings);
    let score = combined_score(&sig, settings);
    let sentences = transcript.as_ref().map(|t| t.segments.as_slice()).unwrap_or(&[]);
    let clips = score::find_clips(&score, sentences, &settings.into(), count);

    let candidates = clips
        .into_iter()
        .enumerate()
        .map(|(id, clip)| {
            let (a, b) = (clip.start.floor() as usize, (clip.end.ceil() as usize).min(sig.len).max(clip.start as usize + 1));
            let breakdown = sig
                .named()
                .into_iter()
                .filter_map(|(name, s)| {
                    let s = s?;
                    let w = weight(settings, name);
                    let part = &s[a.min(s.len())..b.min(s.len())];
                    let n = part.len().max(1) as f64;
                    Some(SignalPart {
                        name: name.into(),
                        weight: w,
                        at_peak: s.get(clip.peak).copied().unwrap_or(0.0),
                        mean: part.iter().sum::<f64>() / n,
                        contribution: w * part.iter().map(|z| z.clamp(0.0, Z_CAP)).sum::<f64>() / n,
                    })
                })
                .collect();
            let text = transcript
                .as_ref()
                .map(|t| {
                    t.words()
                        .filter(|w| w.start >= clip.start && w.end <= clip.end)
                        .map(|w| w.text.as_str())
                        .collect::<Vec<_>>()
                        .join(" ")
                })
                .unwrap_or_default();
            let part = &score[a.min(score.len())..b.min(score.len())];
            Candidate {
                id,
                score: part.iter().sum::<f64>() / part.len().max(1) as f64,
                clip,
                breakdown,
                text,
            }
        })
        .collect();

    let out = Candidates {
        baseline: score::median(&score),
        signals_used: sig.named().iter().filter(|(_, s)| s.is_some()).map(|(n, _)| n.to_string()).collect(),
        missing: sig.missing.clone(),
        candidates,
    };
    let dir = job.dir();
    std::fs::write(
        dir.join("signals.json"),
        serde_json::to_vec(&serde_json::json!({ "signals": sig, "score": score }))?,
    )?;
    std::fs::write(dir.join("candidates.json"), serde_json::to_string_pretty(&out)?)?;
    Ok(out)
}
