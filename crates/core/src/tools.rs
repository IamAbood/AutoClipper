//! The single gateway for external tools: pinned versions, installation, and invocation.

use crate::{check_cancel, fetch, paths, Cancel, Cancelled, Progress};
use anyhow::{Context, Result};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    YtDlp,
    Ffmpeg,
    Ffprobe,
    TwitchDownloader,
    /// whisper.cpp's whisper-cli (prebuilt; CUDA build on NVIDIA machines, CPU build otherwise).
    Whisper,
    /// JavaScript runtime yt-dlp needs for full YouTube support.
    Deno,
}

impl Tool {
    pub fn exe_name(self) -> &'static str {
        match self {
            Tool::YtDlp => "yt-dlp.exe",
            Tool::Ffmpeg => "ffmpeg.exe",
            Tool::Ffprobe => "ffprobe.exe",
            Tool::TwitchDownloader => "TwitchDownloaderCLI.exe",
            Tool::Whisper => "whisper-cli.exe",
            Tool::Deno => "deno.exe",
        }
    }

    pub fn path(self) -> PathBuf {
        match self {
            Tool::Whisper => paths::bin_dir().join("whisper").join(self.exe_name()),
            _ => paths::bin_dir().join(self.exe_name()),
        }
    }
}

/// True when the NVIDIA driver's CUDA library is present.
pub fn has_nvidia() -> bool {
    let sys = std::env::var_os("SystemRoot").map(PathBuf::from).unwrap_or("C:\\Windows".into());
    sys.join("System32").join("nvcuda.dll").is_file()
}

#[derive(Clone, Copy, PartialEq)]
enum When {
    Always,
    Nvidia,
    NoNvidia,
}

/// One pinned download. `files` maps a path inside the zip (or "" for a bare exe)
/// to a file or folder name in bin\.
struct Pin {
    name: &'static str,
    url: &'static str,
    sha256: &'static str,
    files: &'static [(&'static str, &'static str)],
    when: When,
}

const PINS: &[Pin] = &[
    Pin {
        name: "yt-dlp 2026.11.23",
        url: "https://github.com/yt-dlp/yt-dlp/releases/download/2026.11.23/yt-dlp.exe",
        sha256: "622ed48023cac1daa52a3bf3a6ac38f03514de214b5f0fa069389fd0f6d17e5c",
        files: &[("", "yt-dlp.exe")],
        when: When::Always,
    },
    Pin {
        name: "deno 2.9.8",
        url: "https://github.com/denoland/deno/releases/download/v2.9.8/deno-x86_64-pc-windows-msvc.zip",
        sha256: "cba84b26e0df5ae7f74fc66b86a95b866872a86292ebd84fa1e959927edd93bf",
        files: &[("deno.exe", "deno.exe")],
        when: When::Always,
    },
    Pin {
        name: "whisper.cpp b5907 (CUDA)",
        url: "https://github.com/ggml-org/whisper.cpp/releases/download/b5907/whisper-bin-win-cuda-12.4.0-x64.zip",
        sha256: "34f872ce724ca1ff0a4afca481853e5ee74250f8cb22153e499f953562846039",
        files: &[("Release", "whisper")],
        when: When::Nvidia,
    },
    Pin {
        name: "whisper.cpp b5907 (CPU)",
        url: "https://github.com/ggml-org/whisper.cpp/releases/download/b5907/whisper-bin-x64.zip",
        sha256: "ecca07b277d943e9b9f4712856a144b857271a6b333104e511e1988e80db582b",
        files: &[("Release", "whisper")],
        when: When::NoNvidia,
    },
    Pin {
        name: "ffmpeg 9.1",
        url: "https://github.com/GyanD/codexffmpeg/releases/download/9.1/ffmpeg-9.1-essentials_build.zip",
        sha256: "b9bbbb3acece000cbeec994f856649354e52c773807841e78908374b24d658fd",
        files: &[
            ("ffmpeg-9.1-essentials_build/bin/ffmpeg.exe", "ffmpeg.exe"),
            ("ffmpeg-9.1-essentials_build/bin/ffprobe.exe", "ffprobe.exe"),
        ],
        when: When::Always,
    },
    Pin {
        name: "TwitchDownloaderCLI 1.56.5",
        url: "https://github.com/lay295/TwitchDownloader/releases/download/1.56.5/TwitchDownloaderCLI-1.56.5-Windows-x64.zip",
        sha256: "8b1b0695f2b1b6bf0d2535fab4b84032951cded8cf4078dfdf4d58e391c813a0",
        files: &[("TwitchDownloaderCLI.exe", "TwitchDownloaderCLI.exe")],
        when: When::Always,
    },
];

fn needed_pins() -> impl Iterator<Item = &'static Pin> {
    let nv = has_nvidia();
    PINS.iter().filter(move |p| match p.when {
        When::Always => true,
        When::Nvidia => nv,
        When::NoNvidia => !nv,
    })
}

/// A stamp file per pin records which archive hash is installed, so a changed pin re-downloads.
fn stamp_path(pin: &Pin) -> PathBuf {
    paths::bin_dir().join(format!("{}.sha256", pin.files[0].1))
}

fn is_installed(pin: &Pin) -> bool {
    let bin = paths::bin_dir();
    std::fs::read_to_string(stamp_path(pin)).is_ok_and(|s| s.trim() == pin.sha256)
        && pin.files.iter().all(|(_, exe)| bin.join(exe).exists())
}

pub fn all_installed() -> bool {
    needed_pins().all(is_installed)
}

/// Download, verify and install any missing/outdated tools into %APPDATA%\Clipper\bin.
pub async fn ensure_tools(cancel: &Cancel, on: Progress<'_>) -> Result<()> {
    let bin = paths::bin_dir();
    tokio::fs::create_dir_all(&bin).await?;
    for pin in needed_pins().filter(|p| !is_installed(p)) {
        let label = format!("Downloading {}", pin.name);
        let is_zip = pin.url.ends_with(".zip");
        let dl = bin.join(if is_zip { "_download.zip" } else { pin.files[0].1 });
        fetch::download_verified(pin.url, &dl, pin.sha256, &label, cancel, on).await?;
        if is_zip {
            on(&format!("Extracting {}", pin.name), f64::NAN);
            let tmp = bin.join("_extract");
            let _ = tokio::fs::remove_dir_all(&tmp).await;
            tokio::fs::create_dir_all(&tmp).await?;
            extract_zip(&dl, &tmp).await?;
            for (inner, exe) in pin.files {
                let target = bin.join(exe);
                if target.is_dir() {
                    tokio::fs::remove_dir_all(&target).await?;
                }
                tokio::fs::rename(tmp.join(inner), &target)
                    .await
                    .with_context(|| format!("installing {exe} from {}", pin.name))?;
            }
            let _ = tokio::fs::remove_dir_all(&tmp).await;
            let _ = tokio::fs::remove_file(&dl).await;
        }
        tokio::fs::write(stamp_path(pin), pin.sha256).await?;
    }
    Ok(())
}

/// Windows 10 1803+ ships bsdtar as tar.exe, which reads zip files.
async fn extract_zip(zip: &Path, into: &Path) -> Result<()> {
    let tar = PathBuf::from(std::env::var_os("SystemRoot").unwrap_or("C:\\Windows".into()))
        .join("System32")
        .join("tar.exe");
    let out = no_window(tokio::process::Command::new(&tar))
        .arg("-xf")
        .arg(zip)
        .arg("-C")
        .arg(into)
        .output()
        .await
        .with_context(|| format!("running {}", tar.display()))?;
    if !out.status.success() {
        return Err(ToolError {
            tool: "tar.exe".into(),
            status: out.status.to_string(),
            stderr: String::from_utf8_lossy(&out.stderr).into(),
        }
        .into());
    }
    Ok(())
}

/// A tool exited with a failure. `stderr` holds the (tail of the) tool's stderr for the error view.
#[derive(Debug, thiserror::Error)]
#[error("{tool} failed ({status}): {}", last_line(.stderr))]
pub struct ToolError {
    pub tool: String,
    pub status: String,
    pub stderr: String,
}

fn last_line(s: &str) -> &str {
    s.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("no error output")
}

fn no_window(mut cmd: tokio::process::Command) -> tokio::process::Command {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x0000_4000;
    let gentle = crate::settings::Settings::load().gentle;
    cmd.creation_flags(CREATE_NO_WINDOW | if gentle { BELOW_NORMAL_PRIORITY_CLASS } else { 0 });
    cmd
}

/// Which stream a line came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stream {
    Stdout,
    Stderr,
}

const STDERR_KEEP: usize = 64 * 1024;

/// Run a tool to completion. Every output line is passed to `on_line`; stdout is returned.
/// Killed promptly when `cancel` is set.
pub async fn run<I, S>(
    tool: Tool,
    args: I,
    cwd: Option<&Path>,
    cancel: &Cancel,
    on_line: impl FnMut(Stream, &str),
) -> Result<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    run_with_stdin(tool, args, cwd, None, cancel, on_line).await
}

/// Like [`run`], but byte buffers received on `stdin` are written to the tool's stdin
/// (closed when the sender side is dropped). Used to pipe rendered frames into ffmpeg.
pub async fn run_with_stdin<I, S>(
    tool: Tool,
    args: I,
    cwd: Option<&Path>,
    stdin: Option<tokio::sync::mpsc::Receiver<Vec<u8>>>,
    cancel: &Cancel,
    mut on_line: impl FnMut(Stream, &str),
) -> Result<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    check_cancel(cancel)?;
    let exe = tool.path();
    let mut cmd = no_window(tokio::process::Command::new(&exe));
    cmd.args(args)
        .stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("PYTHONUTF8", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .kill_on_drop(true);
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    tracing::debug!(?cmd, "running tool");
    let mut child = cmd
        .spawn()
        .with_context(|| format!("starting {} (is it installed? run setup)", exe.display()))?;

    if let (Some(mut frames), Some(mut pipe)) = (stdin, child.stdin.take()) {
        tokio::spawn(async move {
            use tokio::io::AsyncWriteExt;
            while let Some(buf) = frames.recv().await {
                if pipe.write_all(&buf).await.is_err() {
                    break;
                }
            }
            let _ = pipe.shutdown().await;
        });
    }
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    spawn_reader(child.stdout.take().unwrap(), Stream::Stdout, tx.clone());
    spawn_reader(child.stderr.take().unwrap(), Stream::Stderr, tx);

    let (mut stdout, mut stderr) = (String::new(), String::new());
    loop {
        tokio::select! {
            msg = rx.recv() => match msg {
                Some((stream, line)) => {
                    on_line(stream, &line);
                    let buf = if stream == Stream::Stdout { &mut stdout } else { &mut stderr };
                    buf.push_str(&line);
                    buf.push('\n');
                    if stderr.len() > STDERR_KEEP * 2 {
                        keep_tail(&mut stderr, STDERR_KEEP);
                    }
                }
                None => break,
            },
            _ = tokio::time::sleep(Duration::from_millis(200)) => {
                if check_cancel(cancel).is_err() {
                    let _ = child.kill().await;
                    return Err(Cancelled.into());
                }
            }
        }
    }
    let status = child.wait().await?;
    if !status.success() {
        keep_tail(&mut stderr, STDERR_KEEP);
        return Err(ToolError { tool: tool.exe_name().into(), status: status.to_string(), stderr }.into());
    }
    Ok(stdout)
}

/// Run ffmpeg with machine-readable progress. `duration` (seconds of output) scales the fraction.
pub async fn ffmpeg<I, S>(args: I, duration: f64, label: &str, cancel: &Cancel, on: Progress<'_>) -> Result<()>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    ffmpeg_in(args, None, None, duration, label, cancel, on).await
}

/// [`ffmpeg`] with a working directory and optional stdin feed.
pub async fn ffmpeg_in<I, S>(
    args: I,
    cwd: Option<&Path>,
    stdin: Option<tokio::sync::mpsc::Receiver<Vec<u8>>>,
    duration: f64,
    label: &str,
    cancel: &Cancel,
    on: Progress<'_>,
) -> Result<()>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let mut all: Vec<std::ffi::OsString> =
        ["-hide_banner", "-nostats", "-loglevel", "error", "-progress", "pipe:1", "-y"].map(Into::into).into();
    all.extend(args.into_iter().map(|a| a.as_ref().to_owned()));
    run_with_stdin(Tool::Ffmpeg, all, cwd, stdin, cancel, |stream, line| {
        if stream == Stream::Stdout {
            if let Some(us) = line.strip_prefix("out_time_us=").and_then(|v| v.parse::<f64>().ok()) {
                let frac = if duration > 0.0 { (us / 1e6 / duration).clamp(0.0, 1.0) } else { f64::NAN };
                on(label, frac);
            }
        }
    })
    .await?;
    Ok(())
}

fn keep_tail(s: &mut String, keep: usize) {
    if s.len() > keep {
        let cut = (s.len() - keep..s.len()).find(|&i| s.is_char_boundary(i)).unwrap_or(s.len());
        s.drain(..cut);
    }
}

#[test]
fn keep_tail_respects_char_boundaries() {
    let mut s = "والله".repeat(10);
    keep_tail(&mut s, 7);
    assert!(s.len() <= 7 && "والله".repeat(10).ends_with(&s));
}

fn spawn_reader(
    r: impl AsyncRead + Unpin + Send + 'static,
    stream: Stream,
    tx: tokio::sync::mpsc::UnboundedSender<(Stream, String)>,
) {
    tokio::spawn(async move {
        let mut r = BufReader::new(r);
        let mut line = Vec::new();
        // Split on \n and \r so carriage-return progress bars arrive as separate lines.
        loop {
            let chunk = match r.fill_buf().await {
                Ok(c) if !c.is_empty() => c,
                _ => break,
            };
            let len = chunk.len();
            for &b in chunk {
                if b == b'\n' || b == b'\r' {
                    if !line.is_empty() {
                        let _ = tx.send((stream, String::from_utf8_lossy(&line).into_owned()));
                        line.clear();
                    }
                } else {
                    line.push(b);
                }
            }
            r.consume(len);
        }
        if !line.is_empty() {
            let _ = tx.send((stream, String::from_utf8_lossy(&line).into_owned()));
        }
    });
}
