//! Tauri backend: thin commands over clipper-core. Long work runs as cancellable tasks that
//! report through "task" events; the UI thread never blocks.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use clipper_core::analyze::{self, Candidates};
use clipper_core::export::{self, ClipProject, Formats};
use clipper_core::job::{self, Job};
use clipper_core::render::{self, word_key, Burn, ClipEdit, Quality};
use clipper_core::settings::Settings;
use clipper_core::transcribe::{self, Transcript};
use clipper_core::{avatar, models, paths, tools, Cancel};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager, State};

/// Error shown in the UI: a one-line message plus the tool's stderr when there is one.
#[derive(Debug, Serialize, Clone)]
struct ApiError {
    message: String,
    detail: Option<String>,
}

impl From<anyhow::Error> for ApiError {
    fn from(e: anyhow::Error) -> Self {
        let detail = e.downcast_ref::<tools::ToolError>().map(|t| t.stderr.clone());
        ApiError { message: format!("{e:#}"), detail }
    }
}

type R<T> = Result<T, ApiError>;

#[derive(Default)]
struct AppState {
    next_id: AtomicU64,
    tasks: Mutex<HashMap<u64, Cancel>>,
    /// yt-dlp info JSON from the last probe of each URL, reused when the job starts.
    probes: Mutex<HashMap<String, Value>>,
}

#[derive(Serialize, Clone)]
struct TaskEvent {
    id: u64,
    stage: String,
    frac: Option<f64>,
    done: bool,
    error: Option<ApiError>,
    result: Option<Value>,
}

type Emit = Arc<dyn Fn(&str, f64) + Send + Sync>;

/// Run `work` in the background; returns the task id immediately.
fn spawn_task<F, Fut>(app: &AppHandle, state: &AppState, work: F) -> u64
where
    F: FnOnce(Cancel, Emit) -> Fut,
    Fut: Future<Output = anyhow::Result<Value>> + Send + 'static,
{
    let id = state.next_id.fetch_add(1, Ordering::Relaxed) + 1;
    let cancel: Cancel = Arc::new(AtomicBool::new(false));
    state.tasks.lock().unwrap().insert(id, cancel.clone());
    let last: Mutex<(String, Instant)> = Mutex::new((String::new(), Instant::now() - Duration::from_secs(1)));
    let a = app.clone();
    let emit: Emit = Arc::new(move |stage: &str, frac: f64| {
        // Throttle to ~10 events/s per stage so the UI stays smooth.
        let mut l = last.lock().unwrap();
        if l.0 == stage && l.1.elapsed() < Duration::from_millis(100) {
            return;
        }
        *l = (stage.to_string(), Instant::now());
        let _ = a.emit("task", TaskEvent { id, stage: stage.into(), frac: frac.is_finite().then_some(frac), done: false, error: None, result: None });
    });
    let fut = work(cancel, emit);
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let r = fut.await;
        app.state::<AppState>().tasks.lock().unwrap().remove(&id);
        let ev = match r {
            Ok(v) => TaskEvent { id, stage: "Done".into(), frac: Some(1.0), done: true, error: None, result: Some(v) },
            Err(e) => {
                tracing::error!("task {id} failed: {e:#}");
                TaskEvent { id, stage: "Failed".into(), frac: None, done: true, error: Some(e.into()), result: None }
            }
        };
        let _ = app.emit("task", ev);
    });
    id
}

#[tauri::command]
fn cancel_task(state: State<AppState>, id: u64) {
    if let Some(c) = state.tasks.lock().unwrap().get(&id) {
        c.store(true, Ordering::Relaxed);
    }
}

// ---------- settings + setup ----------

#[tauri::command]
fn get_settings() -> Settings {
    Settings::load()
}

#[tauri::command]
fn save_settings(settings: Settings) -> R<Settings> {
    settings.save()?;
    Ok(settings)
}

#[tauri::command]
fn reset_settings() -> R<Settings> {
    let s = Settings { data_dir: Settings::load().data_dir, ..Settings::default() };
    s.save()?;
    Ok(s)
}

#[tauri::command]
fn setup_status() -> Value {
    let s = Settings::load();
    let model_ok = models::MODELS
        .iter()
        .find(|m| m.0 == s.whisper_model)
        .is_some_and(|m| std::fs::metadata(models::model_path(m.0)).is_ok_and(|f| f.len() == m.1));
    let vad_ok = paths::models_dir().join(models::VAD_FILE).is_file();
    json!({
        "ready": tools::all_installed() && model_ok && vad_ok,
        "tools": tools::all_installed(),
        "model": model_ok,
        "model_name": s.whisper_model,
        "nvidia": tools::has_nvidia(),
        "data_dir": paths::app_dir(),
    })
}

#[tauri::command]
fn run_setup(app: AppHandle, state: State<AppState>) -> u64 {
    spawn_task(&app, &state, |cancel, emit| async move {
        let on = &*emit;
        tools::ensure_tools(&cancel, on).await?;
        models::ensure_model(&Settings::load().whisper_model, &cancel, on).await?;
        models::ensure_vad(&cancel, on).await?;
        Ok(Value::Null)
    })
}

#[tauri::command]
fn model_list() -> Vec<Value> {
    models::MODELS.iter().map(|m| json!({ "name": m.0, "mb": m.1 / 1_000_000 })).collect()
}

// ---------- jobs ----------

#[tauri::command]
fn probe_url(app: AppHandle, state: State<AppState>, url: String) -> u64 {
    let handle = app.clone();
    spawn_task(&app, &state, move |cancel, emit| async move {
        job::validate_url(&url)?;
        tools::ensure_tools(&cancel, &*emit).await?;
        emit("Reading video info", f64::NAN);
        let info = job::probe(&url, &cancel).await?;
        let out = json!({
            "title": job::title_of(&info),
            "duration": job::duration_of(&info),
            "site": info["extractor_key"],
            "thumbnail": info["thumbnail"],
            "has_chat": info["subtitles"]["live_chat"].is_array() || info["extractor_key"].as_str().is_some_and(|e| e.starts_with("Twitch")),
            "has_heatmap": info["heatmap"].as_array().is_some_and(|h| !h.is_empty()),
        });
        handle.state::<AppState>().probes.lock().unwrap().insert(url, info);
        Ok(out)
    })
}

async fn process(job: &Job, count: usize, language: &str, cancel: &Cancel, on: &(dyn Fn(&str, f64) + Send + Sync)) -> anyhow::Result<()> {
    let s = Settings::load();
    tools::ensure_tools(cancel, on).await?;
    transcribe::transcribe(job, &s.whisper_model, language, cancel, on).await?;
    analyze::analyze(job, &s, count, cancel, on).await?;
    Ok(())
}

#[tauri::command]
fn start_job(app: AppHandle, state: State<AppState>, url: String, count: usize, language: String) -> u64 {
    let cached = state.probes.lock().unwrap().get(&url).cloned();
    spawn_task(&app, &state, move |cancel, emit| async move {
        let on = &*emit;
        tools::ensure_tools(&cancel, on).await?;
        let info = match cached {
            Some(i) => i,
            None => job::probe(&url, &cancel).await?,
        };
        let j = job::download(&url, info, &cancel, on).await?;
        // Remember per-job choices so "re-run" can reuse them.
        std::fs::write(j.dir().join("options.json"), json!({ "count": count, "language": language }).to_string())?;
        process(&j, count, &language, &cancel, on).await?;
        Ok(json!(j.id))
    })
}

/// Re-run transcription (cached) + analysis on an existing job, e.g. with a new clip count.
#[tauri::command]
fn reprocess_job(app: AppHandle, state: State<AppState>, id: String, count: usize, language: String) -> u64 {
    spawn_task(&app, &state, move |cancel, emit| async move {
        let j = Job::load(&id)?;
        std::fs::write(j.dir().join("options.json"), json!({ "count": count, "language": language }).to_string())?;
        // Edits belong to the old clip numbering.
        let clips = j.dir().join("clips");
        if clips.is_dir() {
            std::fs::remove_dir_all(&clips)?;
        }
        process(&j, count, &language, &cancel, &*emit).await?;
        Ok(json!(j.id))
    })
}

#[tauri::command]
fn list_jobs() -> Vec<Value> {
    Job::list()
        .into_iter()
        .map(|j| {
            let analyzed = j.dir().join("candidates.json").is_file();
            json!({ "job": j, "analyzed": analyzed })
        })
        .collect()
}

#[tauri::command]
fn get_job(id: String) -> R<Value> {
    let j = Job::load(&id)?;
    let c: Option<Candidates> = Candidates::load(&j).ok();
    let options: Value = std::fs::read(j.dir().join("options.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(Value::Null);
    let s = Settings::load();
    // Current (possibly edited) range per clip.
    let edits: Vec<Value> = c
        .iter()
        .flat_map(|c| &c.candidates)
        .filter_map(|k| ClipEdit::load_or_create(&j, k.id, &s).ok())
        .map(|e| json!({ "clip_id": e.clip_id, "start": e.start, "end": e.end, "aspect": e.aspect }))
        .collect();
    Ok(json!({ "job": j, "candidates": c, "options": options, "edits": edits, "has_transcript": j.dir().join("transcript.json").is_file() }))
}

// ---------- editor ----------

fn clip_payload(j: &Job, e: &ClipEdit) -> Value {
    let t = Transcript::load(j).ok();
    // All transcript words in range (original + current text), so edits can be undone.
    let words: Vec<Value> = t
        .iter()
        .flat_map(|t| t.words())
        .filter(|w| w.end > e.start && w.start < e.end)
        .map(|w| {
            let key = word_key(w);
            let text = e.text_overrides.get(&key).cloned().unwrap_or_else(|| w.text.clone());
            json!({ "key": key, "start": w.start, "end": w.end, "original": w.text, "text": text })
        })
        .collect();
    let dir = ClipEdit::dir(j, e.clip_id);
    let preview = dir.join("preview.mp4");
    let avatar_img = avatar::characters_dir().join(&e.avatar.pack).join("idle_closed.png");
    json!({
        "edit": e,
        "words": words,
        "video": j.video_path().ok(),
        "duration": j.duration,
        "preview": preview.is_file().then_some(preview),
        "avatar_image": avatar_img.is_file().then_some(avatar_img),
    })
}

#[tauri::command]
fn get_clip(job_id: String, clip_id: usize) -> R<Value> {
    let j = Job::load(&job_id)?;
    let _ = avatar::ensure_default_pack();
    let e = ClipEdit::load_or_create(&j, clip_id, &Settings::load())?;
    e.save(&j)?;
    Ok(clip_payload(&j, &e))
}

#[tauri::command]
fn save_edit(edit: ClipEdit) -> R<Value> {
    let j = Job::load(&edit.job_id)?;
    let mut e = edit;
    if e.end <= e.start + 0.2 {
        e.end = e.start + 0.2;
    }
    e.start = e.start.max(0.0);
    if j.duration > 0.0 {
        e.end = e.end.min(j.duration);
    }
    e.save(&j)?;
    Ok(clip_payload(&j, &e))
}

/// Throw away manual edits for a clip and go back to the auto-picked version.
#[tauri::command]
fn reset_edit(job_id: String, clip_id: usize) -> R<Value> {
    let j = Job::load(&job_id)?;
    let e = ClipEdit::from_candidate(&j, clip_id, &Settings::load())?;
    e.save(&j)?;
    Ok(clip_payload(&j, &e))
}

#[tauri::command]
fn render_preview(app: AppHandle, state: State<AppState>, job_id: String, clip_id: usize) -> u64 {
    spawn_task(&app, &state, move |cancel, emit| async move {
        let j = Job::load(&job_id)?;
        let s = Settings::load();
        let e = ClipEdit::load_or_create(&j, clip_id, &s)?;
        let t = Transcript::load(&j).ok();
        let out = ClipEdit::dir(&j, clip_id).join("preview.mp4");
        render::render(&j, &e, t.as_ref(), &s, Quality::Proxy, Burn { captions: true, avatar: true }, &out, &cancel, &*emit).await?;
        Ok(json!(out))
    })
}

// ---------- export / projects ----------

#[tauri::command]
fn export_clips(app: AppHandle, state: State<AppState>, job_id: String, clip_ids: Vec<usize>, out_dir: String, formats: Formats) -> u64 {
    spawn_task(&app, &state, move |cancel, emit| async move {
        let j = Job::load(&job_id)?;
        let mut s = Settings::load();
        if s.output_dir != out_dir {
            s.output_dir = out_dir.clone();
            s.save()?;
        }
        let n = clip_ids.len();
        let mut files = Vec::new();
        for (i, id) in clip_ids.into_iter().enumerate() {
            let e = ClipEdit::load_or_create(&j, id, &s)?;
            let label = format!("Clip {}/{n}", i + 1);
            let on = |stage: &str, f: f64| emit(&format!("{label}: {stage}"), f);
            files.extend(export::export_clip(&j, &e, &s, Path::new(&out_dir), formats, &cancel, &on).await?);
        }
        Ok(json!({ "dir": out_dir, "files": files }))
    })
}

#[tauri::command]
fn open_project(path: String) -> R<Value> {
    let p = ClipProject::read(Path::new(&path))?;
    let j = Job::load(&p.edit.job_id).map_err(|_| {
        anyhow::anyhow!("The source video for this project isn't on this computer. Paste {} again to download it, then reopen.", p.source_url)
    })?;
    p.edit.save(&j)?;
    Ok(json!({ "job_id": j.id, "clip_id": p.edit.clip_id }))
}

#[tauri::command]
fn list_packs() -> Vec<String> {
    avatar::list_packs()
}

#[tauri::command]
fn import_pack(path: String) -> R<String> {
    Ok(avatar::import_pack(Path::new(&path))?)
}

/// Show a file or folder in Explorer.
#[tauri::command]
fn reveal(path: String) {
    let p = PathBuf::from(&path);
    let mut cmd = std::process::Command::new("explorer.exe");
    if p.is_file() {
        cmd.arg(format!("/select,{path}"));
    } else {
        cmd.arg(&p);
    }
    let _ = cmd.spawn();
}

fn main() {
    // Log to <config>\clipper.log so friends can send it when something breaks.
    let _ = std::fs::create_dir_all(paths::config_dir());
    match std::fs::File::create(paths::config_dir().join("clipper.log")) {
        Ok(f) => tracing_subscriber::fmt().with_ansi(false).with_writer(Mutex::new(f)).init(),
        Err(_) => tracing_subscriber::fmt().init(),
    }
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(AppState::default())
        .invoke_handler(tauri::generate_handler![
            cancel_task,
            get_settings,
            save_settings,
            reset_settings,
            setup_status,
            run_setup,
            model_list,
            probe_url,
            start_job,
            reprocess_job,
            list_jobs,
            get_job,
            get_clip,
            save_edit,
            reset_edit,
            render_preview,
            export_clips,
            open_project,
            list_packs,
            import_pack,
            reveal,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Clipper");
}
