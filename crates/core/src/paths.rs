use std::path::PathBuf;
use std::sync::OnceLock;

/// Where settings.toml lives: `CLIPPER_HOME` if set, else %APPDATA%\Clipper.
pub fn config_dir() -> PathBuf {
    if let Some(home) = std::env::var_os("CLIPPER_HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(home);
    }
    let base = std::env::var_os("APPDATA").expect("APPDATA is not set (Clipper is Windows-only)");
    PathBuf::from(base).join("Clipper")
}

/// Data root for tools, models and jobs: the `data_dir` setting if set, else the config folder.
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

pub fn bin_dir() -> PathBuf {
    app_dir().join("bin")
}

pub fn models_dir() -> PathBuf {
    app_dir().join("models")
}

pub fn jobs_dir() -> PathBuf {
    app_dir().join("jobs")
}
