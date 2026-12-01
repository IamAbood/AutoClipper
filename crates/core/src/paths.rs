use std::path::PathBuf;

/// Data root: `CLIPPER_HOME` if set, else %APPDATA%\Clipper.
pub fn app_dir() -> PathBuf {
    if let Some(home) = std::env::var_os("CLIPPER_HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(home);
    }
    let base = std::env::var_os("APPDATA").expect("APPDATA is not set (Clipper is Windows-only)");
    PathBuf::from(base).join("Clipper")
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
