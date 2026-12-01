//! Auto-follow for the 9:16 crop: find where the motion is (frame differences, no ML) and
//! turn it into a smooth crop path.

use crate::job::Job;
use crate::render::{self, ClipEdit};
use crate::signals::smooth;
use crate::{tools, Cancel, Progress};
use anyhow::{Context, Result};

const W: usize = 96;
const H: usize = 54;
const FPS: f64 = 4.0;

/// Horizontal centre of motion (0–1) per frame from W×H grayscale frames.
/// Frames with almost no motion keep the previous centre.
pub fn motion_centers(frames: &[u8], w: usize, h: usize) -> Vec<f64> {
    let n = frames.len() / (w * h);
    let mut out = Vec::with_capacity(n);
    let mut last = 0.5;
    for i in 0..n {
        if i > 0 {
            let (a, b) = (&frames[(i - 1) * w * h..i * w * h], &frames[i * w * h..(i + 1) * w * h]);
            let mut cols = vec![0f64; w];
            for (k, (x, y)) in a.iter().zip(b).enumerate() {
                let d = x.abs_diff(*y);
                if d > 12 {
                    cols[k % w] += d as f64;
                }
            }
            let total: f64 = cols.iter().sum();
            if total > (w * h) as f64 * 0.5 {
                last = cols.iter().enumerate().map(|(x, v)| (x as f64 + 0.5) * v).sum::<f64>() / total / w as f64;
            }
        }
        out.push(last);
    }
    out
}

/// Motion centres → crop_x keys [time, x] once per second, smoothed over ~3 s.
/// `window` is the crop width as a fraction of the source width.
pub fn path_from_centers(centers: &[f64], start: f64, window: f64) -> Vec<[f64; 2]> {
    let s = smooth(centers, (FPS * 1.5) as usize);
    s.iter()
        .enumerate()
        .step_by(FPS as usize)
        .map(|(i, c)| [start + i as f64 / FPS, ((c - window / 2.0) / (1.0 - window).max(1e-6)).clamp(0.0, 1.0)])
        .collect()
}

/// Compute the auto-follow path for a clip's current range and layout.
pub async fn follow_path(job: &Job, edit: &ClipEdit, cancel: &Cancel, on: Progress<'_>) -> Result<Vec<[f64; 2]>> {
    let video = job.video_path()?;
    let (sw, sh) = render::probe_size(&video, cancel).await?;
    let panel = if edit.is_split() { 1080.0 / (1920.0 * (1.0 - edit.split_top.clamp(0.2, 0.8))) } else { 9.0 / 16.0 };
    let window = (sh as f64 * panel / sw as f64).min(1.0);
    if window >= 0.99 {
        return Ok(Vec::new()); // nothing to follow: the crop is the full width
    }
    let dur = (edit.end - edit.start).max(0.5);
    let dir = ClipEdit::dir(job, edit.clip_id);
    std::fs::create_dir_all(&dir)?;
    let raw = dir.join("motion.gray");
    let args: Vec<String> = vec![
        "-ss".into(), format!("{:.3}", edit.start), "-t".into(), format!("{dur:.3}"), "-i".into(), video.to_string_lossy().into(),
        "-vf".into(), format!("fps={FPS},scale={W}:{H},format=gray"), "-an".into(), "-f".into(), "rawvideo".into(),
        raw.to_string_lossy().into(),
    ];
    tools::ffmpeg(&args, dur, "Finding the action", cancel, on).await?;
    let frames = std::fs::read(&raw).context("reading motion frames")?;
    let _ = std::fs::remove_file(&raw);
    Ok(path_from_centers(&motion_centers(&frames, W, H), edit.start, window))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follows_a_moving_block() {
        // A bright block moving from the left edge to the right edge over 40 frames.
        let mut frames = vec![0u8; W * H * 40];
        for f in 0..40 {
            let x0 = f * (W - 10) / 39;
            for y in 20..34 {
                for x in x0..x0 + 10 {
                    frames[f * W * H + y * W + x] = 255;
                }
            }
        }
        let c = motion_centers(&frames, W, H);
        assert!(c[2] < 0.2 && c[38] > 0.8, "{} {}", c[2], c[38]);
        let p = path_from_centers(&c, 100.0, 0.3);
        assert_eq!(p.len(), 10);
        assert_eq!(p[0][0], 100.0);
        assert!(p[0][1] < p[9][1]);
        assert!(p.iter().all(|k| (0.0..=1.0).contains(&k[1])));
    }
}
