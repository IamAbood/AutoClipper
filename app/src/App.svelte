<script lang="ts">
  import { open } from '@tauri-apps/plugin-dialog';
  import { call, task, toError, fmtTime, type ApiError, type Progress } from './lib/api';
  import Busy from './lib/Busy.svelte';
  import ErrorBox from './lib/ErrorBox.svelte';
  import JobView from './Job.svelte';
  import Editor from './Editor.svelte';
  import SettingsView from './Settings.svelte';

  type View = { name: 'home' } | { name: 'job'; id: string } | { name: 'editor'; id: string; clip: number } | { name: 'settings' };
  let view = $state<View>({ name: 'home' });
  let status = $state<any>(null);
  let settings = $state<any>(null);
  let error = $state<ApiError | null>(null);

  // Setup
  let setupProgress = $state<Progress | null>(null);

  // Home
  let url = $state('');
  let info = $state<any>(null);
  let probeProgress = $state<Progress | null>(null);
  let jobProgress = $state<Progress | null>(null);
  let count = $state(5);
  let language = $state('auto');
  let jobs = $state<any[]>([]);

  let dataDir = $state('');
  let moveProgress = $state<Progress | null>(null);

  async function moveLeftovers() {
    error = null;
    try {
      await task('move_leftovers', {}, (p) => (moveProgress = p));
    } catch (e) {
      error = toError(e);
    }
    moveProgress = null;
    await refresh();
  }

  async function chooseDataDir() {
    error = null;
    try {
      await task('set_data_dir', { path: dataDir.trim(), moveExisting: true }, (p) => (setupProgress = p));
      await call('restart_app');
    } catch (e) {
      error = toError(e);
      setupProgress = null;
    }
  }

  async function deleteJob(j: any) {
    if (!confirm(`Delete "${j.job.title}"?\n\nThis removes the downloaded video, transcript and clip edits (${gb(j.bytes)}). Files you already exported are kept.`)) return;
    error = null;
    try {
      await call('delete_job', { id: j.job.id });
    } catch (e) {
      error = toError(e);
    }
    jobs = await call('list_jobs');
  }

  const gb = (b: number) => (b >= 1e9 ? `${(b / 1e9).toFixed(1)} GB` : `${Math.max(1, Math.round(b / 1e6))} MB`);

  async function refresh() {
    status = await call('setup_status');
    if (!dataDir) dataDir = status.suggested_dir;
    settings = await call('get_settings');
    count = settings.clip_count;
    language = settings.language;
    jobs = await call('list_jobs');
  }
  refresh();

  let update = $state<any>(null);
  let updateProgress = $state<Progress | null>(null);
  call<any>('check_update').then((u) => (update = u));
  async function installUpdate() {
    error = null;
    try {
      await task('install_update', {}, (p) => (updateProgress = p));
    } catch (e) {
      error = toError(e);
      updateProgress = null;
    }
  }

  async function runSetup() {
    error = null;
    try {
      await task('run_setup', {}, (p) => (setupProgress = p));
    } catch (e) {
      error = toError(e);
    }
    setupProgress = null;
    await refresh();
  }

  async function check() {
    error = null;
    info = null;
    try {
      info = await task('probe_url', { url: url.trim() }, (p) => (probeProgress = p));
    } catch (e) {
      error = toError(e);
    }
    probeProgress = null;
  }

  async function start() {
    error = null;
    try {
      const id = await task<string>('start_job', { url: url.trim(), count, language }, (p) => (jobProgress = p));
      jobProgress = null;
      url = '';
      info = null;
      await refresh();
      view = { name: 'job', id };
    } catch (e) {
      error = toError(e);
      jobProgress = null;
      await refresh();
    }
  }

  async function openProject() {
    error = null;
    const path = await open({ filters: [{ name: 'Clipper project', extensions: ['clipproj'] }] });
    if (!path) return;
    try {
      const r = await call<any>('open_project', { path });
      view = { name: 'editor', id: r.job_id, clip: r.clip_id };
    } catch (e) {
      error = toError(e);
    }
  }

  const busy = $derived(!!(probeProgress || jobProgress));
</script>

<header class="row">
  <button class="link brand" onclick={() => { view = { name: 'home' }; refresh(); }}>✂ Clipper</button>
  <span class="grow"></span>
  <button onclick={() => (view = { name: 'settings' })}>Settings</button>
</header>

<main>
  <ErrorBox {error} onclose={() => (error = null)} />

  {#if update}
    <div class="panel col" style="max-width:860px; border-color:var(--accent)">
      <div class="row">
        <span class="grow">Clipper {update.version} is available (you have {update.current}).</span>
        <button class="primary" disabled={!!updateProgress} onclick={installUpdate}>Update and restart</button>
        <button disabled={!!updateProgress} onclick={() => (update = null)}>Later</button>
      </div>
      {#if update.notes}<p class="small muted" style="white-space:pre-line; margin:0">{update.notes}</p>{/if}
      <Busy p={updateProgress} />
    </div>
  {/if}

  {#if status?.data_dir_chosen && status.leftover_bytes > 0}
    <div class="panel col" style="max-width:860px; border-color:var(--accent)">
      <div class="row">
        <span class="grow">Found {gb(status.leftover_bytes)} of Clipper files in AppData. Move them to <code>{status.data_dir}</code>? (No re-download needed.)</span>
        <button class="primary" disabled={!!moveProgress} onclick={moveLeftovers}>Move them</button>
      </div>
      <Busy p={moveProgress} />
    </div>
  {/if}

  {#if !status}
    <p class="muted">Loading…</p>
  {:else if view.name === 'settings'}
    <SettingsView onclose={() => { view = { name: 'home' }; refresh(); }} />
  {:else if !status.data_dir_chosen}
    <section class="panel col" style="max-width:720px">
      <h1>Welcome to Clipper</h1>
      <p>
        First, choose where Clipper keeps its files: helper tools, the speech model and downloaded videos.
        This needs several GB (long streams are 1–3 GB per hour), so pick a drive with plenty of space.
      </p>
      <div class="row">
        <input class="grow" bind:value={dataDir} />
        <button onclick={async () => { const d = await open({ directory: true, defaultPath: dataDir }); if (d) dataDir = d as string; }}>Choose…</button>
        <button class="primary" disabled={!dataDir.trim() || !!setupProgress} onclick={chooseDataDir}>Use this folder</button>
      </div>
      <p class="small muted">You can move it later in Settings. Only a tiny settings file stays in AppData.</p>
      <Busy p={setupProgress} />
    </section>
  {:else if !status.ready}
    <section class="panel col" style="max-width:720px">
      <h1>Download helper tools</h1>
      <p>
        Before the first job, Clipper downloads its helper tools (yt-dlp, ffmpeg, deno, TwitchDownloader and
        whisper.cpp{status.nvidia ? ' with NVIDIA GPU support' : ''}) and the speech model
        <strong>{status.model_name}</strong>. Everything is checked against pinned SHA-256 hashes.
      </p>
      <p class="muted small">
        Saved to: <code>{status.data_dir}</code><br />
        To use a smaller speech model (faster, less accurate) or move the data folder, open
        <button class="link" onclick={() => (view = { name: 'settings' })}>Settings</button> first.
      </p>
      <div class="row">
        <button class="primary" disabled={!!setupProgress} onclick={runSetup}>Download and set up</button>
        <span class="small muted">tools {status.tools ? '✓' : '—'} · model {status.model ? '✓' : '—'}</span>
      </div>
      <Busy p={setupProgress} />
    </section>
  {:else if view.name === 'home'}
    <section class="panel col" style="max-width:860px">
      <h1>New clips</h1>
      <p class="small muted">Only clip content you own or have permission to use.</p>
      <div class="row">
        <input class="grow" placeholder="Paste a YouTube, Twitch, Kick… link" bind:value={url}
          onkeydown={(e) => e.key === 'Enter' && url.trim() && !busy && check()} disabled={busy} />
        <button onclick={check} disabled={!url.trim() || busy}>Check link</button>
      </div>
      <Busy p={probeProgress} />
      {#if info}
        <div class="row info">
          {#if info.thumbnail}<img src={info.thumbnail} alt="" />{/if}
          <div class="col grow" style="gap:4px">
            <strong>{info.title}</strong>
            <span class="small muted">
              {info.site} · {fmtTime(info.duration)}
              · chat replay: {info.has_chat ? 'yes' : 'no'} · most-replayed graph: {info.has_heatmap ? 'yes' : 'no'}
            </span>
          </div>
        </div>
        <div class="row">
          <label>Clips <input type="number" min="1" max="50" bind:value={count} style="width:70px" disabled={busy} /></label>
          <label>Language
            <select bind:value={language} disabled={busy}>
              <option value="auto">Auto-detect</option>
              <option value="en">English</option>
              <option value="ar">Arabic</option>
            </select>
          </label>
          <span class="grow"></span>
          <button class="primary" onclick={start} disabled={busy}>Find clips</button>
        </div>
        <Busy p={jobProgress} />
      {/if}
    </section>

    <section class="col" style="max-width:860px; margin-top:20px">
      <div class="row">
        <h2 class="grow" style="margin:0">Previous jobs</h2>
        <button onclick={openProject}>Open project…</button>
      </div>
      {#each jobs as j (j.job.id)}
        <div class="row">
          <button class="jobrow grow" onclick={() => (view = { name: 'job', id: j.job.id })}>
            <span class="grow">{j.job.title}</span>
            <span class="small muted">{j.job.extractor} · {fmtTime(j.job.duration)} · {gb(j.bytes)}</span>
            {#if !j.analyzed}<span class="tag">unfinished</span>{/if}
          </button>
          <button title="Open folder" onclick={() => call('reveal', { path: j.dir })}>Folder</button>
          <button title="Delete job" onclick={() => deleteJob(j)}>Delete</button>
        </div>
      {:else}
        <p class="muted small">No jobs yet.</p>
      {/each}
    </section>
  {:else if view.name === 'job'}
    <JobView id={view.id} onedit={(clip) => (view = { name: 'editor', id: (view as any).id, clip })}
      ondeleted={() => { view = { name: 'home' }; refresh(); }} />
  {:else if view.name === 'editor'}
    <Editor jobId={view.id} clipId={view.clip} onback={() => (view = { name: 'job', id: (view as any).id })} />
  {/if}
</main>

<style>
  header { padding: 10px 18px; border-bottom: 1px solid var(--line); background: var(--panel); }
  .brand { font-size: 17px; font-weight: 700; color: var(--text); }
  main { padding: 18px; display: flex; flex-direction: column; gap: 14px; }
  .info img { width: 160px; border-radius: 6px; }
  .jobrow { display: flex; gap: 10px; align-items: center; text-align: left; padding: 10px 12px; }
</style>
