//! Speech-to-text via whisper.cpp's whisper-cli, chunked + cached, with word timestamps.

use crate::job::Job;
use crate::settings::Settings;
use crate::tools::{self, Stream, Tool};
use crate::{audio, check_cancel, models, Cancel, Cancelled, Progress};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::Path;

/// Seconds of audio per whisper-cli run. Each finished chunk is cached on disk.
const CHUNK_SECS: f64 = 600.0;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Word {
    pub start: f64,
    pub end: f64,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Segment {
    pub start: f64,
    pub end: f64,
    pub text: String,
    pub words: Vec<Word>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Transcript {
    pub model: String,
    pub language: String,
    pub segments: Vec<Segment>,
}

impl Transcript {
    pub fn words(&self) -> impl Iterator<Item = &Word> {
        self.segments.iter().flat_map(|s| &s.words)
    }

    pub fn load(job: &Job) -> Result<Transcript> {
        let p = job.dir().join("transcript.json");
        let text = std::fs::read_to_string(&p).with_context(|| format!("no transcript yet ({})", p.display()))?;
        Ok(serde_json::from_str(&text)?)
    }
}

/// Transcribe a job (audio extraction included). Re-runs reuse transcript.json and finished chunks.
/// `language`: "auto", "en" or "ar".
pub async fn transcribe(job: &Job, model: &str, language: &str, cancel: &Cancel, on: Progress<'_>) -> Result<Transcript> {
    let s = Settings::load();
    if s.youtube_captions && job.extractor.starts_with("Youtube") {
        on("Getting YouTube's captions", f64::NAN);
        match youtube_captions(job, language, cancel).await {
            Ok(Some(t)) => return Ok(t),
            Ok(None) => tracing::info!("no YouTube auto-captions in this language, using speech recognition"),
            Err(e) if e.is::<Cancelled>() => return Err(e),
            Err(e) => tracing::warn!("YouTube captions failed, using speech recognition: {e:#}"),
        }
    }
    let picks = s.transcribe_scope == "picks";
    let key = if picks { format!("{model}@picks") } else { model.to_string() };
    let out_path = job.dir().join("transcript.json");
    if let Ok(t) = Transcript::load(job) {
        // "picks" re-checks every time: the picks may have changed, finished parts are cached anyway.
        if !picks && t.model == key && t.language == language {
            return Ok(t);
        }
    }
    models::ensure_model(model, cancel, on).await?;
    models::ensure_vad(cancel, on).await?;
    let wav = audio::ensure_audio(job, cancel, on).await?;
    let total = audio::wav_duration(&wav)?;
    let chunk_dir_rel = format!("transcribe-vad-{model}-{language}");
    std::fs::create_dir_all(job.dir().join(&chunk_dir_rel))?;

    let spans = match crate::analyze::Candidates::load(job) {
        Ok(c) if picks => c.candidates.iter().map(|c| (c.clip.start, c.clip.end)).collect(),
        _ => vec![(0.0, total)],
    };
    let chunks = chunks_for(&spans, PICK_PAD, total);
    let n = chunks.len();
    let mut use_gpu = tools::has_nvidia() && s.gpu;
    let mut words = Vec::new();
    for (i, &(off, dur)) in chunks.iter().enumerate() {
        check_cancel(cancel)?;
        let rel = format!("{chunk_dir_rel}/at-{}-{}", (off * 1000.0) as u64, (dur * 1000.0) as u64);
        let json = job.dir().join(format!("{rel}.json"));
        if !json.is_file() {
            let report = |p: f64| on("Transcribing", (i as f64 + p) / n as f64);
            report(0.0);
            let r = run_chunk(&job.dir(), model, language, (off, dur), &rel, use_gpu, s.gentle, cancel, &report).await;
            match r {
                Err(e) if use_gpu && !e.is::<Cancelled>() => {
                    tracing::warn!("GPU transcription failed, falling back to CPU: {e:#}");
                    use_gpu = false;
                    run_chunk(&job.dir(), model, language, (off, dur), &rel, false, s.gentle, cancel, &report).await?;
                }
                r => r?,
            }
        }
        let bytes = std::fs::read(&json)?;
        words.extend(parse_words(&serde_json::from_str(&String::from_utf8_lossy(&bytes))?));
    }
    on("Transcribing", 1.0);
    let t = Transcript { model: key, language: language.into(), segments: sentences(words) };
    std::fs::write(&out_path, serde_json::to_string_pretty(&t)?)?;
    Ok(t)
}

/// Seconds of context transcribed before and after each pick, so captions survive small boundary moves.
const PICK_PAD: f64 = 30.0;

/// Pad and merge the spans, then cut them into (offset, duration) pieces of at most CHUNK_SECS.
fn chunks_for(spans: &[(f64, f64)], pad: f64, total: f64) -> Vec<(f64, f64)> {
    let mut v: Vec<(f64, f64)> = spans.iter().map(|&(a, b)| ((a - pad).max(0.0), (b + pad).min(total))).collect();
    v.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut merged: Vec<(f64, f64)> = Vec::new();
    for (a, b) in v {
        match merged.last_mut() {
            Some(m) if a <= m.1 => m.1 = m.1.max(b),
            _ => merged.push((a, b)),
        }
    }
    merged
        .into_iter()
        .flat_map(|(a, b)| {
            let n = ((b - a) / CHUNK_SECS).ceil().max(1.0) as usize;
            (0..n).map(move |i| (a + i as f64 * CHUNK_SECS, (b - a - i as f64 * CHUNK_SECS).min(CHUNK_SECS)))
        })
        .filter(|&(_, d)| d > 0.5)
        .collect()
}

/// YouTube's own speech captions ("<lang>-orig" auto-captions, which carry per-word times).
/// None when the video has none in the wanted language.
async fn youtube_captions(job: &Job, language: &str, cancel: &Cancel) -> Result<Option<Transcript>> {
    if let Ok(t) = Transcript::load(job) {
        if t.model == "youtube" && t.language == language {
            return Ok(Some(t));
        }
    }
    let dir = job.dir();
    let info_path = dir.join("info.json");
    let info: Value = serde_json::from_slice(&std::fs::read(&info_path)?)?;
    let Some(lang) = caption_lang(&info["automatic_captions"], language) else { return Ok(None) };
    let lang_os = std::ffi::OsString::from(&lang);
    crate::job::ytdlp(
        &[
            "--load-info-json".as_ref(), info_path.as_os_str(), "--skip-download".as_ref(), "--write-auto-subs".as_ref(),
            "--sub-langs".as_ref(), &lang_os, "--sub-format".as_ref(), "json3".as_ref(),
            "-P".as_ref(), dir.as_os_str(), "-o".as_ref(), "captions".as_ref(),
        ],
        cancel,
        |_, _| {},
    )
    .await?;
    let file = dir.join(format!("captions.{lang}.json3"));
    let words = parse_json3(&serde_json::from_slice(&std::fs::read(&file).context("yt-dlp wrote no captions file")?)?);
    if words.is_empty() {
        return Ok(None);
    }
    let t = Transcript { model: "youtube".into(), language: language.into(), segments: sentences(words) };
    std::fs::write(dir.join("transcript.json"), serde_json::to_string_pretty(&t)?)?;
    Ok(Some(t))
}

/// Only the "-orig" track is what was actually said; the others are machine translations.
fn caption_lang(auto: &Value, language: &str) -> Option<String> {
    let keys = auto.as_object()?.keys();
    keys.into_iter()
        .find(|k| if language == "auto" { k.ends_with("-orig") } else { *k == &format!("{language}-orig") })
        .cloned()
}

/// YouTube json3: events with tStartMs and segs [{utf8, tOffsetMs}]. A word ends when the next starts (max 1 s).
fn parse_json3(v: &Value) -> Vec<Word> {
    let mut starts: Vec<(f64, String)> = v["events"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|e| {
            let t0 = e["tStartMs"].as_f64().unwrap_or(0.0);
            e["segs"].as_array().into_iter().flatten().filter_map(move |s| {
                let text = s["utf8"].as_str()?.trim();
                let is_tag = text.starts_with('[') && text.ends_with(']');
                (!text.is_empty() && !is_tag).then(|| ((t0 + s["tOffsetMs"].as_f64().unwrap_or(0.0)) / 1000.0, text.to_string()))
            })
        })
        .collect();
    starts.sort_by(|a, b| a.0.total_cmp(&b.0));
    let next: Vec<f64> = starts.iter().skip(1).map(|w| w.0).chain([f64::INFINITY]).collect();
    starts.into_iter().zip(next).map(|((start, text), n)| Word { start, end: n.min(start + 1.0), text }).collect()
}

#[allow(clippy::too_many_arguments)]
async fn run_chunk(
    dir: &Path,
    model: &str,
    language: &str,
    (off, dur): (f64, f64),
    rel: &str,
    gpu: bool,
    gentle: bool,
    cancel: &Cancel,
    report: &(dyn Fn(f64) + Sync),
) -> Result<()> {
    // whisper-cli takes ANSI argv on Windows, so pass only ASCII paths relative to the job folder.
    let model_rel = format!("..\\..\\models\\ggml-{model}.bin");
    let vad_rel = format!("..\\..\\models\\{}", models::VAD_FILE);
    let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
    let threads = if gentle { (cores / 4).clamp(1, 4) } else { cores.min(8) };
    let part = format!("{rel}.part");
    let mut args: Vec<String> = [
        "-m", &model_rel, "-f", "audio.wav", "-l", language, "-t", &threads.to_string(),
        "-ot", &((off * 1000.0) as u64).to_string(),
        "-d", &((dur * 1000.0) as u64).to_string(),
        "-ml", "1", "-sow", "-sns", "-oj", "-of", &part, "-pp", "-np", "--vad", "-vm", &vad_rel,
    ]
    .map(String::from)
    .into();
    if !gpu {
        args.push("-ng".into());
    }
    tools::run(Tool::Whisper, &args, Some(dir), cancel, |stream, line| {
        if stream == Stream::Stderr {
            if let Some(p) = line.split("progress =").nth(1) {
                if let Ok(p) = p.trim().trim_end_matches('%').trim().parse::<f64>() {
                    report(p / 100.0);
                }
            }
        }
    })
    .await?;
    std::fs::rename(dir.join(format!("{part}.json")), dir.join(format!("{rel}.json")))?;
    Ok(())
}

/// whisper-cli `-ml 1 -sow -oj` output: one segment per word, offsets in absolute ms.
fn parse_words(v: &Value) -> Vec<Word> {
    v["transcription"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| {
            let text = s["text"].as_str()?.trim().to_string();
            let is_tag = (text.starts_with('[') && text.ends_with(']')) || (text.starts_with('(') && text.ends_with(')'));
            if text.is_empty() || is_tag {
                return None;
            }
            let (start, end) = (s["offsets"]["from"].as_f64()? / 1000.0, s["offsets"]["to"].as_f64()? / 1000.0);
            // No real word lasts 4 s; those are decoding artefacts over music/noise.
            (end - start <= 4.0).then_some(Word { start, end, text })
        })
        .collect()
}

/// Group words into sentences: break after terminal punctuation, a pause > 1 s, or 25 words.
pub fn sentences(words: Vec<Word>) -> Vec<Segment> {
    let mut segs: Vec<Segment> = Vec::new();
    let mut cur: Vec<Word> = Vec::new();
    for w in words {
        if let Some(last) = cur.last() {
            let ends = last.text.ends_with(['.', '?', '!', '؟', '…', '。']);
            // The word cap matters for YouTube captions, which have no punctuation.
            if ends || w.start - last.end > 1.0 || cur.len() >= 25 {
                segs.push(segment(std::mem::take(&mut cur)));
            }
        }
        cur.push(w);
    }
    if !cur.is_empty() {
        segs.push(segment(cur));
    }
    segs
}

fn segment(words: Vec<Word>) -> Segment {
    Segment {
        start: words[0].start,
        end: words[words.len() - 1].end,
        text: words.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" "),
        words,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_groups() {
        let v: Value = serde_json::from_str(
            r#"{"transcription":[
                {"offsets":{"from":0,"to":400},"text":" Hello"},
                {"offsets":{"from":400,"to":900},"text":" world."},
                {"offsets":{"from":900,"to":1000},"text":" [BLANK_AUDIO]"},
                {"offsets":{"from":1000,"to":1500},"text":" والله"},
                {"offsets":{"from":3000,"to":3500},"text":" again"}
            ]}"#,
        )
        .unwrap();
        let words = parse_words(&v);
        assert_eq!(words.len(), 4);
        let s = sentences(words);
        assert_eq!(s.len(), 3);
        assert_eq!(s[0].text, "Hello world.");
        assert_eq!(s[1].text, "والله");
        assert_eq!(s[2].start, 3.0);
    }

    #[test]
    fn picks_become_padded_merged_chunks() {
        // Two picks close together merge; one far away stays separate; padding is clamped to the video.
        let c = chunks_for(&[(100.0, 130.0), (150.0, 170.0), (3000.0, 3020.0)], 30.0, 3030.0);
        assert_eq!(c, vec![(70.0, 130.0), (2970.0, 60.0)]);
        // A long span is cut into CHUNK_SECS pieces.
        let c = chunks_for(&[(0.0, 1300.0)], 0.0, 1300.0);
        assert_eq!(c, vec![(0.0, 600.0), (600.0, 600.0), (1200.0, 100.0)]);
    }

    #[test]
    fn reads_youtube_json3() {
        let v: Value = serde_json::from_str(
            r#"{"events":[
                {"tStartMs":0,"dDurationMs":9000},
                {"tStartMs":1000,"segs":[{"utf8":"so"},{"utf8":" in","tOffsetMs":200}]},
                {"tStartMs":1500,"aAppend":1,"segs":[{"utf8":"\n"}]},
                {"tStartMs":5000,"segs":[{"utf8":"[Music]"},{"utf8":"college","tOffsetMs":100}]}
            ]}"#,
        )
        .unwrap();
        let w = parse_json3(&v);
        assert_eq!(w.iter().map(|w| w.text.as_str()).collect::<Vec<_>>(), ["so", "in", "college"]);
        assert_eq!((w[0].start, w[0].end), (1.0, 1.2));
        assert_eq!((w[1].start, w[1].end), (1.2, 2.2));
        let auto: Value = serde_json::from_str(r#"{"de":[],"en":[],"en-orig":[]}"#).unwrap();
        assert_eq!(caption_lang(&auto, "auto").as_deref(), Some("en-orig"));
        assert_eq!(caption_lang(&auto, "ar"), None);
    }
}
