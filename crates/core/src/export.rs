//! Exports: MP4, SRT, .clipproj, FCP7 XML (+ avatar overlay .mov), CapCut kit.
//!
//! CapCut: current desktop drafts are undocumented and (in recent versions) encrypted, so we do NOT
//! write drafts. Instead we export a "CapCut kit" folder that imports by drag-and-drop.

use crate::job::Job;
use crate::render::{self, Burn, ClipEdit, Quality};
use crate::settings::Settings;
use crate::tools::{self, Tool};
use crate::transcribe::Transcript;
use crate::{captions, Cancel, Progress};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::fmt::Write;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct Formats {
    pub mp4: bool,
    pub srt: bool,
    pub clipproj: bool,
    pub fcpxml: bool,
    pub capcut: bool,
    #[serde(default)]
    pub thumbnail: bool,
}

impl Default for Formats {
    fn default() -> Self {
        Formats { mp4: true, srt: true, clipproj: true, fcpxml: false, capcut: false, thumbnail: false }
    }
}

/// .clipproj: the edit plus enough context to find the source again.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClipProject {
    pub clipper_project: u32,
    pub source_url: String,
    pub source_title: String,
    pub edit: ClipEdit,
}

impl ClipProject {
    pub fn read(path: &Path) -> Result<ClipProject> {
        let p: ClipProject = serde_json::from_slice(&std::fs::read(path)?).context("not a .clipproj file")?;
        Ok(p)
    }
}

/// Windows-safe file name that keeps Arabic and other letters.
pub fn safe_name(s: &str) -> String {
    let cleaned: String = s
        .chars()
        .map(|c| if c.is_control() || r#"<>:"/\|?*"#.contains(c) { '_' } else { c })
        .collect();
    let t: String = cleaned.trim().trim_end_matches('.').chars().take(60).collect();
    if t.trim().is_empty() { "clip".into() } else { t.trim().to_string() }
}

/// Export one clip. Returns the files written.
#[allow(clippy::too_many_arguments)]
pub async fn export_clip(
    job: &Job,
    edit: &ClipEdit,
    s: &Settings,
    out_dir: &Path,
    f: Formats,
    cancel: &Cancel,
    on: Progress<'_>,
) -> Result<Vec<PathBuf>> {
    std::fs::create_dir_all(out_dir).with_context(|| format!("creating {}", out_dir.display()))?;
    let t = Transcript::load(job).ok();
    let base = format!("{} - clip {}", safe_name(&job.title), edit.clip_id + 1);
    let mut written = Vec::new();
    let words = edit.words(t.as_ref());
    let srt = captions::build_srt(&words, edit.caption.words_per_line);

    if f.mp4 {
        let p = out_dir.join(format!("{base}.mp4"));
        render::render(job, edit, t.as_ref(), s, Quality::Full, Burn { captions: true, avatar: true }, &p, cancel, on).await?;
        written.push(p);
    }
    if f.srt {
        let p = out_dir.join(format!("{base}.srt"));
        std::fs::write(&p, &srt)?;
        written.push(p);
    }
    if f.clipproj {
        let p = out_dir.join(format!("{base}.clipproj"));
        let proj = ClipProject { clipper_project: 1, source_url: job.url.clone(), source_title: job.title.clone(), edit: edit.clone() };
        std::fs::write(&p, serde_json::to_string_pretty(&proj)?)?;
        written.push(p);
    }
    if f.fcpxml {
        let dir = out_dir.join(format!("{base} (Premiere-Resolve)"));
        std::fs::create_dir_all(&dir)?;
        let overlay = dir.join("avatar_overlay.mov");
        if edit.avatar.enabled {
            render::render_avatar_overlay(job, edit, s, &overlay, cancel, on).await?;
        }
        std::fs::write(dir.join("captions.srt"), &srt)?;
        let video = job.video_path()?;
        let (src, fps) = probe_video(&video, cancel).await?;
        let (ow, oh, _) = render::geometry(src, &edit.aspect, edit.crop_x, Quality::Full);
        let xml = fcp7_xml(&base, edit, &video, src, fps, (ow, oh), edit.avatar.enabled.then_some(overlay.as_path()));
        let p = dir.join(format!("{base}.xml"));
        std::fs::write(&p, xml)?;
        written.push(dir);
    }
    if f.thumbnail {
        let p = out_dir.join(format!("{base} - thumbnail.jpg"));
        thumbnail(job, edit, &p, cancel, on).await?;
        written.push(p);
    }
    if f.capcut {
        let dir = out_dir.join(format!("{base} (CapCut kit)"));
        std::fs::create_dir_all(&dir)?;
        let clean = dir.join("video_clean.mp4");
        render::render(job, edit, t.as_ref(), s, Quality::Full, Burn { captions: false, avatar: false }, &clean, cancel, on).await?;
        std::fs::write(dir.join("captions.srt"), &srt)?;
        if edit.avatar.enabled {
            render::render_avatar_overlay(job, edit, s, &dir.join("avatar_overlay.mov"), cancel, on).await?;
        }
        std::fs::write(dir.join("README.txt"), CAPCUT_README)?;
        written.push(dir);
    }
    Ok(written)
}

/// Thumbnail JPG: the clip's loudest second, framed like the clip, with the hook text
/// (or the video title) in a big box on top.
pub async fn thumbnail(job: &Job, edit: &ClipEdit, out: &Path, cancel: &Cancel, on: Progress<'_>) -> Result<()> {
    crate::audio::ensure_audio(job, cancel, on).await?;
    let env = crate::audio::ensure_envelope(job)?;
    let loud = crate::signals::loudness_per_second(&env, edit.end.ceil() as usize + 1);
    let (a, b) = (edit.start as usize, (edit.end as usize).min(loud.len()));
    let t = (a..b.max(a + 1).min(loud.len())).max_by(|x, y| loud[*x].total_cmp(&loud[*y])).map_or(edit.start, |s| s as f64 + 0.5);
    let t = t.clamp(edit.start, edit.end);
    let video = job.video_path()?;
    let src = render::probe_size(&video, cancel).await?;
    let still = ClipEdit { follow: Vec::new(), crop_x: edit.crop_at(t), zoom_punch: false, ..edit.clone() };
    let (ow, oh, geo) = render::frame_filter(src, &still, Quality::Full);
    let title = if edit.title.trim().is_empty() { job.title.clone() } else { edit.title.clone() };
    let style = crate::settings::CaptionStyle { size: (edit.caption.size as f64 * 1.5) as u32, ..edit.caption.clone() };
    captions::ensure_fonts()?;
    let dir = ClipEdit::dir(job, edit.clip_id);
    std::fs::create_dir_all(&dir)?;
    std::fs::write(dir.join("thumb.ass"), captions::build_ass(&[], &style, ow, oh, &title))?;
    let args: Vec<String> = vec![
        "-ss".into(), format!("{t:.3}"), "-i".into(), video.to_string_lossy().into(),
        "-filter_complex".into(),
        format!("[0:v]{geo},setsar=1,subtitles=filename=clips/{}/thumb.ass:fontsdir=../../fonts[v]", edit.clip_id),
        "-map".into(), "[v]".into(), "-frames:v".into(), "1".into(), "-q:v".into(), "2".into(), out.to_string_lossy().into(),
    ];
    tools::ffmpeg_in(&args, Some(&job.dir()), None, 0.0, "Making thumbnail", cancel, on).await
}

/// Join clips (in the given order) into one video with 0.3 s crossfades.
pub async fn compilation(job: &Job, edits: &[ClipEdit], s: &Settings, out: &Path, cancel: &Cancel, on: Progress<'_>) -> Result<()> {
    const X: f64 = 0.3;
    anyhow::ensure!(edits.len() >= 2, "pick at least two clips for a compilation");
    let src = render::probe_size(&job.video_path()?, cancel).await?;
    let size = |e: &ClipEdit| {
        let (w, h, _) = render::frame_filter(src, e, Quality::Full);
        (w, h)
    };
    anyhow::ensure!(edits.iter().all(|e| size(e) == size(&edits[0])), "all clips in a compilation need the same format (all 9:16 or all 16:9)");
    let t = Transcript::load(job).ok();
    let mut args: Vec<String> = Vec::new();
    let mut parts = Vec::new();
    for (i, e) in edits.iter().enumerate() {
        let p = ClipEdit::dir(job, e.clip_id).join("part.mp4");
        let label = format!("Part {}/{}", i + 1, edits.len());
        let step = |stage: &str, f: f64| on(&format!("{label}: {stage}"), f);
        render::render(job, e, t.as_ref(), s, Quality::Full, Burn { captions: true, avatar: true }, &p, cancel, &step).await?;
        args.extend(["-i".into(), p.to_string_lossy().into_owned()]);
        parts.push(p);
    }
    let mut g = Vec::new();
    let (mut v, mut a, mut off) = ("0:v".to_string(), "0:a".to_string(), 0.0);
    for i in 1..edits.len() {
        off += (edits[i - 1].end - edits[i - 1].start) - X;
        g.push(format!("[{v}][{i}:v]xfade=transition=fade:duration={X}:offset={off:.3}[v{i}]"));
        g.push(format!("[{a}][{i}:a]acrossfade=d={X}[a{i}]"));
        (v, a) = (format!("v{i}"), format!("a{i}"));
    }
    let total = edits.iter().map(|e| e.end - e.start).sum::<f64>() - X * (edits.len() - 1) as f64;
    args.extend(["-filter_complex".into(), g.join(";"), "-map".into(), format!("[{v}]"), "-map".into(), format!("[{a}]")]);
    args.extend(render::video_codec_args(Quality::Full, cancel).await.into_iter().map(String::from));
    args.extend(["-c:a", "aac", "-b:a", "160k", "-movflags", "+faststart"].map(String::from));
    args.push(out.to_string_lossy().into());
    let r = tools::ffmpeg(&args, total, "Joining clips", cancel, on).await;
    for p in parts {
        let _ = std::fs::remove_file(p);
    }
    r
}

const CAPCUT_README: &str = "CapCut kit (made by Clipper)
==========================

CapCut's project format is private, so Clipper gives you the pieces instead:

  video_clean.mp4     the clip, cropped, without captions or character
  captions.srt        word-timed captions
  avatar_overlay.mov  the animated character on a transparent background (if enabled)

How to use it in CapCut desktop:
  1. New project -> Import -> select video_clean.mp4 and drag it onto the timeline.
  2. Text -> Local captions (or 'Import captions') -> choose captions.srt.
     Style the captions however you like in CapCut.
  3. Import avatar_overlay.mov and drag it onto a track ABOVE the video, starting at 0:00.
     It is already the same size as the video and transparent, so it lines up by itself.
  4. Export from CapCut as usual.
";

/// Source size + frame rate.
pub async fn probe_video(video: &Path, cancel: &Cancel) -> Result<((u32, u32), f64)> {
    let size = render::probe_size(video, cancel).await?;
    let out = tools::run(
        Tool::Ffprobe,
        ["-v".as_ref(), "error".as_ref(), "-select_streams".as_ref(), "v:0".as_ref(), "-show_entries".as_ref(),
         "stream=avg_frame_rate".as_ref(), "-of".as_ref(), "csv=p=0".as_ref(), video.as_os_str()],
        None,
        cancel,
        |_, _| {},
    )
    .await?;
    let fps = match out.trim().split_once('/') {
        Some((a, b)) => a.parse::<f64>().unwrap_or(30.0) / b.parse::<f64>().unwrap_or(1.0).max(1.0),
        None => out.trim().parse().unwrap_or(30.0),
    };
    Ok((size, if fps.is_finite() && fps > 1.0 { fps } else { 30.0 }))
}

/// file://localhost/D:/path%20with%20spaces/... (UTF-8 percent-encoded).
pub fn file_url(p: &Path) -> String {
    let s = p.to_string_lossy().replace('\\', "/");
    let mut out = String::from("file://localhost/");
    for b in s.trim_start_matches('/').bytes() {
        if b.is_ascii_alphanumeric() || b"-._~/:".contains(&b) {
            out.push(b as char);
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// FCP7 XML (xmeml v5) timeline for Premiere Pro / DaVinci Resolve: source video with in/out
/// (scaled/positioned to mimic the crop) on V1 + A1, avatar overlay on V2.
pub fn fcp7_xml(
    name: &str,
    edit: &ClipEdit,
    video: &Path,
    src: (u32, u32),
    src_fps: f64,
    out: (u32, u32),
    overlay: Option<&Path>,
) -> String {
    let seq_fps = 30u32;
    let src_tb = src_fps.round().max(1.0) as u32;
    let dur_frames = ((edit.end - edit.start) * seq_fps as f64).round() as u64;
    let in_f = (edit.start * src_tb as f64).round() as u64;
    let out_f = (edit.end * src_tb as f64).round() as u64;
    let src_total = out_f + src_tb as u64 * 3600 * 12;
    // Scale so the source fills the sequence height; shift horizontally to the crop position.
    let scale = 100.0 * (out.1 as f64 / src.1 as f64).max(out.0 as f64 / src.0 as f64);
    let scaled_w = src.0 as f64 * scale / 100.0;
    let spare = (scaled_w - out.0 as f64).max(0.0);
    // FCP7 centre offsets are fractions of the sequence size; 0 = centred.
    let horiz = (0.5 - edit.crop_x.clamp(0.0, 1.0)) * spare / out.0 as f64;
    let rate = |tb: u32| format!("<rate><timebase>{tb}</timebase><ntsc>FALSE</ntsc></rate>");
    let mut x = String::new();
    let _ = write!(
        x,
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE xmeml>
<xmeml version="5">
<sequence id="seq-1">
<name>{n}</name>
<duration>{dur_frames}</duration>
{r}
<media>
<video>
<format><samplecharacteristics>{r}<width>{ow}</width><height>{oh}</height><pixelaspectratio>square</pixelaspectratio></samplecharacteristics></format>
<track>
<clipitem id="clip-src">
<name>{vn}</name>
<duration>{src_total}</duration>
{rs}
<start>0</start><end>{dur_frames}</end><in>{in_f}</in><out>{out_f}</out>
<file id="file-src">
<name>{vn}</name>
<pathurl>{vu}</pathurl>
{rs}
<duration>{src_total}</duration>
<media><video><samplecharacteristics><width>{sw}</width><height>{sh}</height></samplecharacteristics></video><audio/></media>
</file>
<filter><effect><name>Basic Motion</name><effectid>basic</effectid><effectcategory>motion</effectcategory><effecttype>motion</effecttype><mediatype>video</mediatype>
<parameter><parameterid>scale</parameterid><name>Scale</name><value>{scale:.3}</value></parameter>
<parameter><parameterid>center</parameterid><name>Center</name><value><horiz>{horiz:.5}</horiz><vert>0</vert></value></parameter>
</effect></filter>
</clipitem>
</track>
"#,
        n = esc(name),
        r = rate(seq_fps),
        rs = rate(src_tb),
        ow = out.0,
        oh = out.1,
        sw = src.0,
        sh = src.1,
        vn = esc(&video.file_name().unwrap_or_default().to_string_lossy()),
        vu = esc(&file_url(video)),
    );
    if let Some(ov) = overlay {
        let _ = write!(
            x,
            r#"<track>
<clipitem id="clip-avatar">
<name>avatar_overlay.mov</name>
<duration>{dur_frames}</duration>
{r}
<start>0</start><end>{dur_frames}</end><in>0</in><out>{dur_frames}</out>
<file id="file-avatar"><name>avatar_overlay.mov</name><pathurl>{u}</pathurl>{r}<duration>{dur_frames}</duration>
<media><video><samplecharacteristics><width>{ow}</width><height>{oh}</height></samplecharacteristics></video></media></file>
</clipitem>
</track>
"#,
            r = rate(seq_fps),
            u = esc(&file_url(ov)),
            ow = out.0,
            oh = out.1,
        );
    }
    let _ = write!(
        x,
        r#"</video>
<audio>
<track>
<clipitem id="clip-src-audio">
<name>{vn}</name>
<duration>{src_total}</duration>
{rs}
<start>0</start><end>{dur_frames}</end><in>{in_f}</in><out>{out_f}</out>
<file id="file-src"/>
<sourcetrack><mediatype>audio</mediatype><trackindex>1</trackindex></sourcetrack>
</clipitem>
</track>
</audio>
</media>
</sequence>
</xmeml>
"#,
        rs = rate(src_tb),
        vn = esc(&video.file_name().unwrap_or_default().to_string_lossy()),
    );
    x
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_urls() {
        assert_eq!(safe_name("What?! <no> way: يا رجل."), "What_! _no_ way_ يا رجل");
        assert_eq!(file_url(Path::new(r"D:\My Clips\يا.mp4")), "file://localhost/D:/My%20Clips/%D9%8A%D8%A7.mp4");
    }

    #[test]
    fn fcp7_has_in_out_and_tracks() {
        let e = ClipEdit {
            job_id: "j".into(),
            clip_id: 0,
            start: 10.0,
            end: 25.0,
            aspect: "9:16".into(),
            crop_x: 0.5,
            captions: true,
            text_overrides: Default::default(),
            caption: Default::default(),
            avatar: render::AvatarPlacement { enabled: true, pack: "default".into(), x: 0.5, y: 0.5, scale: 0.3 },
            layout: "single".into(),
            cam: Default::default(),
            follow: Vec::new(),
            title: String::new(),
            zoom_punch: false,
            music: String::new(),
            music_volume: 0.25,
            split_top: 0.4,
            shots: Vec::new(),
            cut_silence: false,
        };
        let x = fcp7_xml("t & co", &e, Path::new(r"D:\a b\video.mp4"), (1920, 1080), 60.0, (1080, 1920), Some(Path::new(r"D:\o\avatar_overlay.mov")));
        assert!(x.contains("<in>600</in><out>1500</out>"));
        assert!(x.contains("<duration>450</duration>"));
        assert!(x.contains("t &amp; co"));
        assert!(x.contains("file://localhost/D:/a%20b/video.mp4"));
        assert_eq!(x.matches("<track>").count(), 3);
        assert!(x.contains("<value>177.778</value>"));
    }
}
