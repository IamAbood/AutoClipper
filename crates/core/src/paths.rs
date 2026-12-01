use crate::{check_cancel, Cancel, Progress};
use anyhow::{bail, Result};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Where settings.toml lives: `CLIPPER_HOME` if set, else %APPDATA%\Clipper.
/// Only settings.toml is kept here once a data folder is chosen.
pub fn config_dir() -> PathBuf {
    if let Some(home) = std::env::var_os("CLIPPER_HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(home);
    }
    let base = std::env::var_os("APPDATA").expect("APPDATA is not set (Clipper is Windows-only)");
    PathBuf::from(base).join("Clipper")
}

/// Data root for tools, models, jobs, logs: the `data_dir` setting if set, else the config folder.
/// Read once per process; changing it takes effect on restart.
pub fn app_dir() -> PathBuf {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let s = crate::settings::Settings::load();
        if s.data_dir.trim().is_empty() {
            config_dir()
        } else {
            PathBuf::from(s.data_dir.trim())
        }
    })
    .clone()
}

/// True once the user picked a data folder (or CLIPPER_HOME is set, e.g. for development).
pub fn data_dir_chosen() -> bool {
    std::env::var_os("CLIPPER_HOME").is_some_and(|v| !v.is_empty())
        || !crate::settings::Settings::load().data_dir.trim().is_empty()
}

/// Suggest a data folder off the system drive: the first existing drive D: … Z:, else the user profile.
pub fn suggest_data_dir() -> PathBuf {
    for d in b'D'..=b'Z' {
        let root = PathBuf::from(format!("{}:\\", d as char));
        if root.is_dir() {
            return root.join("Clipper");
        }
    }
    std::env::var_os("USERPROFILE").map_or_else(|| PathBuf::from("C:\\Clipper"), |p| PathBuf::from(p).join("Clipper"))
}

pub fn bin_dir() -> PathBuf {
    app_dir().join("bin")
}

pub fn models_dir() -> PathBuf {
    app_dir().join("models")
}

pub fn jobs_dir() -> PathBuf {
    app_dir().join("jobs")
}

pub fn log_path() -> PathBuf {
    app_dir().join("clipper.log")
}

/// Never moved: settings stay in the config folder; the webview cache and log are in use while running.
const STAYS: [&str; 3] = ["settings.toml", "webview", "clipper.log"];

/// Bytes of Clipper data stranded in the config folder (AppData) after a data folder was chosen.
pub fn leftover_bytes() -> u64 {
    let (cfg, data) = (config_dir(), app_dir());
    if cfg == data {
        return 0;
    }
    let mut files = Vec::new();
    for e in std::fs::read_dir(&cfg).into_iter().flatten().flatten() {
        if !STAYS.contains(&e.file_name().to_string_lossy().as_ref()) {
            let _ = walk(&e.path(), &mut files);
        }
    }
    files.iter().filter_map(|p| std::fs::metadata(p).ok()).map(|m| m.len()).sum()
}

fn walk(p: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    if p.is_dir() {
        for e in std::fs::read_dir(p)? {
            walk(&e?.path(), out)?;
        }
    } else {
        out.push(p.to_path_buf());
    }
    Ok(())
}

/// Move the data folder's contents from `from` to `to` (rename on the same drive, copy+delete across
/// drives). Files already at the destination with the same size are kept and the source copy dropped.
pub fn move_data(from: &Path, to: &Path, cancel: &Cancel, on: Progress<'_>) -> Result<()> {
    std::fs::create_dir_all(to)?;
    if !from.is_dir() {
        return Ok(());
    }
    let (f, t) = (from.canonicalize()?, to.canonicalize()?);
    if f == t {
        return Ok(());
    }
    if t.starts_with(&f) {
        bail!("the new data folder can't be inside the current one ({})", from.display());
    }
    let mut files = Vec::new();
    let mut tops = Vec::new();
    for e in std::fs::read_dir(from)? {
        let e = e?;
        if STAYS.contains(&e.file_name().to_string_lossy().as_ref()) {
            continue;
        }
        tops.push(e.path());
        walk(&e.path(), &mut files)?;
    }
    let total: u64 = files.iter().filter_map(|p| std::fs::metadata(p).ok()).map(|m| m.len()).sum::<u64>().max(1);
    let mut done = 0u64;
    for src in files {
        check_cancel(cancel)?;
        let dst = to.join(src.strip_prefix(from)?);
        if let Some(dir) = dst.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let len = std::fs::metadata(&src)?.len();
        let same = std::fs::metadata(&dst).is_ok_and(|m| m.len() == len);
        if !same && std::fs::rename(&src, &dst).is_err() {
            std::fs::copy(&src, &dst)?;
        }
        if src.exists() {
            std::fs::remove_file(&src)?;
        }
        done += len;
        on("Moving files", done as f64 / total as f64);
    }
    for p in tops {
        if p.is_dir() {
            std::fs::remove_dir_all(&p)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;

    #[test]
    fn moves_everything_but_settings() {
        let base = std::env::temp_dir().join("clipper-move-test");
        let _ = std::fs::remove_dir_all(&base);
        let (a, b) = (base.join("old"), base.join("new يا"));
        std::fs::create_dir_all(a.join("jobs/1")).unwrap();
        std::fs::write(a.join("settings.toml"), "x").unwrap();
        std::fs::write(a.join("jobs/1/video.mp4"), "video").unwrap();
        std::fs::create_dir_all(b.join("jobs/1")).unwrap();
        std::fs::write(b.join("jobs/1/video.mp4"), "VIDEO").unwrap(); // same size: kept
        std::fs::create_dir_all(a.join("models")).unwrap();
        std::fs::write(a.join("models/m.bin"), "model").unwrap();
        let cancel: Cancel = Arc::new(AtomicBool::new(false));
        move_data(&a, &b, &cancel, &|_, _| {}).unwrap();
        assert!(a.join("settings.toml").is_file());
        assert!(!a.join("jobs").exists() && !a.join("models").exists());
        assert_eq!(std::fs::read_to_string(b.join("models/m.bin")).unwrap(), "model");
        assert_eq!(std::fs::read_to_string(b.join("jobs/1/video.mp4")).unwrap(), "VIDEO");
        assert!(move_data(&base, &b, &cancel, &|_, _| {}).is_err(), "can't move into a subfolder");
    }
}
