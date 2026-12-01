//! PNGtuber character packs + rule-based animation from the audio envelope.

use crate::audio::ENV_RATE;
use crate::paths;
use crate::settings::AvatarSettings;
use anyhow::{bail, Context, Result};
use image::{imageops, Rgba, RgbaImage};
use serde::Deserialize;
use std::path::{Path, PathBuf};

pub const FRAMES: [&str; 5] = ["idle_closed", "idle_open", "blink_closed", "blink_open", "scream"];

pub fn characters_dir() -> PathBuf {
    paths::app_dir().join("characters")
}

#[derive(Deserialize)]
struct Manifest {
    #[serde(default)]
    name: String,
    #[serde(default)]
    frames: std::collections::HashMap<String, String>,
}

/// Loaded pack: one image per frame name (missing optional frames fall back).
pub struct Pack {
    pub name: String,
    imgs: [RgbaImage; 5],
}

impl Pack {
    /// Load `characters\<name>\manifest.toml`. Only idle_closed is required:
    /// idle_open→idle_closed, blink_closed→idle_closed, blink_open→idle_open, scream→idle_open.
    pub fn load(name: &str) -> Result<Pack> {
        ensure_default_pack()?;
        let dir = characters_dir().join(name);
        let m: Manifest = toml::from_str(
            &std::fs::read_to_string(dir.join("manifest.toml"))
                .with_context(|| format!("character pack '{name}' has no manifest.toml"))?,
        )?;
        let load = |frame: &str| -> Result<Option<RgbaImage>> {
            let file = m.frames.get(frame).cloned().unwrap_or_else(|| format!("{frame}.png"));
            let p = dir.join(file);
            if !p.is_file() {
                return Ok(None);
            }
            Ok(Some(image::open(&p).with_context(|| format!("loading {}", p.display()))?.to_rgba8()))
        };
        let Some(idle_closed) = load("idle_closed")? else { bail!("character pack '{name}' needs idle_closed.png") };
        let idle_open = load("idle_open")?.unwrap_or_else(|| idle_closed.clone());
        let blink_closed = load("blink_closed")?.unwrap_or_else(|| idle_closed.clone());
        let blink_open = load("blink_open")?.unwrap_or_else(|| idle_open.clone());
        let scream = load("scream")?.unwrap_or_else(|| idle_open.clone());
        Ok(Pack {
            name: if m.name.is_empty() { name.into() } else { m.name },
            imgs: [idle_closed, idle_open, blink_closed, blink_open, scream],
        })
    }

    /// Resize every frame to `height` px (keeping aspect).
    pub fn scaled(&self, height: u32) -> [RgbaImage; 5] {
        self.imgs.clone().map(|img| {
            let w = (img.width() as f64 * height as f64 / img.height() as f64).round().max(1.0) as u32;
            imageops::resize(&img, w, height.max(1), imageops::FilterType::Triangle)
        })
    }
}

/// Installed packs (folder names).
pub fn list_packs() -> Vec<String> {
    let _ = ensure_default_pack();
    let mut v: Vec<String> = std::fs::read_dir(characters_dir())
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().join("manifest.toml").is_file())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}

/// Copy a pack folder (must contain manifest.toml + idle_closed) into characters\.
pub fn import_pack(src: &Path) -> Result<String> {
    if !src.join("manifest.toml").is_file() {
        bail!("{} has no manifest.toml", src.display());
    }
    let name = src.file_name().context("bad folder")?.to_string_lossy().into_owned();
    let dst = characters_dir().join(&name);
    std::fs::create_dir_all(&dst)?;
    for e in std::fs::read_dir(src)?.flatten() {
        if e.path().is_file() {
            std::fs::copy(e.path(), dst.join(e.file_name()))?;
        }
    }
    Pack::load(&name)?; // validate
    Ok(name)
}

/// Draw the built-in placeholder character on first use.
pub fn ensure_default_pack() -> Result<()> {
    let dir = characters_dir().join("default");
    if dir.join("manifest.toml").is_file() {
        return Ok(());
    }
    std::fs::create_dir_all(&dir)?;
    for f in FRAMES {
        draw_default(f.contains("blink"), f.contains("open"), f == "scream").save(dir.join(format!("{f}.png")))?;
    }
    std::fs::write(dir.join("manifest.toml"), "name = \"Default Blob\"\n")?;
    Ok(())
}

fn ellipse(img: &mut RgbaImage, cx: f64, cy: f64, rx: f64, ry: f64, c: [u8; 4]) {
    for y in (cy - ry).max(0.0) as u32..((cy + ry).ceil() as u32).min(img.height()) {
        for x in (cx - rx).max(0.0) as u32..((cx + rx).ceil() as u32).min(img.width()) {
            let (dx, dy) = ((x as f64 + 0.5 - cx) / rx, (y as f64 + 0.5 - cy) / ry);
            if dx * dx + dy * dy <= 1.0 {
                img.put_pixel(x, y, Rgba(c));
            }
        }
    }
}

fn draw_default(blink: bool, open: bool, scream: bool) -> RgbaImage {
    let mut img = RgbaImage::new(512, 512);
    let (ink, white) = ([25, 25, 35, 255], [255, 255, 255, 255]);
    ellipse(&mut img, 256.0, 290.0, 214.0, 204.0, ink); // outline
    ellipse(&mut img, 256.0, 290.0, 200.0, 190.0, if scream { [255, 110, 90, 255] } else { [120, 200, 255, 255] });
    for ex in [180.0, 332.0] {
        if blink {
            ellipse(&mut img, ex, 240.0, 34.0, 6.0, ink);
        } else {
            ellipse(&mut img, ex, 240.0, 34.0, 40.0, white);
            ellipse(&mut img, ex + 6.0, 246.0, 16.0, 18.0, ink);
        }
    }
    match (scream, open) {
        (true, _) => ellipse(&mut img, 256.0, 365.0, 70.0, 62.0, ink),
        (_, true) => ellipse(&mut img, 256.0, 360.0, 48.0, 34.0, ink),
        _ => ellipse(&mut img, 256.0, 352.0, 50.0, 7.0, ink),
    }
    img
}

/// Which frame to show, per output video frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pose {
    pub frame: usize,
    pub dx: f64,
    pub dy: f64,
}

/// Small deterministic PRNG (xorshift64*), so renders are reproducible.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> f64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// Animate a clip: `env` is the job's 10 ms dB envelope, [start, end) the clip, `fps` output rate.
/// `bounce_px` is the max bounce in output pixels.
pub fn animate(env: &[f32], start: f64, end: f64, fps: f64, a: &AvatarSettings, bounce_px: f64, seed: u64) -> Vec<Pose> {
    let at = |t: f64| env.get((t * ENV_RATE as f64) as usize).copied().unwrap_or(-90.0) as f64;
    let n = ((end - start) * fps).round().max(0.0) as usize;
    // Noise floor = 10th percentile of the clip's loudness.
    let mut lv: Vec<f64> = (0..n).map(|i| at(start + i as f64 / fps)).collect();
    let mut sorted = lv.clone();
    sorted.sort_by(f64::total_cmp);
    let floor = sorted.get(sorted.len() / 10).copied().unwrap_or(-90.0);
    for v in &mut lv {
        *v -= floor;
    }
    let mut rng = Rng(seed | 1);
    let mut next_blink = 2.0 + rng.next() * 4.0;
    let mut open = false;
    let mut avg = 0.0;
    (0..n)
        .map(|i| {
            let t = i as f64 / fps;
            let level = lv[i];
            // Hysteresis: open above open_db, close below close_db.
            if level > a.open_db {
                open = true;
            } else if level < a.close_db {
                open = false;
            }
            let blink = t >= next_blink && t < next_blink + 0.15;
            if t >= next_blink + 0.15 {
                next_blink += 2.0 + rng.next() * 4.0;
            }
            let scream = level > a.scream_db;
            // Bounce follows how far loudness jumps above its ~0.5 s running average.
            avg += (level - avg) * (1.0 / (0.5 * fps)).min(1.0);
            let jump = ((level - avg) / 12.0).clamp(0.0, 1.0);
            let shake = if scream { (rng.next() - 0.5) * bounce_px * 0.5 } else { 0.0 };
            let frame = match (scream, blink, open) {
                (true, _, _) => 4,
                (_, true, true) => 3,
                (_, true, false) => 2,
                (_, false, true) => 1,
                _ => 0,
            };
            Pose { frame, dx: shake, dy: -bounce_px * jump }
        })
        .collect()
}

/// Paint one overlay frame (transparent canvas with `margin` px of room for bounce/shake).
pub fn paint(frames: &[RgbaImage; 5], pose: Pose, canvas_w: u32, canvas_h: u32, margin: u32, buf: &mut Vec<u8>) {
    let mut canvas = RgbaImage::new(canvas_w, canvas_h);
    let img = &frames[pose.frame];
    let x = margin as i64 + (canvas_w as i64 - 2 * margin as i64 - img.width() as i64) / 2 + pose.dx.round() as i64;
    let y = margin as i64 + pose.dy.round() as i64;
    imageops::overlay(&mut canvas, img, x, y);
    buf.clear();
    buf.extend_from_slice(canvas.as_raw());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mouth_hysteresis_scream_and_reproducible_blinks() {
        // 10 ms envelope: 2 s quiet (-60), 2 s talking (-40), 1 s scream (-20), 1 s flicker around the close threshold.
        let mut env = vec![-60.0f32; 200];
        env.extend(vec![-40.0f32; 200]);
        env.extend(vec![-20.0f32; 100]);
        env.extend((0..100).map(|i| if i % 2 == 0 { -50.0 } else { -49.0 })); // 10-11 dB: between close and open
        let a = AvatarSettings::default();
        let p = animate(&env, 0.0, 6.0, 30.0, &a, 20.0, 7);
        assert_eq!(p.len(), 180);
        assert!(p[30].frame == 0 || p[30].frame == 2, "quiet = closed");
        assert!(p[90].frame == 1 || p[90].frame == 3, "talking = open");
        assert_eq!(p[135].frame, 4, "scream");
        // In the flicker zone the mouth keeps its previous state (open) instead of flickering.
        assert!(p[160..].iter().all(|x| x.frame != 0 && x.frame != 2) || p[160..].iter().all(|x| x.frame == 0 || x.frame == 2));
        assert_eq!(p, animate(&env, 0.0, 6.0, 30.0, &a, 20.0, 7), "same seed, same render");
        assert!(p.iter().any(|x| x.frame == 2 || x.frame == 3), "blinks within 6 s");
        assert!(p[60].dy < 0.0, "bounce on loudness jump");
    }
}
