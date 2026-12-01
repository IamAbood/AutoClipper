//! Thin CLI over clipper-core for testing each pipeline stage.

use anyhow::{bail, Result};
use clipper_core::{job, models, tools, Cancel};
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

const USAGE: &str = "usage:
  clipper setup [--model NAME]   download tools (and a Whisper model)
  clipper download <url>         download a video + chat + heatmap into a new job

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

async fn run(cancel: &Cancel) -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["setup", rest @ ..] => {
            tools::ensure_tools(cancel, &progress).await?;
            println!("\ntools ready in {}", clipper_core::paths::bin_dir().display());
            if let ["--model", name] = rest {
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
        _ => bail!("{USAGE}"),
    }
    Ok(())
}
