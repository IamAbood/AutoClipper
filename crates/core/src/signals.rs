//! Per-second signal series. Every series is a z-score over the whole video.
//! All rules are fixed arithmetic on measurable data — no ML.

use crate::audio::ENV_RATE;
use crate::job::Job;
use crate::settings::Keyword;
use crate::transcribe::{Transcript, Word};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Signals {
    pub len: usize,
    pub loudness: Option<Vec<f64>>,
    pub chat: Option<Vec<f64>>,
    pub keywords: Option<Vec<f64>>,
    pub heatmap: Option<Vec<f64>>,
    pub speech_rate: Option<Vec<f64>>,
    /// Signal name → why it's missing (absent input or error). Missing signals are skipped.
    pub missing: Vec<(String, String)>,
}

impl Signals {
    pub fn named(&self) -> [(&'static str, Option<&Vec<f64>>); 5] {
        [
            ("loudness", self.loudness.as_ref()),
            ("chat", self.chat.as_ref()),
            ("keywords", self.keywords.as_ref()),
            ("heatmap", self.heatmap.as_ref()),
            ("speech_rate", self.speech_rate.as_ref()),
        ]
    }
}

// ---------- series helpers ----------

/// (x - mean) / std. A flat series becomes all zeros.
pub fn zscore(x: &[f64]) -> Vec<f64> {
    let n = x.len().max(1) as f64;
    let mean = x.iter().sum::<f64>() / n;
    let std = (x.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / n).sqrt();
    if std < 1e-9 {
        return vec![0.0; x.len()];
    }
    x.iter().map(|v| (v - mean) / std).collect()
}

/// Centered moving average with radius `r` (window 2r+1, shrinks at the edges).
pub fn smooth(x: &[f64], r: usize) -> Vec<f64> {
    let mut pre = vec![0.0; x.len() + 1];
    for (i, v) in x.iter().enumerate() {
        pre[i + 1] = pre[i] + v;
    }
    (0..x.len())
        .map(|i| {
            let (a, b) = (i.saturating_sub(r), (i + r + 1).min(x.len()));
            (pre[b] - pre[a]) / (b - a) as f64
        })
        .collect()
}

/// Value minus its rolling baseline (moving average radius `r`): the "spike" part.
fn spike(x: &[f64], r: usize) -> Vec<f64> {
    let base = smooth(x, r);
    x.iter().zip(base).map(|(v, b)| v - b).collect()
}

/// Per-second mean loudness in dB (energy-averaged) from the 10 ms envelope.
pub fn loudness_per_second(env: &[f32], len: usize) -> Vec<f64> {
    (0..len)
        .map(|s| {
            let w = env.get(s * ENV_RATE..((s + 1) * ENV_RATE).min(env.len())).unwrap_or(&[]);
            if w.is_empty() {
                return -90.0;
            }
            let p = w.iter().map(|&db| 10f64.powf(db as f64 / 10.0)).sum::<f64>() / w.len() as f64;
            10.0 * p.max(1e-9).log10()
        })
        .collect()
}

// ---------- keyword matching ----------

/// Lowercase, strip punctuation and Arabic diacritics, unify alef/yeh/teh-marbuta forms.
pub fn normalize(word: &str) -> String {
    word.chars()
        .filter(|c| !('\u{064B}'..='\u{0652}').contains(c) && *c != '\u{0640}')
        .map(|c| match c {
            'أ' | 'إ' | 'آ' => 'ا',
            'ى' => 'ي',
            'ة' => 'ه',
            c => c,
        })
        .filter(|c| c.is_alphanumeric() || *c == '\'')
        .flat_map(char::to_lowercase)
        .collect()
}

/// Weighted keyword hits in a token sequence: returns (token index where a match starts, weight).
pub fn keyword_hits(tokens: &[String], keywords: &[Keyword]) -> Vec<(usize, f64)> {
    let kws: Vec<(Vec<String>, f64)> = keywords
        .iter()
        .map(|k| {
            let parts: Vec<String> = k
                .text
                .split_whitespace()
                .map(|p| {
                    let star = if p.ends_with('*') { "*" } else { "" };
                    normalize(p) + star
                })
                .filter(|p| !p.is_empty() && p != "*")
                .collect();
            (parts, k.weight)
        })
        .filter(|(p, _)| !p.is_empty())
        .collect();
    let mut hits = Vec::new();
    for i in 0..tokens.len() {
        for (parts, w) in &kws {
            let matches = parts.iter().enumerate().all(|(j, p)| {
                tokens.get(i + j).is_some_and(|t| match p.strip_suffix('*') {
                    Some(prefix) => t.starts_with(prefix),
                    None => t == p,
                })
            });
            if matches {
                hits.push((i, *w));
            }
        }
    }
    hits
}

// ---------- individual signals ----------

/// a. Loudness spikes: per-second dB minus a 60 s rolling baseline.
pub fn loudness_signal(env: &[f32], len: usize) -> Vec<f64> {
    zscore(&spike(&loudness_per_second(env, len), 30))
}

/// One chat message: seconds from video start + text.
pub type ChatMsg = (f64, String);

/// b. Chat velocity (+ weighted keyword/emote hits), smoothed, minus a 2-minute baseline.
pub fn chat_signal(msgs: &[ChatMsg], keywords: &[Keyword], len: usize) -> Vec<f64> {
    let mut per_sec = vec![0.0; len];
    for (t, text) in msgs {
        let Some(slot) = per_sec.get_mut(*t as usize) else { continue };
        let tokens: Vec<String> = text.split_whitespace().map(normalize).collect();
        *slot += 1.0 + keyword_hits(&tokens, keywords).iter().map(|h| h.1).sum::<f64>();
    }
    zscore(&spike(&smooth(&per_sec, 2), 60))
}

/// c. Transcript keyword hits, weighted, smoothed over ~3 s.
pub fn keyword_signal(words: &[Word], keywords: &[Keyword], len: usize) -> Vec<f64> {
    let tokens: Vec<String> = words.iter().map(|w| normalize(&w.text)).collect();
    let mut per_sec = vec![0.0; len];
    for (i, w) in keyword_hits(&tokens, keywords) {
        if let Some(slot) = per_sec.get_mut(words[i].start as usize) {
            *slot += w;
        }
    }
    zscore(&smooth(&per_sec, 1))
}

/// d. YouTube "most replayed": [{start_time, end_time, value}] spread over seconds.
pub fn heatmap_signal(heat: &Value, len: usize) -> Vec<f64> {
    let mut per_sec = vec![0.0; len];
    for h in heat.as_array().into_iter().flatten() {
        let (a, b, v) = (h["start_time"].as_f64(), h["end_time"].as_f64(), h["value"].as_f64());
        if let (Some(a), Some(b), Some(v)) = (a, b, v) {
            let (a, b) = ((a as usize).min(len), (b.ceil() as usize).min(len));
            per_sec[a..b.max(a)].fill(v);
        }
    }
    zscore(&per_sec)
}

/// e. Bursts of rapid, short words while the audio is louder than its baseline
/// (shouting, laughing, excited back-and-forth).
pub fn speech_rate_signal(words: &[Word], env: &[f32], len: usize) -> Vec<f64> {
    let loud = spike(&loudness_per_second(env, len), 30);
    let mut short = vec![0.0; len];
    for w in words {
        if w.end - w.start <= 0.35 {
            if let Some(slot) = short.get_mut(w.start as usize) {
                *slot += 1.0;
            }
        }
    }
    let rate = smooth(&short, 1);
    zscore(&rate.iter().zip(&loud).map(|(r, l)| r * (1.0 + l.max(0.0) / 6.0)).collect::<Vec<_>>())
}

// ---------- chat parsing ----------

/// yt-dlp live_chat.json: one JSON object per line.
pub fn parse_youtube_chat(text: &str) -> Vec<ChatMsg> {
    let mut out = Vec::new();
    for line in text.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        let r = &v["replayChatItemAction"];
        let Some(ms) = r["videoOffsetTimeMsec"].as_str().and_then(|s| s.parse::<f64>().ok()) else { continue };
        for a in r["actions"].as_array().into_iter().flatten() {
            let m = &a["addChatItemAction"]["item"]["liveChatTextMessageRenderer"]["message"]["runs"];
            let Some(runs) = m.as_array() else { continue };
            let text: Vec<String> = runs
                .iter()
                .filter_map(|run| {
                    run["text"].as_str().map(String::from).or_else(|| {
                        run["emoji"]["shortcuts"][0].as_str().map(|s| s.trim_matches(':').to_string())
                    })
                })
                .collect();
            out.push((ms / 1000.0, text.join(" ")));
        }
    }
    out
}

/// TwitchDownloaderCLI chat JSON.
pub fn parse_twitch_chat(v: &Value) -> Vec<ChatMsg> {
    v["comments"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| Some((c["content_offset_seconds"].as_f64()?, c["message"]["body"].as_str()?.to_string())))
        .collect()
}

pub fn load_chat(job: &Job) -> Result<Option<Vec<ChatMsg>>> {
    let Some(chat) = &job.chat else { return Ok(None) };
    let path = job.dir().join(&chat.file);
    let text = std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    Ok(Some(match chat.format.as_str() {
        "twitch" => parse_twitch_chat(&serde_json::from_str(&text)?),
        _ => parse_youtube_chat(&text),
    }))
}

/// Compute every available signal. A failing signal is recorded in `missing` and skipped.
pub fn compute(
    job: &Job,
    transcript: Option<&Transcript>,
    env: Option<&[f32]>,
    settings: &crate::settings::Settings,
) -> Signals {
    let len = if job.duration > 0.0 {
        job.duration.ceil() as usize
    } else {
        env.map_or(0, |e| e.len().div_ceil(ENV_RATE))
    };
    let mut s = Signals { len, ..Default::default() };
    let words: Option<Vec<Word>> = transcript.map(|t| t.words().cloned().collect());

    fn take(missing: &mut Vec<(String, String)>, name: &str, r: Result<Option<Vec<f64>>>) -> Option<Vec<f64>> {
        match r {
            Ok(Some(v)) => Some(v),
            Ok(None) => {
                missing.push((name.into(), "not available for this video".into()));
                None
            }
            Err(e) => {
                tracing::warn!("signal {name} failed: {e:#}");
                missing.push((name.into(), format!("{e:#}")));
                None
            }
        }
    }
    let m = &mut s.missing;
    s.loudness = take(m, "loudness", Ok(env.map(|e| loudness_signal(e, len))));
    s.chat = take(m, "chat", load_chat(job).map(|c| c.map(|c| chat_signal(&c, &settings.chat_keywords, len))));
    s.keywords = take(m, "keywords", Ok(words.as_ref().map(|w| keyword_signal(w, &settings.transcript_keywords, len))));
    s.heatmap = take(
        m,
        "heatmap",
        job.heatmap
            .as_ref()
            .map(|f| -> Result<Vec<f64>> {
                let v: Value = serde_json::from_slice(&std::fs::read(job.dir().join(f))?)?;
                Ok(heatmap_signal(&v, len))
            })
            .transpose(),
    );
    s.speech_rate = take(
        m,
        "speech_rate",
        Ok(match (&words, env) {
            (Some(w), Some(e)) => Some(speech_rate_signal(w, e, len)),
            _ => None,
        }),
    );
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn k(t: &str, w: f64) -> Keyword {
        Keyword { text: t.into(), weight: w }
    }

    #[test]
    fn keywords_match_phrases_prefixes_and_arabic() {
        let toks: Vec<String> = "Oh, NO WAY! hahaha وَاللهِ أنا".split_whitespace().map(normalize).collect();
        let hits = keyword_hits(&toks, &[k("no way", 2.0), k("haha*", 1.0), k("والله", 3.0), k("انا", 1.0)]);
        assert_eq!(hits, vec![(1, 2.0), (3, 1.0), (4, 3.0), (5, 1.0)]);
    }

    #[test]
    fn parses_chats() {
        let yt = r#"{"replayChatItemAction":{"actions":[{"addChatItemAction":{"item":{"liveChatTextMessageRenderer":{"message":{"runs":[{"text":"so funny "},{"emoji":{"shortcuts":[":LUL:"]}}]}}}}}],"videoOffsetTimeMsec":"12500"}}"#;
        assert_eq!(parse_youtube_chat(yt), vec![(12.5, "so funny  LUL".to_string())]);
        let tw: Value = serde_json::from_str(r#"{"comments":[{"content_offset_seconds":3.0,"message":{"body":"KEKW"}}]}"#).unwrap();
        assert_eq!(parse_twitch_chat(&tw), vec![(3.0, "KEKW".to_string())]);
    }

    #[test]
    fn chat_burst_peaks_at_burst() {
        let mut msgs: Vec<ChatMsg> = (0..300).map(|t| (t as f64, "hi".into())).collect();
        msgs.extend((0..40).map(|i| (150.0 + i as f64 / 10.0, "KEKW".to_string())));
        let s = chat_signal(&msgs, &[k("KEKW", 1.0)], 300);
        let peak = s.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).unwrap().0;
        assert!((149..=155).contains(&peak), "peak at {peak}");
    }
}
