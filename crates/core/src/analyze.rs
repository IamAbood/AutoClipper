//! Signals → combined score → candidates.json with a per-signal breakdown.

use crate::job::Job;
use crate::score::{self, Clip};
use crate::settings::{Settings, Weights};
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
    /// "funny" / "hype" / "shocking" from chat emotes and speech.
    #[serde(default)]
    pub labels: Vec<String>,
    /// Your vote: 1 good, -1 bad, 0 none. Votes nudge the signal weights.
    #[serde(default)]
    pub feedback: i8,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Candidates {
    pub baseline: f64,
    pub signals_used: Vec<String>,
    pub missing: Vec<(String, String)>,
    pub candidates: Vec<Candidate>,
    /// True for the quick first pass made before the transcript exists.
    #[serde(default)]
    pub preliminary: bool,
}

impl Candidates {
    pub fn load(job: &Job) -> Result<Candidates> {
        Ok(serde_json::from_slice(&std::fs::read(job.dir().join("candidates.json"))?)?)
    }

    pub fn save(&self, job: &Job) -> Result<()> {
        std::fs::write(job.dir().join("candidates.json"), serde_json::to_string_pretty(self)?)?;
        Ok(())
    }

    /// Add a clip you picked yourself (e.g. from transcript search). Returns its id.
    pub fn add_manual(&mut self, job: &Job, start: f64, end: f64, why: &str) -> usize {
        let id = self.candidates.iter().map(|c| c.id + 1).max().unwrap_or(0);
        let text = Transcript::load(job)
            .map(|t| t.words().filter(|w| w.start >= start && w.end <= end).map(|w| w.text.as_str()).collect::<Vec<_>>().join(" "))
            .unwrap_or_default();
        self.candidates.push(Candidate {
            id,
            clip: Clip {
                start,
                end,
                peak: ((start + end) / 2.0) as usize,
                peak_score: 0.0,
                threshold: 0.0,
                event_start: start,
                event_end: end,
                start_reason: format!("Added by you: {why}"),
                end_reason: "Added by you".into(),
            },
            score: 0.0,
            breakdown: Vec::new(),
            text,
            labels: Vec::new(),
            feedback: 0,
        });
        id
    }
}

fn weight(s: &Settings, name: &str) -> f64 {
    *weight_mut(&mut s.weights.clone(), name)
}

pub fn weight_mut<'a>(w: &'a mut Weights, name: &str) -> &'a mut f64 {
    match name {
        "loudness" => &mut w.loudness,
        "chat" => &mut w.chat,
        "keywords" => &mut w.keywords,
        "heatmap" => &mut w.heatmap,
        "reactions" => &mut w.reactions,
        _ => &mut w.speech_rate,
    }
}

/// Learn from a vote: signals that made up more than their share of a liked clip get a bit
/// more weight (less for a disliked one). Plain multiplicative update, clamped to 0.1–5.
pub fn learn(w: &mut Weights, breakdown: &[SignalPart], vote: f64) {
    let total: f64 = breakdown.iter().map(|b| b.contribution).sum();
    if total <= 0.0 || breakdown.is_empty() {
        return;
    }
    let fair = 1.0 / breakdown.len() as f64;
    for b in breakdown {
        let x = weight_mut(w, &b.name);
        if *x > 0.0 {
            *x = (*x * (0.6 * vote * (b.contribution / total - fair)).exp()).clamp(0.1, 5.0);
        }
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
    let chat = signals::load_chat(job).ok().flatten().unwrap_or_default();
    let words: Vec<crate::transcribe::Word> = transcript.iter().flat_map(|t| t.words().cloned()).collect();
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
                labels: signals::mood(&chat, &words, clip.start, clip.end).into_iter().map(String::from).collect(),
                clip,
                breakdown,
                text,
                feedback: 0,
            }
        })
        .collect();

    let out = Candidates {
        baseline: score::median(&score),
        signals_used: sig.named().iter().filter(|(_, s)| s.is_some()).map(|(n, _)| n.to_string()).collect(),
        missing: sig.missing.clone(),
        candidates,
        preliminary: transcript.is_none() && settings.transcribe,
    };
    let dir = job.dir();
    std::fs::write(
        dir.join("signals.json"),
        serde_json::to_vec(&serde_json::json!({ "signals": sig, "score": score }))?,
    )?;
    out.save(job)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(name: &str, c: f64) -> SignalPart {
        SignalPart { name: name.into(), weight: 1.0, at_peak: 0.0, mean: 0.0, contribution: c }
    }

    #[test]
    fn votes_move_weights_toward_what_made_the_clip() {
        let mut w = Weights::default();
        let b = [part("chat", 3.0), part("loudness", 0.5), part("keywords", 0.5)];
        learn(&mut w, &b, 1.0);
        assert!(w.chat > 1.5 && w.loudness < 1.0 && w.keywords < 1.0);
        learn(&mut w, &b, -1.0); // undoing a vote restores the weights
        assert!((w.chat - 1.5).abs() < 1e-9 && (w.loudness - 1.0).abs() < 1e-9);
    }
}
