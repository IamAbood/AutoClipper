//! Per-clip edit state and ffmpeg rendering: cut, crop, avatar overlay, burned captions.

use crate::analyze::Candidates;
use crate::job::Job;
use crate::settings::{CaptionStyle, Settings};
use crate::tools::{self, Tool};
use crate::transcribe::{Transcript, Word};
use crate::{audio, avatar, captions, Cancel, Progress};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const FPS: f64 = 30.0;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AvatarPlacement {
    pub enabled: bool,
    pub pack: String,
    /// Centre of the character as fractions of the output frame.
    pub x: f64,
    pub y: f64,
    /// Character height as a fraction of the output frame height.
    pub scale: f64,
}

/// Everything the editor can change about one clip. Saved as clips\<id>\edit.json
/// and exported as the .clipproj project file.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ClipEdit {
    pub job_id: String,
    pub clip_id: usize,
    /// Seconds in the source video. Manual edits may go anywhere in the source.
    pub start: f64,
    pub end: f64,
    /// "16:9" (source framing) or "9:16" (crop).
    pub aspect: String,
    /// Horizontal position of the 9:16 crop window: 0 = left edge, 0.5 = centre, 1 = right edge.
    pub crop_x: f64,
    pub captions: bool,
    /// Edited caption words, keyed by the word's source start time in ms. "" deletes the word.
    pub text_overrides: BTreeMap<String, String>,
    pub caption: CaptionStyle,
    pub avatar: AvatarPlacement,
    /// "single", "split" (9:16 with a facecam box on top, gameplay below) or "blur"
    /// (whole picture in a 9:16 frame over a blurred copy of itself).
    #[serde(default = "single")]
    pub layout: String,
    /// Facecam area in the source for "split", as fractions of the source size.
    #[serde(default)]
    pub cam: Cam,
    /// Auto-follow: [source time s, crop_x] keys; empty = fixed `crop_x`.
    #[serde(default)]
    pub follow: Vec<[f64; 2]>,
    /// Hook text shown at the top for the whole clip ("" = none).
    #[serde(default)]
    pub title: String,
    /// Quick zoom-in on the loudest hits.
    #[serde(default)]
    pub zoom_punch: bool,
    /// Background music file ("" = none); ducked under speech.
    #[serde(default)]
    pub music: String,
    #[serde(default = "music_volume")]
    pub music_volume: f64,
    /// Split layout: share of the frame used by the top person (0.2–0.8).
    #[serde(default = "split_top")]
    pub split_top: f64,
    /// Split layout: who's on screen from each mark on (sorted by time; none = both throughout).
    #[serde(default)]
    pub shots: Vec<Shot>,
    /// Cut pauses out of the clip when rendering.
    #[serde(default)]
    pub cut_silence: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Shot {
    /// Source time (s) this view starts.
    pub t: f64,
    /// "both", "top" or "bottom".
    pub view: String,
}

fn split_top() -> f64 {
    SPLIT_TOP
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct Cam {
    pub x: f64,
    pub y: f64,
    /// Width as a fraction of the source width; height follows from the top panel's shape.
    pub w: f64,
}

impl Default for Cam {
    fn default() -> Self {
        Cam { x: 0.72, y: 0.02, w: 0.26 }
    }
}

fn single() -> String {
    "single".into()
}

fn music_volume() -> f64 {
    0.25
}

/// Default share of the 9:16 frame used by the facecam in split layout.
pub const SPLIT_TOP: f64 = 0.4;

impl ClipEdit {
    pub fn dir(job: &Job, clip_id: usize) -> PathBuf {
        job.dir().join("clips").join(clip_id.to_string())
    }

    pub fn from_candidate(job: &Job, clip_id: usize, s: &Settings) -> Result<ClipEdit> {
        let c = Candidates::load(job).context("run analyze first")?;
        let cand = c.candidates.iter().find(|c| c.id == clip_id).with_context(|| format!("no clip #{clip_id}"))?;
        Ok(ClipEdit {
            job_id: job.id.clone(),
            clip_id,
            start: cand.clip.start,
            end: cand.clip.end,
            aspect: s.aspect.clone(),
            crop_x: 0.5,
            captions: true,
            text_overrides: BTreeMap::new(),
            caption: s.caption.clone(),
            avatar: AvatarPlacement {
                enabled: s.avatar.enabled,
                pack: s.avatar.pack.clone(),
                x: s.avatar.x,
                y: s.avatar.y,
                scale: s.avatar.scale,
            },
            layout: single(),
            cam: Cam::default(),
            follow: Vec::new(),
            title: String::new(),
            zoom_punch: false,
            music: String::new(),
            music_volume: music_volume(),
            split_top: SPLIT_TOP,
            shots: Vec::new(),
            cut_silence: false,
        })
    }

    /// Crop position at a source time (follows the auto-follow path when set).
    pub fn crop_at(&self, t: f64) -> f64 {
        let f = &self.follow;
        match f.iter().position(|k| k[0] > t) {
            _ if f.is_empty() => self.crop_x,
            Some(0) => f[0][1],
            None => f[f.len() - 1][1],
            Some(i) => {
                let (a, b) = (f[i - 1], f[i]);
                a[1] + (b[1] - a[1]) * (t - a[0]) / (b[0] - a[0]).max(1e-6)
            }
        }
    }

    pub fn is_split(&self) -> bool {
        self.layout == "split"
    }

    /// Saved edit if present, else a fresh one from the candidate.
    pub fn load_or_create(job: &Job, clip_id: usize, s: &Settings) -> Result<ClipEdit> {
        match std::fs::read(Self::dir(job, clip_id).join("edit.json")) {
            Ok(b) => Ok(serde_json::from_slice(&b)?),
            Err(_) => Self::from_candidate(job, clip_id, s),
        }
    }

    pub fn save(&self, job: &Job) -> Result<()> {
        let dir = Self::dir(job, self.clip_id);
        std::fs::create_dir_all(&dir)?;
        std::fs::write(dir.join("edit.json"), serde_json::to_string_pretty(self)?)?;
        Ok(())
    }

    /// Caption words inside the clip with overrides applied, times relative to the clip start.
    pub fn words(&self, t: Option<&Transcript>) -> Vec<Word> {
        let Some(t) = t else { return Vec::new() };
        t.words()
            .filter(|w| w.end > self.start && w.start < self.end)
            .filter_map(|w| {
                let text = self.text_overrides.get(&word_key(w)).cloned().unwrap_or_else(|| w.text.clone());
                let text = text.trim().to_string();
                (!text.is_empty()).then(|| Word {
                    start: (w.start - self.start).max(0.0),
                    end: (w.end.min(self.end) - self.start).max(0.0),
                    text,
                })
            })
            .collect()
    }
}

/// Override key for a transcript word.
pub fn word_key(w: &Word) -> String {
    ((w.start * 1000.0).round() as u64).to_string()
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Quality {
    /// Half resolution, fastest encoder settings — for the editor preview.
    Proxy,
    Full,
}

/// Source video size.
pub async fn probe_size(video: &Path, cancel: &Cancel) -> Result<(u32, u32)> {
    let out = tools::run(
        Tool::Ffprobe,
        ["-v".as_ref(), "error".as_ref(), "-select_streams".as_ref(), "v:0".as_ref(), "-show_entries".as_ref(),
         "stream=width,height".as_ref(), "-of".as_ref(), "csv=p=0:s=x".as_ref(), video.as_os_str()],
        None,
        cancel,
        |_, _| {},
    )
    .await?;
    let (w, h) = out.trim().split_once('x').context("ffprobe: no video size")?;
    Ok((w.trim().parse()?, h.trim().parse()?))
}

fn even(x: f64) -> u32 {
    ((x / 2.0).round() as u32 * 2).max(2)
}

/// Output size + crop filter for an aspect choice.
pub fn geometry(src: (u32, u32), aspect: &str, crop_x: f64, q: Quality) -> (u32, u32, String) {
    let (sw, sh) = (src.0 as f64, src.1 as f64);
    let half = if q == Quality::Proxy { 0.5 } else { 1.0 };
    if aspect == "9:16" {
        let (ow, oh) = (even(1080.0 * half), even(1920.0 * half));
        // Largest 9:16 window inside the source.
        let (cw, ch) = if sw / sh > 9.0 / 16.0 { (even(sh * 9.0 / 16.0), sh as u32) } else { (sw as u32, even(sw * 16.0 / 9.0)) };
        let x = ((sw - cw as f64) * crop_x.clamp(0.0, 1.0)).round();
        let y = ((sh - ch as f64) / 2.0).round();
        (ow, oh, format!("crop={cw}:{ch}:{x}:{y},scale={ow}:{oh}"))
    } else {
        let oh = even(1080.0 * half);
        let ow = even(sw * oh as f64 / sh);
        (ow, oh, format!("scale={ow}:{oh}"))
    }
}

/// ffmpeg expression for the crop's x offset in px (`t` = seconds from clip start):
/// a constant, or a piecewise-linear path when auto-follow is on.
fn crop_x_expr(edit: &ClipEdit, span: f64) -> String {
    format!("'{}'", crop_x_raw(edit, span))
}

/// When each view is on screen, as an ffmpeg expression over clip time; None when no shots
/// are marked (split shows both people throughout).
fn shot_expr(edit: &ClipEdit, view: &str) -> Option<String> {
    if edit.shots.is_empty() {
        return None;
    }
    let mut s = edit.shots.clone();
    s.sort_by(|a, b| a.t.total_cmp(&b.t));
    let terms: Vec<String> = s
        .iter()
        .enumerate()
        .filter(|(_, k)| k.view == view)
        .map(|(i, k)| {
            let a = (k.t - edit.start).max(0.0);
            let b = s.get(i + 1).map_or(1e6, |n| n.t - edit.start);
            format!("gte(t,{a:.3})*lt(t,{b:.3})")
        })
        .collect();
    Some(if terms.is_empty() { "0".into() } else { terms.join("+") })
}

/// [`crop_x_expr`] without the filtergraph quotes.
fn crop_x_raw(edit: &ClipEdit, span: f64) -> String {
    if edit.follow.len() < 2 {
        return format!("{}", (span * edit.crop_x.clamp(0.0, 1.0)).round());
    }
    let k: Vec<(f64, f64)> = edit.follow.iter().map(|k| (k[0] - edit.start, k[1].clamp(0.0, 1.0))).collect();
    let mut e = format!("lt(t,{:.3})*{:.4}", k[0].0, k[0].1);
    for w in k.windows(2) {
        let ((a, xa), (b, xb)) = (w[0], w[1]);
        if b > a {
            e += &format!("+gte(t,{a:.3})*lt(t,{b:.3})*({xa:.4}+{:.6}*(t-({a:.3})))", (xb - xa) / (b - a));
        }
    }
    let (tn, xn) = k[k.len() - 1];
    e += &format!("+gte(t,{tn:.3})*{xn:.4}");
    format!("{span:.0}*({e})")
}

/// Output size + video filter chain (crop/scale, split layout, auto-follow) for an edit.
pub fn frame_filter(src: (u32, u32), edit: &ClipEdit, q: Quality) -> (u32, u32, String) {
    let (sw, sh) = (src.0 as f64, src.1 as f64);
    let half = if q == Quality::Proxy { 0.5 } else { 1.0 };
    if edit.is_split() {
        let (ow, oh) = (even(1080.0 * half), even(1920.0 * half));
        let top = even(oh as f64 * edit.split_top.clamp(0.2, 0.8));
        let bot = oh - top;
        let cw = even((edit.cam.w * sw).clamp(16.0, sw));
        let ch = even((cw as f64 * top as f64 / ow as f64).min(sh));
        let cx = (edit.cam.x * sw).clamp(0.0, sw - cw as f64).round();
        let cy = (edit.cam.y * sh).clamp(0.0, (sh - ch as f64).max(0.0)).round();
        let r = ow as f64 / bot as f64;
        let (gw, gh) = if sw / sh > r { (even(sh * r), sh as u32) } else { (sw as u32, even(sw / r)) };
        let gy = ((sh - gh as f64) / 2.0).round();
        let gx = crop_x_raw(edit, sw - gw as f64);
        let both = format!("split[cam][game];[cam]crop={cw}:{ch}:{cx}:{cy},scale={ow}:{top}[top];[game]crop={gw}:{gh}:'{gx}':{gy},scale={ow}:{bot}[bot];[top][bot]vstack");
        let (Some(only_top), Some(only_bot)) = (shot_expr(edit, "top"), shot_expr(edit, "bottom")) else {
            return (ow, oh, both);
        };
        // Full screen for one person at the same zoom as their panel, 9:16, centred on it.
        let fh = (cw as f64 * oh as f64 / ow as f64).min(sh);
        let fw = even(fh * ow as f64 / oh as f64);
        let fh = even(fh);
        let fx = (cx + cw as f64 / 2.0 - fw as f64 / 2.0).clamp(0.0, sw - fw as f64).round();
        let fy = (cy + ch as f64 / 2.0 - fh as f64 / 2.0).clamp(0.0, (sh - fh as f64).max(0.0)).round();
        let bw = even(gh as f64 * ow as f64 / oh as f64).min(gw);
        let bx = format!("min(max(({gx})+{},0),{})", (gw - bw) / 2, sw as u32 - bw);
        return (
            ow,
            oh,
            format!(
                "split=3[s1][s2][s3];[s1]{both}[both];[s2]crop={fw}:{fh}:{fx}:{fy},scale={ow}:{oh}[fa];\
                 [s3]crop={bw}:{gh}:'{bx}':{gy},scale={ow}:{oh}[fb];\
                 [both][fa]overlay=0:0:enable='{only_top}'[o1];[o1][fb]overlay=0:0:enable='{only_bot}'"
            ),
        );
    }
    if edit.layout == "blur" {
        let (ow, oh) = (even(1080.0 * half), even(1920.0 * half));
        // Blur a small copy (cheap), then scale it up behind the full picture.
        return (
            ow,
            oh,
            format!(
                "split[bg][fg];[bg]scale=270:480:force_original_aspect_ratio=increase,crop=270:480,boxblur=10:2,scale={ow}:{oh}[bgb];\
                 [fg]scale={ow}:{oh}:force_original_aspect_ratio=decrease[fgs];[bgb][fgs]overlay=(W-w)/2:(H-h)/2"
            ),
        );
    }
    let (ow, oh, plain) = geometry(src, &edit.aspect, edit.crop_x, q);
    if edit.aspect != "9:16" || edit.follow.len() < 2 {
        return (ow, oh, plain);
    }
    let (cw, ch) = if sw / sh > 9.0 / 16.0 { (even(sh * 9.0 / 16.0), sh as u32) } else { (sw as u32, even(sw * 16.0 / 9.0)) };
    let y = ((sh - ch as f64) / 2.0).round();
    (ow, oh, format!("crop={cw}:{ch}:{}:{y},scale={ow}:{oh}", crop_x_expr(edit, sw - cw as f64)))
}

/// Clip-relative times of the loudest sudden hits (≥ 12 dB over the clip's median, ≥ 3 s apart, max 8).
pub fn punches(env: &[f32], start: f64, end: f64) -> Vec<f64> {
    let blk = audio::ENV_RATE / 4;
    let a = (start.max(0.0) * audio::ENV_RATE as f64) as usize;
    let b = ((end * audio::ENV_RATE as f64) as usize).min(env.len());
    if b <= a + blk * 4 {
        return Vec::new();
    }
    let lv: Vec<f32> = env[a..b].chunks(blk).map(|c| c.iter().copied().fold(f32::MIN, f32::max)).collect();
    let mut sorted = lv.clone();
    sorted.sort_by(f32::total_cmp);
    let med = sorted[sorted.len() / 2];
    let mut cand: Vec<(usize, f32)> = (1..lv.len()).filter(|&i| lv[i] > med + 12.0 && lv[i] - lv[i - 1] > 6.0).map(|i| (i, lv[i])).collect();
    cand.sort_by(|x, y| y.1.total_cmp(&x.1));
    let mut out: Vec<f64> = Vec::new();
    for (i, _) in cand {
        let t = i as f64 * 0.25;
        if out.iter().all(|p| (p - t).abs() >= 3.0) {
            out.push(t);
            if out.len() == 8 {
                break;
            }
        }
    }
    out.sort_by(f64::total_cmp);
    out
}

/// Clip-relative pauses worth cutting: stretches ≥ 0.6 s well below the clip's speaking level,
/// minus 0.15 s at each side so words aren't clipped. Empty when there's no clear quiet/loud contrast.
pub fn silent_gaps(env: &[f32], start: f64, end: f64) -> Vec<(f64, f64)> {
    let r = audio::ENV_RATE as f64;
    let a = (start.max(0.0) * r) as usize;
    let b = ((end * r) as usize).min(env.len());
    if b <= a + audio::ENV_RATE {
        return Vec::new();
    }
    let lv = &env[a..b];
    let mut sorted = lv.to_vec();
    sorted.sort_by(f32::total_cmp);
    let (floor, loud) = (sorted[sorted.len() / 10], sorted[sorted.len() * 9 / 10]);
    if loud - floor < 15.0 {
        return Vec::new();
    }
    let thr = floor + (loud - floor) * 0.25;
    let mut out = Vec::new();
    let mut run: Option<usize> = None;
    for i in 0..=lv.len() {
        let quiet = i < lv.len() && lv[i] < thr;
        match (quiet, run) {
            (true, None) => run = Some(i),
            (false, Some(s)) => {
                if (i - s) as f64 / r >= 0.6 {
                    out.push((s as f64 / r + 0.15, i as f64 / r - 0.15));
                }
                run = None;
            }
            _ => {}
        }
    }
    out
}

/// Zoom filter: +15 % instantly at each hit, easing back over 0.5 s.
fn zoom_filter(hits: &[f64], ow: u32, oh: u32) -> Option<String> {
    if hits.is_empty() {
        return None;
    }
    let z: Vec<String> = hits.iter().map(|p| format!("between(t,{p:.2},{e:.2})*(1-(t-{p:.2})/0.5)", e = p + 0.5)).collect();
    let z = format!("(1+0.15*({}))", z.join("+"));
    Some(format!("scale=w='2*trunc({ow}*{z}/2)':h='2*trunc({oh}*{z}/2)':eval=frame,crop={ow}:{oh}"))
}

/// NVENC availability, probed once per process.
pub async fn has_nvenc(cancel: &Cancel) -> bool {
    static NVENC: tokio::sync::OnceCell<bool> = tokio::sync::OnceCell::const_new();
    *NVENC
        .get_or_init(|| async {
            let ok = tools::run(
                Tool::Ffmpeg,
                ["-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i", "color=black:s=256x256:d=0.2", "-c:v", "h264_nvenc", "-f", "null", "-"],
                None,
                cancel,
                |_, _| {},
            )
            .await
            .is_ok();
            tracing::info!("NVENC available: {ok}");
            ok
        })
        .await
}

pub(crate) async fn video_codec_args(q: Quality, cancel: &Cancel) -> Vec<&'static str> {
    let nv = Settings::load().gpu && has_nvenc(cancel).await;
    let mut v = match (nv, q) {
        (true, Quality::Full) => vec!["-c:v", "h264_nvenc", "-preset", "p5", "-rc", "vbr", "-cq", "20", "-b:v", "0"],
        (true, Quality::Proxy) => vec!["-c:v", "h264_nvenc", "-preset", "p1", "-rc", "vbr", "-cq", "28", "-b:v", "0"],
        (false, Quality::Full) => vec!["-c:v", "libx264", "-preset", "veryfast", "-crf", "20"],
        (false, Quality::Proxy) => vec!["-c:v", "libx264", "-preset", "ultrafast", "-crf", "28"],
    };
    v.extend(["-pix_fmt", "yuv420p"]);
    v
}

/// Pipe of avatar frames for one clip: (canvas w, h, overlay x, y, frame receiver).
struct AvatarFeed {
    w: u32,
    h: u32,
    x: i64,
    y: i64,
    rx: tokio::sync::mpsc::Receiver<Vec<u8>>,
}

/// Start generating avatar overlay frames on a blocking thread.
/// `full_frame`: paint onto a full output-size canvas (for the separate overlay video).
fn avatar_feed(job: &Job, edit: &ClipEdit, s: &Settings, ow: u32, oh: u32, full_frame: bool) -> Result<AvatarFeed> {
    let env = audio::ensure_envelope(job)?;
    let pack = avatar::Pack::load(&edit.avatar.pack)?;
    let k = oh.min(ow) as f64 / 1080.0;
    let frames = pack.scaled((edit.avatar.scale * oh as f64).round().max(8.0) as u32);
    let bounce = s.avatar.bounce * k;
    let margin = bounce.ceil() as u32 + 2;
    let (sw, sh) = (frames.iter().map(|f| f.width()).max().unwrap_or(1), frames[0].height());
    let (cw, ch) = (sw + 2 * margin, sh + 2 * margin);
    // Keep the whole character inside the frame.
    let x = (edit.avatar.x * ow as f64 - cw as f64 / 2.0).round().clamp(0.0, (ow as f64 - cw as f64).max(0.0)) as i64;
    let y = (edit.avatar.y * oh as f64 - ch as f64 / 2.0).round().clamp(0.0, (oh as f64 - ch as f64).max(0.0)) as i64;
    let seed = edit.clip_id as u64 * 7919 + (edit.start * 1000.0) as u64;
    let poses = avatar::animate(&env, edit.start, edit.end, FPS, &s.avatar, bounce, seed);
    let (tx, rx) = tokio::sync::mpsc::channel(8);
    tokio::task::spawn_blocking(move || {
        let mut buf = Vec::new();
        for p in poses {
            if full_frame {
                let mut small = Vec::new();
                avatar::paint(&frames, p, cw, ch, margin, &mut small);
                let sprite = image::RgbaImage::from_raw(cw, ch, small).expect("canvas size");
                let mut canvas = image::RgbaImage::new(ow, oh);
                image::imageops::overlay(&mut canvas, &sprite, x, y);
                buf = canvas.into_raw();
            } else {
                avatar::paint(&frames, p, cw, ch, margin, &mut buf);
            }
            if tx.blocking_send(std::mem::take(&mut buf)).is_err() {
                return; // ffmpeg stopped
            }
        }
    });
    if full_frame {
        Ok(AvatarFeed { w: ow, h: oh, x: 0, y: 0, rx })
    } else {
        Ok(AvatarFeed { w: cw, h: ch, x, y, rx })
    }
}

/// What to burn into the video.
#[derive(Debug, Clone, Copy)]
pub struct Burn {
    pub captions: bool,
    pub avatar: bool,
}

/// Render a clip to `out` (MP4). Captions/avatar follow the edit unless `burn` turns them off.
#[allow(clippy::too_many_arguments)]
pub async fn render(
    job: &Job,
    edit: &ClipEdit,
    transcript: Option<&Transcript>,
    s: &Settings,
    q: Quality,
    burn: Burn,
    out: &Path,
    cancel: &Cancel,
    on: Progress<'_>,
) -> Result<()> {
    let video = job.video_path()?;
    let src = probe_size(&video, cancel).await?;
    let (ow, oh, mut geo) = frame_filter(src, edit, q);
    let dur = (edit.end - edit.start).max(0.1);
    let clip_dir = ClipEdit::dir(job, edit.clip_id);
    std::fs::create_dir_all(&clip_dir)?;
    if let Some(dir) = out.parent() {
        std::fs::create_dir_all(dir)?;
    }
    if edit.zoom_punch || edit.cut_silence || (burn.avatar && edit.avatar.enabled) {
        audio::ensure_audio(job, cancel, on).await?;
    }
    if edit.zoom_punch {
        if let Some(z) = zoom_filter(&punches(&audio::ensure_envelope(job)?, edit.start, edit.end), ow, oh) {
            geo = format!("{geo},{z}");
        }
    }

    let words = if edit.captions { edit.words(transcript) } else { Vec::new() };
    let use_caps = burn.captions && (!words.is_empty() || !edit.title.trim().is_empty());
    if use_caps {
        captions::ensure_fonts()?;
        std::fs::write(clip_dir.join("captions.ass"), captions::build_ass(&words, &edit.caption, ow, oh, &edit.title))?;
    }
    let feed = if burn.avatar && edit.avatar.enabled { Some(avatar_feed(job, edit, s, ow, oh, false)?) } else { None };

    // Filter graph. Paths are relative to the job folder (cwd), avoiding filter-escaping of drive colons.
    let mut graph = format!("[0:v]fps={FPS},{geo},setsar=1[v0]");
    let mut last = "v0".to_string();
    if let Some(f) = &feed {
        graph += &format!(";[{last}][1:v]overlay={}:{}:eof_action=pass:format=auto[v1]", f.x, f.y);
        last = "v1".into();
    }
    if use_caps {
        graph += &format!(";[{last}]subtitles=filename=clips/{}/captions.ass:fontsdir=../../fonts[v2]", edit.clip_id);
        last = "v2".into();
    }

    let mut args: Vec<String> = vec!["-ss".into(), format!("{:.3}", edit.start), "-t".into(), format!("{dur:.3}"), "-i".into(), video.to_string_lossy().into()];
    if let Some(f) = &feed {
        args.extend(["-f", "rawvideo", "-pix_fmt", "rgba", "-s"].map(String::from));
        args.push(format!("{}x{}", f.w, f.h));
        args.extend(["-r".into(), FPS.to_string(), "-i".into(), "pipe:0".into()]);
    }
    let mut audio_map = "0:a?".to_string();
    let music = edit.music.trim();
    if !music.is_empty() {
        anyhow::ensure!(Path::new(music).is_file(), "music file not found: {music}");
        let m = if feed.is_some() { 2 } else { 1 };
        args.extend(["-stream_loop".into(), "-1".into(), "-i".into(), music.into()]);
        // Music ducks whenever the video's own audio is loud (speech), then mixes underneath.
        graph += &format!(
            ";[0:a]asplit[a1][a2];[{m}:a]volume={:.3}[m];[m][a1]sidechaincompress=threshold=0.03:ratio=12:attack=15:release=400[duck];[a2][duck]amix=inputs=2:duration=first:normalize=0[aout]",
            edit.music_volume.clamp(0.0, 2.0)
        );
        audio_map = "[aout]".into();
    }
    // Pauses are cut last, so captions, zoom and the character stay in sync with what's kept.
    // ponytail: SRT/XML exports keep the uncut timeline; remap word times there if people need it.
    let gaps = if edit.cut_silence { silent_gaps(&audio::ensure_envelope(job)?, edit.start, edit.end) } else { Vec::new() };
    if !gaps.is_empty() {
        let keep = format!("not({})", gaps.iter().map(|(a, b)| format!("between(t,{a:.3},{b:.3})")).collect::<Vec<_>>().join("+"));
        let a_in = if audio_map == "[aout]" { "[aout]" } else { "[0:a]" };
        graph += &format!(";[{last}]select='{keep}',setpts=N/FRAME_RATE/TB[vcut];{a_in}aselect='{keep}',asetpts=N/SR/TB[acut]");
        last = "vcut".into();
        audio_map = "[acut]".into();
    }
    args.extend(["-filter_complex".into(), graph, "-map".into(), format!("[{last}]"), "-map".into(), audio_map]);
    args.extend(video_codec_args(q, cancel).await.into_iter().map(String::from));
    args.extend(["-c:a", "aac", "-b:a", "160k", "-movflags", "+faststart", "-t"].map(String::from));
    args.push(format!("{dur:.3}"));
    args.push(out.to_string_lossy().into());

    let label = if q == Quality::Proxy { "Rendering preview" } else { "Rendering" };
    tools::ffmpeg_in(&args, Some(&job.dir()), feed.map(|f| f.rx), dur, label, cancel, on).await
}

/// Transparent avatar-only overlay video (QuickTime Animation .mov, full output frame) for NLE timelines.
pub async fn render_avatar_overlay(job: &Job, edit: &ClipEdit, s: &Settings, out: &Path, cancel: &Cancel, on: Progress<'_>) -> Result<()> {
    audio::ensure_audio(job, cancel, on).await?;
    let src = probe_size(&job.video_path()?, cancel).await?;
    let (ow, oh, _) = geometry(src, &edit.aspect, edit.crop_x, Quality::Full);
    let feed = avatar_feed(job, edit, s, ow, oh, true)?;
    let dur = (edit.end - edit.start).max(0.1);
    let args: Vec<String> = vec![
        "-f".into(), "rawvideo".into(), "-pix_fmt".into(), "rgba".into(), "-s".into(), format!("{ow}x{oh}"),
        "-r".into(), FPS.to_string(), "-i".into(), "pipe:0".into(),
        "-c:v".into(), "qtrle".into(), "-pix_fmt".into(), "argb".into(), out.to_string_lossy().into(),
    ];
    tools::ffmpeg_in(&args, None, Some(feed.rx), dur, "Rendering avatar overlay", cancel, on).await
}

/// Render a few seconds of captions over a plain background to a PNG — used to verify fonts/RTL.
pub async fn caption_sample(words: &[Word], style: &CaptionStyle, out_png: &Path, cancel: &Cancel) -> Result<()> {
    let fonts = captions::ensure_fonts()?;
    let dir = fonts.parent().context("fonts dir")?.join("tmp");
    std::fs::create_dir_all(&dir)?;
    std::fs::write(dir.join("sample.ass"), captions::build_ass(words, style, 1080, 1920, ""))?;
    let t = words.first().map_or(0.0, |w| (w.start + w.end) / 2.0);
    let args: Vec<String> = vec![
        "-f".into(), "lavfi".into(), "-i".into(), "color=c=0x303040:s=1080x1920:d=5".into(),
        "-vf".into(), "subtitles=filename=sample.ass:fontsdir=../fonts".into(),
        "-ss".into(), format!("{t:.2}"), "-frames:v".into(), "1".into(), out_png.to_string_lossy().into(),
    ];
    tools::ffmpeg_in(&args, Some(&dir), None, 0.0, "Rendering caption sample", cancel, &|_, _| {}).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn geometry_crops_and_scales() {
        let (w, h, f) = geometry((1920, 1080), "9:16", 0.5, Quality::Full);
        assert_eq!((w, h), (1080, 1920));
        assert_eq!(f, "crop=608:1080:656:0,scale=1080:1920");
        let (_, _, f) = geometry((1920, 1080), "9:16", 0.0, Quality::Full);
        assert!(f.starts_with("crop=608:1080:0:0"));
        let (w, h, _) = geometry((1280, 720), "16:9", 0.5, Quality::Proxy);
        assert_eq!((w, h), (960, 540));
    }

    #[test]
    fn overrides_apply_by_word_start() {
        let t = Transcript {
            model: "x".into(),
            language: "en".into(),
            segments: crate::transcribe::sentences(vec![
                Word { start: 9.0, end: 9.5, text: "before".into() },
                Word { start: 10.2, end: 10.6, text: "teh".into() },
                Word { start: 10.6, end: 11.0, text: "um".into() },
                Word { start: 11.0, end: 11.4, text: "cat".into() },
            ]),
        };
        let mut e = ClipEdit {
            job_id: "j".into(),
            clip_id: 0,
            start: 10.0,
            end: 20.0,
            aspect: "9:16".into(),
            crop_x: 0.5,
            captions: true,
            text_overrides: BTreeMap::new(),
            caption: CaptionStyle::default(),
            avatar: AvatarPlacement { enabled: true, pack: "default".into(), x: 0.5, y: 0.5, scale: 0.3 },
            layout: single(),
            cam: Cam::default(),
            follow: Vec::new(),
            title: String::new(),
            zoom_punch: false,
            music: String::new(),
            music_volume: 0.25,
            split_top: SPLIT_TOP,
            shots: Vec::new(),
            cut_silence: false,
        };
        e.text_overrides.insert("10200".into(), "the".into());
        e.text_overrides.insert("10600".into(), "".into());
        let w = e.words(Some(&t));
        assert_eq!(w.iter().map(|w| w.text.as_str()).collect::<Vec<_>>(), ["the", "cat"]);
        assert!((w[0].start - 0.2).abs() < 1e-9);

        // Split layout: facecam panel on top, gameplay below, same output size.
        e.layout = "split".into();
        let (w, h, f) = frame_filter((1920, 1080), &e, Quality::Full);
        assert_eq!((w, h), (1080, 1920));
        assert!(f.contains("scale=1080:768[top]") && f.contains("scale=1080:1152[bot]") && f.ends_with("vstack"), "{f}");

        // Manual shots: person A alone from 12 s, both again from 15 s.
        e.split_top = 0.5;
        e.shots = vec![Shot { t: 15.0, view: "both".into() }, Shot { t: 12.0, view: "top".into() }];
        let (_, _, f) = frame_filter((1920, 1080), &e, Quality::Full);
        assert!(f.starts_with("split=3[s1][s2][s3];[s1]split[cam][game]") && f.contains("scale=1080:960[top]"), "{f}");
        assert!(f.contains("[both][fa]overlay=0:0:enable='gte(t,2.000)*lt(t,5.000)'[o1]") && f.ends_with("enable='0'"), "{f}");
        e.shots.clear();

        // Auto-follow: crop moves between keys.
        e.layout = single();
        e.follow = vec![[10.0, 0.0], [12.0, 1.0]];
        assert!((e.crop_at(11.0) - 0.5).abs() < 1e-9 && e.crop_at(5.0) == 0.0 && e.crop_at(99.0) == 1.0);
        let (_, _, f) = frame_filter((1920, 1080), &e, Quality::Full);
        assert!(f.contains("crop=608:1080:'1312*(lt(t,0.000)*0.0000+gte(t,0.000)*lt(t,2.000)*"), "{f}");
    }

    #[test]
    fn punches_pick_sudden_loud_hits() {
        let mut env = vec![-40f32; 3000]; // 30 s
        env[500..520].fill(-5.0); // hit at 5 s
        env[530..540].fill(-5.0); // same hit, too close
        env[2000..2030].fill(-8.0); // hit at 20 s
        assert_eq!(punches(&env, 0.0, 30.0), vec![5.0, 20.0]);
        assert_eq!(punches(&env, 10.0, 30.0), vec![10.0]);
        // Silence: 1 s pause between two loud stretches; a 0.3 s dip is kept.
        let mut env = vec![-10f32; 500];
        env[200..300].fill(-50.0);
        env[400..430].fill(-50.0);
        assert_eq!(silent_gaps(&env, 0.0, 5.0), vec![(2.15, 2.85)]);
        assert!(silent_gaps(&vec![-10f32; 500], 0.0, 5.0).is_empty());
        assert!(zoom_filter(&[1.0], 1080, 1920).unwrap().starts_with("scale=w='2*trunc(1080*(1+0.15*(between(t,1.00,1.50)"));
    }
}
