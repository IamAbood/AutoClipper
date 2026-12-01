//! Jobs: one folder per URL under jobs\<job_id>\, holding the video, info JSON, chat and heatmap.

use crate::tools::{self, Stream, Tool};
use crate::{check_cancel, paths, Cancel, Progress};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Job {
    pub id: String,
    pub url: String,
    pub title: String,
    /// Seconds; 0 when the site doesn't report it.
    pub duration: f64,
    /// yt-dlp extractor key, e.g. "Youtube", "TwitchVod", "Kick".
    pub extractor: String,
    /// File names relative to the job folder.
    pub video: Option<String>,
    pub chat: Option<Chat>,
    pub heatmap: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Chat {
    pub file: String,
    /// "youtube" (yt-dlp live_chat JSON lines) or "twitch" (TwitchDownloader JSON).
    pub format: String,
}

impl Job {
    pub fn dir(&self) -> PathBuf {
        paths::jobs_dir().join(&self.id)
    }

    pub fn load(id: &str) -> Result<Job> {
        let path = paths::jobs_dir().join(id).join("job.json");
        let text = std::fs::read_to_string(&path).with_context(|| format!("reading job {id} ({})", path.display()))?;
        Ok(serde_json::from_str(&text)?)
    }

    pub fn save(&self) -> Result<()> {
        std::fs::write(self.dir().join("job.json"), serde_json::to_string_pretty(self)?)?;
        Ok(())
    }

    pub fn video_path(&self) -> Result<PathBuf> {
        Ok(self.dir().join(self.video.as_deref().context("job has no downloaded video")?))
    }

    /// All jobs, newest first.
    pub fn list() -> Vec<Job> {
        let mut jobs: Vec<Job> = std::fs::read_dir(paths::jobs_dir())
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| Job::load(&e.file_name().to_string_lossy()).ok())
            .collect();
        jobs.sort_by(|a, b| b.id.cmp(&a.id));
        jobs
    }
}

/// Basic sanity check before handing a URL to yt-dlp.
pub fn validate_url(url: &str) -> Result<reqwest::Url> {
    let parsed = reqwest::Url::parse(url.trim()).context("that doesn't look like a link")?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        bail!("link must start with http:// or https://");
    }
    Ok(parsed)
}

/// Run yt-dlp with the shared flags (bundled deno + ffmpeg, no warnings).
pub(crate) async fn ytdlp(args: &[&OsStr], cancel: &Cancel, on_line: impl FnMut(Stream, &str)) -> Result<String> {
    let mut js: OsString = "deno:".into();
    js.push(Tool::Deno.path());
    let bin = paths::bin_dir();
    let base: [&OsStr; 5] =
        ["--js-runtimes".as_ref(), &js, "--ffmpeg-location".as_ref(), bin.as_os_str(), "--no-warnings".as_ref()];
    tools::run(Tool::YtDlp, base.iter().chain(args), None, cancel, on_line).await
}

/// Fetch metadata only (title, duration, ...). Returns the raw yt-dlp info JSON.
pub async fn probe(url: &str, cancel: &Cancel) -> Result<Value> {
    let url = validate_url(url)?;
    let out = ytdlp(&["-J".as_ref(), "--no-playlist".as_ref(), url.as_str().as_ref()], cancel, |_, _| {}).await?;
    serde_json::from_str(&out).context("yt-dlp returned invalid JSON")
}

pub fn title_of(info: &Value) -> String {
    info["title"].as_str().unwrap_or("(untitled)").to_string()
}

pub fn duration_of(info: &Value) -> f64 {
    info["duration"].as_f64().unwrap_or(0.0)
}

/// Create a job from probed info JSON and download everything into it.
/// Chat/heatmap failures are logged and skipped; only the video is required.
pub async fn download(url: &str, info: Value, cancel: &Cancel, on: Progress<'_>) -> Result<Job> {
    let url = validate_url(url)?.to_string();
    let mut job = Job {
        id: new_id(info["id"].as_str().unwrap_or("video"))?,
        url,
        title: title_of(&info),
        duration: duration_of(&info),
        extractor: info["extractor_key"].as_str().unwrap_or("").to_string(),
        video: None,
        chat: None,
        heatmap: None,
    };
    let dir = job.dir();
    std::fs::create_dir_all(&dir)?;
    std::fs::write(dir.join("info.json"), serde_json::to_vec(&info)?)?;
    job.save()?;

    if let Some(heat) = info["heatmap"].as_array().filter(|h| !h.is_empty()) {
        std::fs::write(dir.join("heatmap.json"), serde_json::to_vec(heat)?)?;
        job.heatmap = Some("heatmap.json".into());
    }

    job.video = Some(download_video(&dir, cancel, on).await?);
    job.save()?;

    check_cancel(cancel)?;
    on("Downloading chat replay", f64::NAN);
    match download_chat(&job, &info, cancel).await {
        Ok(chat) => job.chat = chat,
        Err(e) if e.is::<crate::Cancelled>() => return Err(e),
        Err(e) => tracing::warn!("chat download failed, continuing without chat: {e:#}"),
    }
    job.save()?;
    Ok(job)
}

fn new_id(name: &str) -> Result<String> {
    let clean: String = name.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').take(40).collect();
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_secs();
    Ok(format!("{secs}-{}", if clean.is_empty() { "video" } else { &clean }))
}

/// Audio-only files that get a generated picture on import.
pub const AUDIO_EXTS: &[&str] = &["mp3", "wav", "m4a", "aac", "ogg", "opus", "flac", "wma"];

/// Create a job from a video file on this PC (e.g. an OBS recording). The file is hard-linked
/// into the job folder when on the same drive (no extra space), copied otherwise.
pub async fn import_local(path: &Path, cancel: &Cancel, on: Progress<'_>) -> Result<Job> {
    anyhow::ensure!(path.is_file(), "file not found: {}", path.display());
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "video".into());
    let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_else(|| "mp4".into());
    let dur = tools::run(
        Tool::Ffprobe,
        ["-v".as_ref(), "error".as_ref(), "-show_entries".as_ref(), "format=duration".as_ref(), "-of".as_ref(), "csv=p=0".as_ref(), path.as_os_str()],
        None,
        cancel,
        |_, _| {},
    )
    .await
    .context("this file doesn't look like a video ffmpeg can read")?;
    let mut job = Job {
        id: new_id(&stem)?,
        url: path.to_string_lossy().into_owned(),
        title: stem,
        duration: dur.trim().parse().unwrap_or(0.0),
        extractor: "Local file".into(),
        video: None,
        chat: None,
        heatmap: None,
    };
    let dir = job.dir();
    std::fs::create_dir_all(&dir)?;
    if AUDIO_EXTS.contains(&ext.as_str()) {
        // Podcast / voice recording: a plain dark 1080p picture so every video feature works;
        // the character and captions make it watchable.
        let name = "video.mp4".to_string();
        let args: Vec<String> = vec![
            "-f".into(), "lavfi".into(), "-i".into(), "color=c=0x15151c:s=1920x1080:r=30".into(),
            "-i".into(), path.to_string_lossy().into(), "-map".into(), "0:v".into(), "-map".into(), "1:a".into(),
            "-shortest".into(), "-c:v".into(), "libx264".into(), "-preset".into(), "veryfast".into(), "-tune".into(), "stillimage".into(),
            "-pix_fmt".into(), "yuv420p".into(), "-c:a".into(), "aac".into(), "-b:a".into(), "192k".into(),
            dir.join(&name).to_string_lossy().into(),
        ];
        tools::ffmpeg(&args, job.duration, "Making a video from the audio", cancel, on).await?;
        job.video = Some(name);
        job.save()?;
        return Ok(job);
    }
    let name = format!("video.{ext}");
    if std::fs::hard_link(path, dir.join(&name)).is_err() {
        on("Copying video", f64::NAN);
        tokio::fs::copy(path, dir.join(&name)).await.with_context(|| format!("copying {}", path.display()))?;
    }
    job.video = Some(name);
    job.save()?;
    Ok(job)
}

/// Newest videos on a channel / VOD page: (id, url), newest first, at most 5 per tab.
/// YouTube channel roots come back as tabs (Videos, Live, Shorts) with their videos nested;
/// Shorts are skipped as too short to clip.
pub async fn latest_videos(url: &str, cancel: &Cancel) -> Result<Vec<(String, String)>> {
    let url = validate_url(url)?.to_string();
    let out = ytdlp(&["--flat-playlist".as_ref(), "-J".as_ref(), "--playlist-end".as_ref(), "5".as_ref(), url.as_ref()], cancel, |_, _| {}).await?;
    let v: Value = serde_json::from_str(&out).context("yt-dlp returned invalid JSON")?;
    let mut entries = Vec::new();
    for e in v["entries"].as_array().into_iter().flatten() {
        match e["entries"].as_array() {
            Some(nested) if !e["webpage_url"].as_str().unwrap_or("").ends_with("/shorts") => entries.extend(nested.iter().take(5).cloned()),
            Some(_) => {}
            None => entries.push(e.clone()),
        }
    }
    let mut out = Vec::new();
    for e in entries {
        let id = e["id"].as_str().unwrap_or_default().to_string();
        let link = e["url"].as_str().or(e["webpage_url"].as_str()).unwrap_or_default().to_string();
        if !id.is_empty() && link.starts_with("http") {
            out.push((id, link));
        }
    }
    Ok(out)
}

async fn download_video(dir: &Path, cancel: &Cancel, on: Progress<'_>) -> Result<String> {
    let info = dir.join("info.json");
    let out = ytdlp(
        &[
            "--load-info-json".as_ref(),
            info.as_os_str(),
            "-f".as_ref(),
            "bv*[height<=1080]+ba/b[height<=1080]/bv*+ba/b".as_ref(),
            "--merge-output-format".as_ref(),
            "mp4".as_ref(),
            "-P".as_ref(),
            dir.as_os_str(),
            "-o".as_ref(),
            "video.%(ext)s".as_ref(),
            "--newline".as_ref(),
            "--progress".as_ref(),
            "--progress-template".as_ref(),
            "download:PROGRESS %(progress._percent_str)s".as_ref(),
            "--print".as_ref(),
            "after_move:FILE %(filepath)s".as_ref(),
        ],
        cancel,
        |stream, line| {
            if let Some(pct) = line.strip_prefix("PROGRESS ") {
                if let Ok(p) = pct.trim().trim_end_matches('%').trim().parse::<f64>() {
                    on("Downloading video", p / 100.0);
                }
            } else if stream == Stream::Stderr {
                tracing::debug!("yt-dlp: {line}");
            }
        },
    )
    .await?;
    let path = out
        .lines()
        .find_map(|l| l.strip_prefix("FILE "))
        .context("yt-dlp finished but didn't report the output file")?;
    let name = Path::new(path.trim()).file_name().context("bad output path")?;
    Ok(name.to_string_lossy().into_owned())
}

async fn download_chat(job: &Job, info: &Value, cancel: &Cancel) -> Result<Option<Chat>> {
    let dir = job.dir();
    if info["subtitles"]["live_chat"].is_array() {
        let info_path = dir.join("info.json");
        ytdlp(
            &[
                "--load-info-json".as_ref(),
                info_path.as_os_str(),
                "--skip-download".as_ref(),
                "--write-subs".as_ref(),
                "--sub-langs".as_ref(),
                "live_chat".as_ref(),
                "-P".as_ref(),
                dir.as_os_str(),
                "-o".as_ref(),
                "chat".as_ref(),
            ],
            cancel,
            |_, _| {},
        )
        .await?;
        let file = "chat.live_chat.json";
        if !dir.join(file).is_file() {
            bail!("yt-dlp did not write {file}");
        }
        return Ok(Some(Chat { file: file.into(), format: "youtube".into() }));
    }
    if job.extractor.starts_with("Twitch") {
        let file = "chat.json";
        tools::run(
            Tool::TwitchDownloader,
            [
                "chatdownload".as_ref(),
                "--id".as_ref(),
                OsStr::new(&job.url),
                "-o".as_ref(),
                dir.join(file).as_os_str(),
                "--collision".as_ref(),
                "Overwrite".as_ref(),
                "--temp-path".as_ref(),
                dir.as_os_str(),
            ],
            Some(&dir),
            cancel,
            |_, _| {},
        )
        .await?;
        return Ok(Some(Chat { file: file.into(), format: "twitch".into() }));
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    #[test]
    fn validates_urls() {
        assert!(super::validate_url("https://www.youtube.com/watch?v=x").is_ok());
        assert!(super::validate_url("  https://kick.com/video/abc  ").is_ok());
        assert!(super::validate_url("ftp://x.com/a").is_err());
        assert!(super::validate_url("not a url").is_err());
    }
}
