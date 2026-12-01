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

  // ---- queue: links and local files processed one after another ----
  type Item = { src: string; status: 'waiting' | 'running' | 'done' | 'failed'; id?: string; error?: string; open?: boolean };
  let queue = $state<Item[]>([]);
  let bulk = $state('');
  let showBulk = $state(false);
  let running = false;
  let whenDone = $state(''); // '', 'sleep' or 'shutdown'

  function enqueue(srcs: string[], openWhenDone = false) {
    for (const s of srcs.map((x) => x.trim()).filter(Boolean)) {
      if (!queue.some((q) => q.src === s && q.status !== 'failed')) queue.push({ src: s, status: 'waiting', open: openWhenDone });
    }
    runQueue();
  }

  async function runQueue() {
    if (running) return;
    running = true;
    for (let it = queue.find((q) => q.status === 'waiting'); it; it = queue.find((q) => q.status === 'waiting')) {
      it.status = 'running';
      let stage = '';
      try {
        it.id = await task<string>('start_job', { url: it.src, count, language }, (p) => {
          jobProgress = p;
          // Refresh the job list as stages change so rough picks can be opened early.
          if (p.stage !== stage) { stage = p.stage; call<any[]>('list_jobs').then((j) => (jobs = j)); }
        });
        it.status = 'done';
        if (it.open && view.name === 'home' && queue.every((q) => q.status !== 'waiting')) view = { name: 'job', id: it.id! };
      } catch (e) {
        it.status = 'failed';
        it.error = toError(e).message;
      }
      jobProgress = null;
      await refresh();
    }
    running = false;
    if (whenDone && queue.some((q) => q.status === 'done')) {
      const a = whenDone;
      whenDone = '';
      call('power_action', { action: a }).catch((e) => alert(toError(e).message));
    }
  }

  function start() {
    enqueue([url], true);
    url = '';
    info = null;
  }

  async function openFile() {
    const f = await open({ multiple: true, filters: [{ name: 'Video or audio', extensions: ['mp4', 'mkv', 'mov', 'webm', 'flv', 'avi', 'ts', 'm4v', 'mp3', 'wav', 'm4a', 'aac', 'ogg', 'opus', 'flac', 'wma'] }] });
    if (f) enqueue(Array.isArray(f) ? f : [f as string]);
  }

  // ---- watched channels: checked on start and every 30 minutes ----
  let watchUrl = $state('');
  let watchProgress = $state<Progress | null>(null);
  async function addWatch() {
    error = null;
    try {
      settings.watch = await task('watch_add', { url: watchUrl.trim() }, (p) => (watchProgress = p));
      watchUrl = '';
    } catch (e) {
      error = toError(e);
    }
    watchProgress = null;
  }
  async function removeWatch(u: string) {
    settings.watch = await call('watch_remove', { url: u });
  }
  async function checkWatched() {
    try {
      const fresh = await task<string[]>('check_watched', {}, () => {});
      if (fresh.length) enqueue(fresh);
    } catch (e) {
      console.warn('watch check failed', e);
    }
  }
  let watchTimer: any;
  $effect(() => {
    if (!status?.ready || watchTimer) return;
    checkWatched();
    watchTimer = setInterval(checkWatched, 30 * 60 * 1000);
  });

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

  const busy = $derived(!!probeProgress);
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
        <button onclick={openFile} title="A recording on this PC (e.g. from OBS), or a podcast / audio file">Open video or audio file…</button>
      </div>
      <div class="row small">
        <button class="link" onclick={() => (showBulk = !showBulk)}>{showBulk ? 'Hide' : 'Add several links at once'}</button>
      </div>
      {#if showBulk}
        <textarea rows="4" bind:value={bulk} placeholder="One link per line. They're processed one after another (fine to leave running overnight)."></textarea>
        <div class="row"><button disabled={!bulk.trim()} onclick={() => { enqueue(bulk.split('\n')); bulk = ''; showBulk = false; }}>Add to queue</button></div>
      {/if}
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
      {/if}
    </section>

    {#if queue.length}
      <section class="panel col" style="max-width:860px">
        <div class="row">
          <h2 class="grow" style="margin:0">Queue</h2>
          <span class="small muted">Clips: {count} · language: {language}</span>
          <label class="small">When done
            <select bind:value={whenDone}><option value="">Do nothing</option><option value="sleep">Sleep the PC</option><option value="shutdown">Shut down the PC</option></select>
          </label>
          <button onclick={() => (queue = queue.filter((q) => q.status === 'waiting' || q.status === 'running'))}>Clear finished</button>
        </div>
        {#each queue as q, i}
          <div class="row small">
            <span class="tag">{q.status}</span>
            <span class="grow ellipsis" title={q.src}>{q.src}</span>
            {#if q.status === 'done' && q.id}<button class="link" onclick={() => (view = { name: 'job', id: q.id! })}>Open</button>{/if}
            {#if q.status === 'failed'}<span class="muted ellipsis" title={q.error}>{q.error}</span>
              <button class="link" onclick={() => { q.status = 'waiting'; runQueue(); }}>Retry</button>{/if}
            {#if q.status === 'waiting'}<button class="link" onclick={() => queue.splice(i, 1)}>Remove</button>{/if}
          </div>
          {#if q.status === 'running'}<Busy p={jobProgress} />{/if}
        {/each}
        <span class="small muted">You can open a job from the list below while it's still processing, to see rough picks early.</span>
      </section>
    {/if}

    <section class="panel col" style="max-width:860px">
      <h2 style="margin:0">Watched channels</h2>
      <span class="small muted">While Clipper is open it checks these every 30 minutes and clips new videos automatically.</span>
      {#each settings?.watch ?? [] as w}
        <div class="row small"><span class="grow ellipsis">{w.url}</span><button class="link" onclick={() => removeWatch(w.url)}>Stop watching</button></div>
      {/each}
      <div class="row">
        <input class="grow" placeholder="Channel link, e.g. youtube.com/@name/streams or twitch.tv/name/videos" bind:value={watchUrl} />
        <button disabled={!watchUrl.trim() || !!watchProgress} onclick={addWatch}>Watch</button>
        {#if settings?.watch?.length}<button onclick={checkWatched}>Check now</button>{/if}
      </div>
      <Busy p={watchProgress} />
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
  .ellipsis { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; max-width: 480px; }
  textarea { width: 100%; box-sizing: border-box; }
</style>
