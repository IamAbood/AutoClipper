//! Tauri backend: thin commands over clipper-core. Long work runs as cancellable tasks that
//! report through "task" events; the UI thread never blocks.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use clipper_core::analyze::{self, Candidates};
use clipper_core::export::{self, ClipProject, Formats};
use clipper_core::job::{self, Job};
use clipper_core::render::{self, word_key, Burn, ClipEdit, Quality};
use clipper_core::settings::Settings;
use clipper_core::transcribe::{self, Transcript};
use clipper_core::{avatar, ideas, models, paths, tools, Cancel};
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
fn save_settings(mut settings: Settings) -> R<Settings> {
    // The data folder only changes through set_data_dir (which moves files); never from the form.
    settings.data_dir = Settings::load().data_dir;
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
        "data_dir_chosen": paths::data_dir_chosen(),
        "leftover_bytes": paths::leftover_bytes(),
        "suggested_dir": paths::suggest_data_dir(),
        "log": paths::log_path(),
        "ready": paths::data_dir_chosen() && tools::all_installed() && model_ok && vad_ok,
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

/// Choose (or change) the data folder, moving existing files there. The app restarts afterwards.
#[tauri::command]
fn set_data_dir(app: AppHandle, state: State<AppState>, path: String, move_existing: bool) -> u64 {
    spawn_task(&app, &state, move |cancel, emit| async move {
        let to = PathBuf::from(path.trim());
        if !to.is_absolute() {
            anyhow::bail!("please choose a full folder path, like D:\\Clipper");
        }
        let from = paths::app_dir();
        if move_existing {
            let (f, t) = (from.clone(), to.clone());
            tokio::task::spawn_blocking(move || paths::move_data(&f, &t, &cancel, &*emit)).await??;
        } else {
            std::fs::create_dir_all(&to)?;
        }
        let mut s = Settings::load();
        s.data_dir = to.to_string_lossy().into_owned();
        s.save()?;
        Ok(json!(to))
    })
}

/// Move Clipper files left in AppData into the chosen data folder (no re-download needed).
#[tauri::command]
fn move_leftovers(app: AppHandle, state: State<AppState>) -> u64 {
    spawn_task(&app, &state, move |cancel, emit| async move {
        tokio::task::spawn_blocking(move || paths::move_data(&paths::config_dir(), &paths::app_dir(), &cancel, &*emit)).await??;
        Ok(Value::Null)
    })
}

#[tauri::command]
fn restart_app(app: AppHandle) {
    app.restart();
}

/// Newer version on GitHub Releases, if any. Offline or no release yet → null.
#[tauri::command]
async fn check_update(app: AppHandle) -> Option<Value> {
    use tauri_plugin_updater::UpdaterExt;
    match app.updater().ok()?.check().await {
        Ok(u) => u.map(|u| json!({ "version": u.version, "current": u.current_version, "notes": u.body })),
        Err(e) => {
            tracing::warn!("update check failed: {e}");
            None
        }
    }
}

/// Download, verify (signature) and install the update, then restart.
#[tauri::command]
fn install_update(app: AppHandle, state: State<AppState>) -> u64 {
    let handle = app.clone();
    spawn_task(&app, &state, move |_cancel, emit| async move {
        use tauri_plugin_updater::UpdaterExt;
        let update = handle.updater()?.check().await?.ok_or_else(|| anyhow::anyhow!("No update available"))?;
        let mut got = 0usize;
        update
            .download_and_install(
                |n, total| {
                    got += n;
                    emit("Downloading update", total.map_or(f64::NAN, |t| got as f64 / t as f64));
                },
                || {},
            )
            .await?;
        handle.restart();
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
    let mut s = Settings::load();
    // Signals switched off for this video on the job page.
    let options: Value = std::fs::read(job.dir().join("options.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    for name in options["off"].as_array().into_iter().flatten().filter_map(Value::as_str) {
        *analyze::weight_mut(&mut s.weights, name) = 0.0;
    }
    tools::ensure_tools(cancel, on).await?;
    // Quick first look from loudness/chat/heatmap while speech recognition runs.
    if !s.transcribe {
        analyze::analyze(job, &s, count, cancel, on).await?;
        return Ok(());
    }
    if !job.dir().join("transcript.json").is_file() {
        on("Finding rough picks", f64::NAN);
        analyze::analyze(job, &s, count, cancel, on).await?;
    }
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
        let local = Path::new(url.trim());
        let j = if local.is_absolute() && local.is_file() {
            job::import_local(local, &cancel, on).await?
        } else {
            let info = match cached {
                Some(i) => i,
                None => job::probe(&url, &cancel).await?,
            };
            job::download(&url, info, &cancel, on).await?
        };
        // Remember per-job choices so "re-run" can reuse them.
        std::fs::write(j.dir().join("options.json"), json!({ "count": count, "language": language }).to_string())?;
        process(&j, count, &language, &cancel, on).await?;
        Ok(json!(j.id))
    })
}

/// Re-run transcription (cached) + analysis on an existing job, e.g. with a new clip count.
#[tauri::command]
fn reprocess_job(app: AppHandle, state: State<AppState>, id: String, count: usize, language: String, off: Vec<String>) -> u64 {
    spawn_task(&app, &state, move |cancel, emit| async move {
        let j = Job::load(&id)?;
        std::fs::write(j.dir().join("options.json"), json!({ "count": count, "language": language, "off": off }).to_string())?;
        // Edits belong to the old clip numbering.
        let clips = j.dir().join("clips");
        if clips.is_dir() {
            std::fs::remove_dir_all(&clips)?;
        }
        process(&j, count, &language, &cancel, &*emit).await?;
        Ok(json!(j.id))
    })
}

fn dir_size(p: &Path) -> u64 {
    std::fs::read_dir(p)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| match e.metadata() {
            Ok(m) if m.is_dir() => dir_size(&e.path()),
            Ok(m) => m.len(),
            Err(_) => 0,
        })
        .sum()
}

#[tauri::command]
fn list_jobs() -> Vec<Value> {
    Job::list()
        .into_iter()
        .map(|j| {
            let analyzed = j.dir().join("candidates.json").is_file();
            json!({ "job": j, "analyzed": analyzed, "bytes": dir_size(&j.dir()), "dir": j.dir() })
        })
        .collect()
}

/// Delete a job folder (downloaded video, transcript, edits). Exports elsewhere are untouched.
#[tauri::command]
fn delete_job(id: String) -> R<()> {
    let ok_id = !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    let dir = paths::jobs_dir().join(&id);
    if !ok_id || !dir.join("job.json").is_file() {
        return Err(anyhow::anyhow!("no such job: {id}").into());
    }
    std::fs::remove_dir_all(&dir).map_err(|e| anyhow::anyhow!("couldn't delete {} ({e}). Close any program using its files and try again.", dir.display()))?;
    Ok(())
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
    let ideas: HashMap<usize, ideas::Ideas> =
        c.iter().flat_map(|c| &c.candidates).map(|k| (k.id, ideas::ideas(&k.text, k.labels.first().map(String::as_str)))).collect();
    let chapters = Transcript::load(&j).map(|t| ideas::chapters(&t.segments, j.duration)).unwrap_or_default();
    Ok(json!({
        "job": j, "dir": j.dir(), "candidates": c, "options": options, "edits": edits, "ideas": ideas, "chapters": chapters,
        "has_transcript": j.dir().join("transcript.json").is_file(),
    }))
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
            let emoji = e.caption.emoji.then(|| clipper_core::captions::emoji_for(&text)).flatten();
            json!({ "key": key, "start": w.start, "end": w.end, "original": w.text, "text": text, "emoji": emoji })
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

/// One video made of several clips with crossfades.
#[tauri::command]
fn export_compilation(app: AppHandle, state: State<AppState>, job_id: String, clip_ids: Vec<usize>, out_dir: String) -> u64 {
    spawn_task(&app, &state, move |cancel, emit| async move {
        let j = Job::load(&job_id)?;
        let s = Settings::load();
        let edits = clip_ids.iter().map(|&id| ClipEdit::load_or_create(&j, id, &s)).collect::<anyhow::Result<Vec<_>>>()?;
        let out = Path::new(&out_dir).join(format!("{} - compilation.mp4", export::safe_name(&j.title)));
        std::fs::create_dir_all(&out_dir)?;
        export::compilation(&j, &edits, &s, &out, &cancel, &*emit).await?;
        Ok(json!({ "dir": out_dir, "files": [out] }))
    })
}

// ---------- find clips yourself, votes, auto-follow ----------

/// Transcript sentences containing `query` (case/diacritics-insensitive, word prefixes).
#[tauri::command]
fn search_transcript(id: String, query: String) -> R<Vec<Value>> {
    let j = Job::load(&id)?;
    let t = Transcript::load(&j).map_err(|_| anyhow::anyhow!("this job has no transcript yet"))?;
    let q: Vec<String> = query.split_whitespace().map(clipper_core::signals::normalize).filter(|w| !w.is_empty()).collect();
    if q.is_empty() {
        return Ok(Vec::new());
    }
    Ok(t.segments
        .iter()
        .filter(|seg| {
            let toks: Vec<String> = seg.words.iter().map(|w| clipper_core::signals::normalize(&w.text)).collect();
            toks.windows(q.len()).any(|win| win.iter().zip(&q).all(|(t, q)| t.starts_with(q.as_str())))
        })
        .take(200)
        .map(|seg| json!({ "start": seg.start, "end": seg.end, "text": seg.words.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ") }))
        .collect())
}

/// Add a clip you picked yourself. Returns its id.
#[tauri::command]
fn add_clip(job_id: String, start: f64, end: f64, why: String) -> R<usize> {
    let j = Job::load(&job_id)?;
    let mut c = Candidates::load(&j).map_err(|_| anyhow::anyhow!("finish processing this job first"))?;
    let id = c.add_manual(&j, start.max(0.0), end.max(start + 1.0), &why);
    c.save(&j)?;
    Ok(id)
}

/// Vote on a clip (1 good, -1 bad, 0 clear). Nudges the signal weights; returns them.
#[tauri::command]
fn clip_feedback(job_id: String, clip_id: usize, vote: i8) -> R<Value> {
    let j = Job::load(&job_id)?;
    let mut c = Candidates::load(&j)?;
    let cand = c.candidates.iter_mut().find(|k| k.id == clip_id).ok_or_else(|| anyhow::anyhow!("no clip #{clip_id}"))?;
    let mut s = Settings::load();
    analyze::learn(&mut s.weights, &cand.breakdown, -(cand.feedback as f64)); // undo the old vote
    cand.feedback = vote.clamp(-1, 1);
    analyze::learn(&mut s.weights, &cand.breakdown, cand.feedback as f64);
    c.save(&j)?;
    s.save()?;
    Ok(json!(s.weights))
}

/// Auto-follow path for the clip as currently edited (the editor stores it in the edit).
#[tauri::command]
fn follow_clip(app: AppHandle, state: State<AppState>, edit: ClipEdit) -> u64 {
    spawn_task(&app, &state, move |cancel, emit| async move {
        let j = Job::load(&edit.job_id)?;
        Ok(json!(clipper_core::follow::follow_path(&j, &edit, &cancel, &*emit).await?))
    })
}

// ---------- watched channels ----------

#[tauri::command]
fn watch_add(app: AppHandle, state: State<AppState>, url: String) -> u64 {
    spawn_task(&app, &state, move |cancel, emit| async move {
        tools::ensure_tools(&cancel, &*emit).await?;
        emit("Reading channel", f64::NAN);
        let vids = job::latest_videos(&url, &cancel).await?;
        anyhow::ensure!(!vids.is_empty(), "no videos found at that link. Try the channel's Videos or Live page.");
        let mut s = Settings::load();
        s.watch.retain(|w| w.url != url);
        // Existing videos count as seen: only new uploads get clipped.
        s.watch.push(clipper_core::settings::Watch { url, seen: vids.into_iter().map(|v| v.0).collect() });
        s.save()?;
        Ok(json!(s.watch))
    })
}

#[tauri::command]
fn watch_remove(url: String) -> R<Value> {
    let mut s = Settings::load();
    s.watch.retain(|w| w.url != url);
    s.save()?;
    Ok(json!(s.watch))
}

/// New uploads on watched channels since the last check (marked seen).
#[tauri::command]
fn check_watched(app: AppHandle, state: State<AppState>) -> u64 {
    spawn_task(&app, &state, move |cancel, _emit| async move {
        let mut fresh = Vec::new();
        let mut watch = Settings::load().watch;
        if watch.is_empty() || !tools::all_installed() {
            return Ok(json!(fresh));
        }
        for w in &mut watch {
            match job::latest_videos(&w.url, &cancel).await {
                Ok(vids) => {
                    for (id, url) in vids {
                        if !w.seen.contains(&id) {
                            w.seen.push(id);
                            fresh.push(url);
                        }
                    }
                    let n = w.seen.len();
                    w.seen.drain(..n.saturating_sub(200));
                }
                Err(e) => tracing::warn!("checking {} failed: {e:#}", w.url),
            }
        }
        // Re-read so settings saved meanwhile aren't lost; only `watch` changes here.
        let mut s = Settings::load();
        s.watch = watch;
        s.save()?;
        Ok(json!(fresh))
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
/// After the queue finishes: "sleep" or "shutdown" (60 s warning; `shutdown /a` cancels).
#[tauri::command]
fn power_action(action: String) -> R<()> {
    let mut cmd = match action.as_str() {
        "shutdown" => {
            let mut c = std::process::Command::new("shutdown");
            c.args(["/s", "/t", "60", "/c", "Clipper finished its queue. Run 'shutdown /a' to cancel."]);
            c
        }
        "sleep" => {
            let mut c = std::process::Command::new("rundll32.exe");
            c.args(["powrprof.dll,SetSuspendState", "0,1,0"]);
            c
        }
        other => return Err(anyhow::anyhow!("unknown power action {other}").into()),
    };
    cmd.spawn().map_err(anyhow::Error::from)?;
    Ok(())
}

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
    let data = paths::app_dir();
    let _ = std::fs::create_dir_all(&data);
    // Once a data folder is chosen, leave only settings.toml in AppData: clear what an earlier run left there.
    if data != paths::config_dir() {
        let _ = std::fs::remove_dir_all(paths::config_dir().join("webview"));
        let _ = std::fs::remove_file(paths::config_dir().join("clipper.log"));
        // WebView2's default cache from versions before the cache moved to the data folder.
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            let _ = std::fs::remove_dir_all(PathBuf::from(local).join("com.clipper.desktop"));
        }
    }
    // Log to <data>\clipper.log so friends can send it when something breaks.
    match std::fs::File::create(paths::log_path()) {
        Ok(f) => tracing_subscriber::fmt().with_ansi(false).with_writer(Mutex::new(f)).init(),
        Err(_) => tracing_subscriber::fmt().init(),
    }
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(AppState::default())
        .setup(move |app| {
            // Created here (not in tauri.conf.json) so WebView2's cache lives in the data folder, not AppData.
            tauri::WebviewWindowBuilder::new(app, "main", tauri::WebviewUrl::default())
                .title("Clipper")
                .inner_size(1320.0, 880.0)
                .min_inner_size(960.0, 640.0)
                .data_directory(data.join("webview"))
                .build()?;
            Ok(())
        })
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
            delete_job,
            set_data_dir,
            move_leftovers,
            restart_app,
            check_update,
            install_update,
            export_compilation,
            search_transcript,
            add_clip,
            clip_feedback,
            follow_clip,
            watch_add,
            watch_remove,
            check_watched,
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
            power_action,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Clipper");
}
