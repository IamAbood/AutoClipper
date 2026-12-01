//! Thin CLI over clipper-core for testing each pipeline stage.

use anyhow::{bail, Result};
use clipper_core::job::Job;
use clipper_core::settings::Settings;
use clipper_core::{analyze, export, job, models, render, tools, transcribe, Cancel};
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

const USAGE: &str = "usage:
  clipper setup [--model NAME]                    download tools (and a Whisper model)
  clipper download <url | video file>             new job from a link (video + chat + heatmap) or a local file
  clipper latest <channel url>                    newest videos (what channel watching sees)
  clipper jobs                                    list jobs
  clipper transcribe <job> [--model M] [--lang auto|en|ar]
  clipper analyze <job> [--count N]               score moments -> candidates.json
  clipper render <job> <clip> [--aspect 9:16|16:9] [--quality proxy|full]
  clipper export <job> <clip> <folder> [--formats mp4,srt,clipproj,fcpxml,capcut,thumbnail]
  clipper compile <job> <clip,clip,...> <out.mp4>
  clipper caption-test <out.png>                  render an Arabic+Latin caption sample

Data folder: %CLIPPER_HOME% if set, else %APPDATA%\\Clipper";

/// Prints one updating progress line per stage.
fn progress(stage: &str, frac: f64) {
    if frac.is_nan() {
        print!("\r{stage}...                    ");
    } else {
        print!("\r{stage}: {:5.1}%   ", frac * 100.0);
    }
    let _ = std::io::stdout().flush();
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt().with_writer(std::io::stderr).init();
    let cancel: Cancel = Arc::new(AtomicBool::new(false));
    let c = cancel.clone();
    tokio::spawn(async move {
        let _ = tokio::signal::ctrl_c().await;
        c.store(true, Ordering::Relaxed);
    });
    if let Err(e) = run(&cancel).await {
        eprintln!("\nerror: {e:#}");
        if let Some(t) = e.downcast_ref::<tools::ToolError>() {
            eprintln!("--- {} stderr ---\n{}", t.tool, t.stderr);
        }
        std::process::exit(1);
    }
}

/// Positional args plus `--flag value` pairs.
struct Args {
    pos: Vec<String>,
    flags: Vec<(String, String)>,
}

impl Args {
    fn parse() -> Args {
        let mut pos = Vec::new();
        let mut flags = Vec::new();
        let mut it = std::env::args().skip(1);
        while let Some(a) = it.next() {
            if let Some(name) = a.strip_prefix("--") {
                flags.push((name.to_string(), it.next().unwrap_or_default()));
            } else {
                pos.push(a);
            }
        }
        Args { pos, flags }
    }

    fn flag(&self, name: &str) -> Option<&str> {
        self.flags.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
    }
}

async fn run(cancel: &Cancel) -> Result<()> {
    let a = Args::parse();
    let pos: Vec<&str> = a.pos.iter().map(String::as_str).collect();
    match pos.as_slice() {
        ["setup"] => {
            tools::ensure_tools(cancel, &progress).await?;
            println!("\ntools ready in {}", clipper_core::paths::bin_dir().display());
            if let Some(name) = a.flag("model") {
                let path = models::ensure_model(name, cancel, &progress).await?;
                println!("\nmodel ready: {}", path.display());
            }
        }
        ["download", url] => {
            tools::ensure_tools(cancel, &progress).await?;
            let file = std::path::Path::new(url);
            let j = if file.is_file() {
                job::import_local(file, cancel, &progress).await?
            } else {
                progress("Fetching video info", f64::NAN);
                let info = job::probe(url, cancel).await?;
                println!("\rTitle:    {}", job::title_of(&info));
                println!("Duration: {:.0}s", job::duration_of(&info));
                job::download(url, info, cancel, &progress).await?
            };
            println!("\njob:      {}", j.id);
            println!("folder:   {}", j.dir().display());
            println!("video:    {}", j.video.as_deref().unwrap_or("-"));
            println!("chat:     {}", j.chat.as_ref().map_or("none", |c| c.format.as_str()));
            println!("heatmap:  {}", if j.heatmap.is_some() { "yes" } else { "none" });
        }
        ["jobs"] => {
            for j in Job::list() {
                println!("{}  {:>6.0}s  {}", j.id, j.duration, j.title);
            }
        }
        ["transcribe", id] => {
            let j = Job::load(id)?;
            let s = Settings::load();
            let model = a.flag("model").unwrap_or(&s.whisper_model);
            let lang = a.flag("lang").unwrap_or(&s.language);
            tools::ensure_tools(cancel, &progress).await?;
            let t = transcribe::transcribe(&j, model, lang, cancel, &progress).await?;
            let words = t.words().count();
            println!("\n{} sentences, {words} words -> {}", t.segments.len(), j.dir().join("transcript.json").display());
            for s in t.segments.iter().take(5) {
                println!("  [{:7.2}-{:7.2}] {}", s.start, s.end, s.text);
            }
        }
        ["analyze", id] => {
            let j = Job::load(id)?;
            let s = Settings::load();
            let count = a.flag("count").map_or(Ok(s.clip_count), str::parse)?;
            tools::ensure_tools(cancel, &progress).await?;
            let c = analyze::analyze(&j, &s, count, cancel, &progress).await?;
            println!("\rsignals: {}   baseline {:.2}", c.signals_used.join(", "), c.baseline);
            for (name, why) in &c.missing {
                println!("  skipped {name}: {why}");
            }
            for k in &c.candidates {
                let cl = &k.clip;
                println!(
                    "\n#{}  {:.1}s-{:.1}s  ({:.1}s)  peak @{}s  score {:.2}",
                    k.id, cl.start, cl.end, cl.end - cl.start, cl.peak, k.score
                );
                for p in &k.breakdown {
                    println!("    {:<12} w={:.1}  peak z={:+.2}  mean z={:+.2}  -> {:.2}", p.name, p.weight, p.at_peak, p.mean, p.contribution);
                }
                println!("    start: {}\n    end:   {}", cl.start_reason, cl.end_reason);
                if !k.text.is_empty() {
                    println!("    \"{}\"", k.text.chars().take(120).collect::<String>());
                }
            }
            println!("\n-> {}", j.dir().join("candidates.json").display());
        }
        ["render", id, clip] => {
            let j = Job::load(id)?;
            let s = Settings::load();
            tools::ensure_tools(cancel, &progress).await?;
            let mut edit = render::ClipEdit::load_or_create(&j, clip.parse()?, &s)?;
            if let Some(aspect) = a.flag("aspect") {
                edit.aspect = aspect.into();
            }
            edit.save(&j)?;
            let proxy = a.flag("quality") == Some("proxy");
            let q = if proxy { render::Quality::Proxy } else { render::Quality::Full };
            let out = render::ClipEdit::dir(&j, edit.clip_id).join(if proxy { "preview.mp4" } else { "render.mp4" });
            let t = transcribe::Transcript::load(&j).ok();
            let burn = render::Burn { captions: true, avatar: true };
            render::render(&j, &edit, t.as_ref(), &s, q, burn, &out, cancel, &progress).await?;
            println!("\n-> {}", out.display());
        }
        ["export", id, clip, out_dir] => {
            let j = Job::load(id)?;
            let s = Settings::load();
            tools::ensure_tools(cancel, &progress).await?;
            let edit = render::ClipEdit::load_or_create(&j, clip.parse()?, &s)?;
            let all = a.flag("formats").unwrap_or("mp4,srt,clipproj,fcpxml,capcut");
            let has = |f: &str| all.split(',').any(|x| x.trim() == f);
            let f = export::Formats { mp4: has("mp4"), srt: has("srt"), clipproj: has("clipproj"), fcpxml: has("fcpxml"), capcut: has("capcut"), thumbnail: has("thumbnail") };
            for p in export::export_clip(&j, &edit, &s, std::path::Path::new(out_dir), f, cancel, &progress).await? {
                println!("\n-> {}", p.display());
            }
        }
        ["compile", id, clips, out] => {
            let j = Job::load(id)?;
            let s = Settings::load();
            tools::ensure_tools(cancel, &progress).await?;
            let edits = clips.split(',').map(|c| render::ClipEdit::load_or_create(&j, c.trim().parse()?, &s)).collect::<Result<Vec<_>>>()?;
            export::compilation(&j, &edits, &s, std::path::Path::new(out), cancel, &progress).await?;
            println!("
-> {out}");
        }
        ["latest", url] => {
            tools::ensure_tools(cancel, &progress).await?;
            for (id, link) in job::latest_videos(url, cancel).await? {
                println!("{id}  {link}");
            }
        }
        ["caption-test", out] => {
            tools::ensure_tools(cancel, &progress).await?;
            let w = |a: f64, b: f64, t: &str| transcribe::Word { start: a, end: b, text: t.into() };
            let words = [w(0.0, 0.6, "والله"), w(0.6, 1.2, "هذا"), w(1.2, 1.8, "مستحيل"), w(1.8, 2.4, "bro!")];
            let mut style = Settings::load().caption;
            style.words_per_line = 4;
            render::caption_sample(&words, &style, std::path::Path::new(out), cancel).await?;
            println!("-> {out}");
        }
        _ => bail!("{USAGE}"),
    }
    Ok(())
}
