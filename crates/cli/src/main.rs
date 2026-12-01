//! Thin CLI over clipper-core for testing each pipeline stage.

use anyhow::{bail, Result};
use clipper_core::job::Job;
use clipper_core::{job, models, tools, transcribe, Cancel};
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

const USAGE: &str = "usage:
  clipper setup [--model NAME]                    download tools (and a Whisper model)
  clipper download <url>                          download video + chat + heatmap into a new job
  clipper jobs                                    list jobs
  clipper transcribe <job> [--model M] [--lang auto|en|ar]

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
            progress("Fetching video info", f64::NAN);
            let info = job::probe(url, cancel).await?;
            println!("\rTitle:    {}", job::title_of(&info));
            println!("Duration: {:.0}s", job::duration_of(&info));
            let j = job::download(url, info, cancel, &progress).await?;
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
            let model = a.flag("model").unwrap_or(models::DEFAULT_MODEL);
            let lang = a.flag("lang").unwrap_or("auto");
            tools::ensure_tools(cancel, &progress).await?;
            let t = transcribe::transcribe(&j, model, lang, cancel, &progress).await?;
            let words = t.words().count();
            println!("\n{} sentences, {words} words -> {}", t.segments.len(), j.dir().join("transcript.json").display());
            for s in t.segments.iter().take(5) {
                println!("  [{:7.2}-{:7.2}] {}", s.start, s.end, s.text);
            }
        }
        _ => bail!("{USAGE}"),
    }
    Ok(())
}
