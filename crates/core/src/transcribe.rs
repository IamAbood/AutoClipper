//! Speech-to-text via whisper.cpp's whisper-cli, chunked + cached, with word timestamps.

use crate::job::Job;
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
    let out_path = job.dir().join("transcript.json");
    if let Ok(t) = Transcript::load(job) {
        if t.model == model && t.language == language {
            return Ok(t);
        }
    }
    models::ensure_model(model, cancel, on).await?;
    models::ensure_vad(cancel, on).await?;
    let wav = audio::ensure_audio(job, cancel, on).await?;
    let total = audio::wav_duration(&wav)?;
    let chunk_dir_rel = format!("transcribe-vad-{model}-{language}");
    std::fs::create_dir_all(job.dir().join(&chunk_dir_rel))?;

    let n = (total / CHUNK_SECS).ceil().max(1.0) as usize;
    let mut use_gpu = tools::has_nvidia() && crate::settings::Settings::load().gpu;
    let mut words = Vec::new();
    for i in 0..n {
        check_cancel(cancel)?;
        let rel = format!("{chunk_dir_rel}/chunk-{i:04}");
        let json = job.dir().join(format!("{rel}.json"));
        if !json.is_file() {
            let report = |p: f64| on("Transcribing", (i as f64 + p) / n as f64);
            report(0.0);
            let r = run_chunk(&job.dir(), model, language, i, &rel, use_gpu, cancel, &report).await;
            match r {
                Err(e) if use_gpu && !e.is::<Cancelled>() => {
                    tracing::warn!("GPU transcription failed, falling back to CPU: {e:#}");
                    use_gpu = false;
                    run_chunk(&job.dir(), model, language, i, &rel, false, cancel, &report).await?;
                }
                r => r?,
            }
        }
        let bytes = std::fs::read(&json)?;
        words.extend(parse_words(&serde_json::from_str(&String::from_utf8_lossy(&bytes))?));
    }
    on("Transcribing", 1.0);
    let t = Transcript { model: model.into(), language: language.into(), segments: sentences(words) };
    std::fs::write(&out_path, serde_json::to_string_pretty(&t)?)?;
    Ok(t)
}

#[allow(clippy::too_many_arguments)]
async fn run_chunk(
    dir: &Path,
    model: &str,
    language: &str,
    i: usize,
    rel: &str,
    gpu: bool,
    cancel: &Cancel,
    report: &(dyn Fn(f64) + Sync),
) -> Result<()> {
    // whisper-cli takes ANSI argv on Windows, so pass only ASCII paths relative to the job folder.
    let model_rel = format!("..\\..\\models\\ggml-{model}.bin");
    let vad_rel = format!("..\\..\\models\\{}", models::VAD_FILE);
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get().min(8));
    let part = format!("{rel}.part");
    let mut args: Vec<String> = [
        "-m", &model_rel, "-f", "audio.wav", "-l", language, "-t", &threads.to_string(),
        "-ot", &((i as f64 * CHUNK_SECS * 1000.0) as u64).to_string(),
        "-d", &((CHUNK_SECS * 1000.0) as u64).to_string(),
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

/// Group words into sentences: break after terminal punctuation or a pause > 1 s.
pub fn sentences(words: Vec<Word>) -> Vec<Segment> {
    let mut segs: Vec<Segment> = Vec::new();
    let mut cur: Vec<Word> = Vec::new();
    for w in words {
        if let Some(last) = cur.last() {
            let ends = last.text.ends_with(['.', '?', '!', '؟', '…', '。']);
            if ends || w.start - last.end > 1.0 {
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
}
