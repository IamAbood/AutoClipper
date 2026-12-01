//! 16 kHz mono PCM extraction (cached) and a loudness envelope for signals/avatar.

use crate::job::Job;
use crate::{tools, Cancel, Progress};
use anyhow::{bail, Context, Result};
use std::io::Read;
use std::path::{Path, PathBuf};

pub const SAMPLE_RATE: u32 = 16_000;
/// Envelope frames per second (10 ms windows).
pub const ENV_RATE: usize = 100;

/// jobs\<id>\audio.wav, extracted once and reused.
pub async fn ensure_audio(job: &Job, cancel: &Cancel, on: Progress<'_>) -> Result<PathBuf> {
    let out = job.dir().join("audio.wav");
    if out.is_file() {
        return Ok(out);
    }
    let part = job.dir().join("audio.part.wav");
    let video = job.video_path()?;
    tools::ffmpeg(
        ["-i".as_ref(), video.as_os_str(), "-vn".as_ref(), "-ac".as_ref(), "1".as_ref(), "-ar".as_ref(),
         "16000".as_ref(), "-c:a".as_ref(), "pcm_s16le".as_ref(), part.as_os_str()],
        job.duration,
        "Extracting audio",
        cancel,
        on,
    )
    .await?;
    std::fs::rename(&part, &out)?;
    Ok(out)
}

/// Locate the PCM data chunk of a 16-bit mono WAV. Returns (data offset, data length in bytes).
fn wav_data(path: &Path) -> Result<(u64, u64)> {
    let mut f = std::fs::File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut hdr = [0u8; 12];
    f.read_exact(&mut hdr)?;
    if &hdr[0..4] != b"RIFF" || &hdr[8..12] != b"WAVE" {
        bail!("{} is not a WAV file", path.display());
    }
    let mut pos = 12u64;
    loop {
        let mut ch = [0u8; 8];
        f.read_exact(&mut ch).context("WAV has no data chunk")?;
        let size = u32::from_le_bytes(ch[4..8].try_into().unwrap()) as u64;
        pos += 8;
        if &ch[0..4] == b"data" {
            // ffmpeg may write 0xFFFFFFFF for unknown size on very long files; use the real file length.
            let real = std::fs::metadata(path)?.len() - pos;
            return Ok((pos, if size == u32::MAX as u64 || size > real { real } else { size }));
        }
        std::io::copy(&mut (&mut f).take(size + (size & 1)), &mut std::io::sink())?;
        pos += size + (size & 1);
    }
}

pub fn wav_duration(path: &Path) -> Result<f64> {
    let (_, len) = wav_data(path)?;
    Ok(len as f64 / 2.0 / SAMPLE_RATE as f64)
}

/// RMS loudness per 10 ms window, in dBFS (floored at -90), streamed so multi-hour audio stays small.
pub fn envelope(wav: &Path) -> Result<Vec<f32>> {
    let (off, len) = wav_data(wav)?;
    let mut f = std::io::BufReader::new(std::fs::File::open(wav)?);
    std::io::copy(&mut (&mut f).take(off), &mut std::io::sink())?;
    let win = SAMPLE_RATE as usize / ENV_RATE;
    let mut f = f.take(len);
    let mut buf = vec![0u8; win * 2];
    let mut out = Vec::with_capacity(len as usize / (win * 2) + 1);
    loop {
        let mut n = 0;
        while n < buf.len() {
            match f.read(&mut buf[n..])? {
                0 => break,
                k => n += k,
            }
        }
        if n < 2 {
            break;
        }
        let samples = n / 2;
        let sum: f64 = buf[..samples * 2]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| {
                let s = i16::from_le_bytes(*b) as f64 / 32768.0;
                s * s
            })
            .sum();
        let rms = (sum / samples as f64).sqrt();
        out.push((20.0 * rms.max(1e-10).log10()).max(-90.0) as f32);
        if n < buf.len() {
            break;
        }
    }
    Ok(out)
}

/// Cached envelope at jobs\<id>\envelope.f32 (little-endian f32, ENV_RATE per second).
pub fn ensure_envelope(job: &Job) -> Result<Vec<f32>> {
    let path = job.dir().join("envelope.f32");
    if let Ok(bytes) = std::fs::read(&path) {
        return Ok(bytes.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect());
    }
    let env = envelope(&job.dir().join("audio.wav"))?;
    let bytes: Vec<u8> = env.iter().flat_map(|v| v.to_le_bytes()).collect();
    std::fs::write(&path, bytes)?;
    Ok(env)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn envelope_of_synthetic_wav() {
        let dir = std::env::temp_dir().join("clipper-test-env");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.wav");
        // 1 s silence then 1 s full-scale square wave.
        let mut pcm = vec![0i16; 16_000];
        pcm.extend((0..16_000).map(|i| if i % 2 == 0 { i16::MAX } else { -i16::MAX }));
        let data: Vec<u8> = pcm.iter().flat_map(|s| s.to_le_bytes()).collect();
        let mut wav = Vec::new();
        wav.extend(b"RIFF");
        wav.extend((36 + data.len() as u32).to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(16u32.to_le_bytes());
        wav.extend(1u16.to_le_bytes());
        wav.extend(1u16.to_le_bytes());
        wav.extend(16_000u32.to_le_bytes());
        wav.extend(32_000u32.to_le_bytes());
        wav.extend(2u16.to_le_bytes());
        wav.extend(16u16.to_le_bytes());
        wav.extend(b"data");
        wav.extend((data.len() as u32).to_le_bytes());
        wav.extend(&data);
        std::fs::write(&path, wav).unwrap();

        assert!((wav_duration(&path).unwrap() - 2.0).abs() < 1e-9);
        let env = envelope(&path).unwrap();
        assert_eq!(env.len(), 200);
        assert_eq!(env[50], -90.0);
        assert!(env[150] > -0.1);
    }
}
