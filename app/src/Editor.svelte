<script lang="ts">
  import { open } from '@tauri-apps/plugin-dialog';
  import { call, task, toError, fileUrl, fmtTime, type ApiError, type Progress } from './lib/api';
  import Busy from './lib/Busy.svelte';
  import ErrorBox from './lib/ErrorBox.svelte';

  let { jobId, clipId, onback }: { jobId: string; clipId: number; onback: () => void } = $props();

  let edit = $state<any>(null);
  let words = $state<any[]>([]);
  let videoPath = $state('');
  let avatarImg = $state<string | null>(null);
  let previewPath = $state<string | null>(null);
  let duration = $state(0);
  let packs = $state<string[]>([]);
  let error = $state<ApiError | null>(null);
  let progress = $state<Progress | null>(null);
  let showPreview = $state(false);
  let previewStamp = $state(0);
  let savedNote = $state('');

  let video = $state<HTMLVideoElement>();
  let t = $state(0);
  let playing = $state(false);
  let vw = $state(16);
  let vh = $state(9);
  let imgRatio = $state(1);

  function apply(p: any) {
    words = p.words;
    avatarImg = p.avatar_image;
    previewPath = p.preview;
    if (p.duration) duration = p.duration;
  }

  async function load() {
    try {
      const p = await call<any>('get_clip', { jobId, clipId });
      edit = p.edit;
      videoPath = p.video;
      apply(p);
      packs = await call('list_packs');
    } catch (e) {
      error = toError(e);
    }
  }
  load();

  // ---- auto-save (debounced) ----
  let timer: any;
  let lastSaved = '';
  $effect(() => {
    if (!edit) return;
    const snap = JSON.stringify(edit);
    if (!lastSaved) { lastSaved = snap; return; }
    if (snap === lastSaved) return;
    clearTimeout(timer);
    timer = setTimeout(async () => {
      try {
        const p = await call<any>('save_edit', { edit: JSON.parse(snap) });
        lastSaved = JSON.stringify(p.edit);
        if (p.edit.start !== edit.start || p.edit.end !== edit.end) { edit.start = p.edit.start; edit.end = p.edit.end; }
        apply(p);
        savedNote = 'Saved';
        setTimeout(() => (savedNote = ''), 1200);
      } catch (e) {
        error = toError(e);
      }
    }, 450);
  });

  // ---- playback ----
  let raf = 0;
  function tick() {
    if (!video) return;
    t = video.currentTime;
    if (playing && t >= edit.end) {
      video.currentTime = edit.start;
    }
    if (playing) raf = requestAnimationFrame(tick);
  }
  function togglePlay() {
    if (!video) return;
    if (playing) { video.pause(); playing = false; cancelAnimationFrame(raf); return; }
    if (video.currentTime < edit.start || video.currentTime >= edit.end - 0.05) video.currentTime = edit.start;
    video.play(); playing = true; raf = requestAnimationFrame(tick);
  }
  function seek(s: number) {
    if (!video) return;
    video.currentTime = Math.max(0, s);
    t = video.currentTime;
  }
  function onMeta() {
    if (!video) return;
    vw = video.videoWidth || 16; vh = video.videoHeight || 9;
    if (!duration) duration = video.duration;
    seek(edit.start);
  }

  // ---- frame geometry (mirrors the renderer) ----
  const portrait = $derived(edit?.aspect === '9:16');
  const frameH = $derived(portrait ? 600 : 420);
  const frameW = $derived(portrait ? (frameH * 9) / 16 : (frameH * vw) / vh);
  const vid = $derived.by(() => {
    if (!portrait) return { w: frameW, h: frameH, left: 0, top: 0 };
    if (vw / vh > 9 / 16) {
      const w = (frameH * vw) / vh;
      return { w, h: frameH, left: -edit.crop_x * (w - frameW), top: 0 };
    }
    const h = (frameW * vh) / vw;
    return { w: frameW, h, left: 0, top: -(h - frameH) / 2 };
  });
  const av = $derived.by(() => {
    if (!edit) return { w: 0, h: 0, left: 0, top: 0 };
    const h = edit.avatar.scale * frameH;
    const w = h * imgRatio;
    const left = Math.min(Math.max(edit.avatar.x * frameW - w / 2, 0), Math.max(frameW - w, 0));
    const top = Math.min(Math.max(edit.avatar.y * frameH - h / 2, 0), Math.max(frameH - h, 0));
    return { w, h, left, top };
  });
  const clamp = (v: number, a: number, b: number) => Math.min(Math.max(v, a), b);

  function drag(e: PointerEvent, move: (dx: number, dy: number) => void) {
    e.preventDefault();
    e.stopPropagation();
    const el = e.currentTarget as HTMLElement;
    el.setPointerCapture(e.pointerId);
    const sx = e.clientX, sy = e.clientY;
    const onMove = (m: PointerEvent) => move(m.clientX - sx, m.clientY - sy);
    const onUp = () => { el.removeEventListener('pointermove', onMove); el.removeEventListener('pointerup', onUp); };
    el.addEventListener('pointermove', onMove);
    el.addEventListener('pointerup', onUp);
  }
  function dragCrop(e: PointerEvent) {
    if (!portrait || vid.w <= frameW) return;
    const c0 = edit.crop_x, span = vid.w - frameW;
    drag(e, (dx) => (edit.crop_x = clamp(c0 - dx / span, 0, 1)));
  }
  function dragAvatar(e: PointerEvent) {
    const x0 = (av.left + av.w / 2) / frameW, y0 = (av.top + av.h / 2) / frameH;
    drag(e, (dx, dy) => { edit.avatar.x = clamp(x0 + dx / frameW, 0, 1); edit.avatar.y = clamp(y0 + dy / frameH, 0, 1); });
  }
  function resizeAvatar(e: PointerEvent) {
    const s0 = edit.avatar.scale;
    drag(e, (dx, dy) => (edit.avatar.scale = clamp(s0 + Math.max(dx, dy) / frameH, 0.05, 1)));
  }

  // ---- captions preview (same grouping as the renderer) ----
  const shown = $derived(words.filter((w) => w.text.trim() !== ''));
  const lines = $derived.by(() => {
    const out: any[][] = [];
    let cur: any[] = [];
    const per = edit?.caption.words_per_line ?? 4;
    shown.forEach((w, i) => {
      cur.push(w);
      const next = shown[i + 1];
      if (!next || cur.length >= per || /[.?!؟…]$/.test(w.text) || next.start - w.end > 0.8) { out.push(cur); cur = []; }
    });
    return out;
  });
  const lineNow = $derived.by(() => {
    for (let i = 0; i < lines.length; i++) {
      const l = lines[i];
      const nextStart = lines[i + 1]?.[0].start ?? Infinity;
      if (t >= l[0].start && t < Math.min(l[l.length - 1].end + 0.5, nextStart)) return l;
    }
    return null;
  });
  const capSize = $derived(edit ? (edit.caption.size * Math.min(frameW, frameH)) / 1080 : 20);

  // ---- timeline ----
  let track = $state<HTMLDivElement>();
  let dragging = $state(false);
  let win = $state({ a: 0, b: 1 });
  $effect(() => {
    if (!edit || dragging) return;
    const pad = Math.max(10, (edit.end - edit.start) * 0.5);
    const total = duration || edit.end + pad;
    win = { a: Math.max(0, edit.start - pad), b: Math.min(total, edit.end + pad) };
  });
  const pct = (s: number) => ((s - win.a) / (win.b - win.a)) * 100;
  function timeAt(clientX: number) {
    const r = track!.getBoundingClientRect();
    return win.a + clamp((clientX - r.left) / r.width, 0, 1) * (win.b - win.a);
  }
  function dragHandle(e: PointerEvent, which: 'start' | 'end') {
    dragging = true;
    drag(e, () => {});
    const el = e.currentTarget as HTMLElement;
    const onMove = (m: PointerEvent) => {
      const s = timeAt(m.clientX);
      if (which === 'start') edit.start = Math.min(s, edit.end - 0.5);
      else edit.end = Math.max(s, edit.start + 0.5);
      seek(which === 'start' ? edit.start : edit.end);
    };
    const onUp = () => { dragging = false; el.removeEventListener('pointermove', onMove); el.removeEventListener('pointerup', onUp); };
    el.addEventListener('pointermove', onMove);
    el.addEventListener('pointerup', onUp);
  }

  // ---- words ----
  function setWord(w: any, text: string) {
    w.text = text;
    if (text === w.original) delete edit.text_overrides[w.key];
    else edit.text_overrides[w.key] = text;
  }

  // ---- actions ----
  async function renderPreview() {
    error = null;
    try {
      previewPath = await task('render_preview', { jobId, clipId }, (p) => (progress = p));
      previewStamp = Date.now();
      showPreview = true;
    } catch (e) {
      error = toError(e);
    }
    progress = null;
  }
  async function resetEdit() {
    if (!confirm('Discard all manual changes to this clip?')) return;
    const p = await call<any>('reset_edit', { jobId, clipId });
    lastSaved = JSON.stringify(p.edit);
    edit = p.edit;
    apply(p);
    seek(edit.start);
  }
  async function exportThis() {
    const s = await call<any>('get_settings');
    const dir = await open({ directory: true, defaultPath: s.output_dir || undefined });
    if (!dir) return;
    error = null;
    try {
      const r = await task<any>('export_clips', { jobId, clipIds: [clipId], outDir: dir, formats: { mp4: true, srt: true, clipproj: true, fcpxml: false, capcut: false } }, (p) => (progress = p));
      call('reveal', { path: r.dir });
    } catch (e) {
      error = toError(e);
    }
    progress = null;
  }

  function onKey(e: KeyboardEvent) {
    if (e.code === 'Space' && !(e.target instanceof HTMLInputElement) && !(e.target instanceof HTMLTextAreaElement)) {
      e.preventDefault();
      togglePlay();
    }
  }
</script>

<svelte:window onkeydown={onKey} />

<div class="row">
  <button onclick={onback}>← Clips</button>
  <h1 style="margin:0">Clip {clipId + 1}</h1>
  <span class="small muted">{savedNote}</span>
</div>
<ErrorBox {error} onclose={() => (error = null)} />

{#if edit}
  <div class="layout">
    <div class="col">
      <div role="presentation" class="frame" style="width:{frameW}px;height:{frameH}px" onpointerdown={dragCrop} class:croppable={portrait}>
        <!-- svelte-ignore a11y_media_has_caption -->
        <video bind:this={video} src={fileUrl(videoPath)} onloadedmetadata={onMeta} onseeked={() => (t = video!.currentTime)}
          style="width:{vid.w}px;height:{vid.h}px;left:{vid.left}px;top:{vid.top}px" preload="auto"></video>
        {#if edit.captions && lineNow}
          <div class="caption" dir="auto" style="top:{edit.caption.position * frameH}px;font-size:{capSize}px;color:{edit.caption.color};--o:{edit.caption.outline}">
            {#each lineNow as w}
              <span style={t >= w.start && (w === lineNow[lineNow.length - 1] || t < lineNow[lineNow.indexOf(w) + 1].start) ? `color:${edit.caption.highlight}` : ''}>{w.text}</span>{' '}
            {/each}
          </div>
        {/if}
        {#if edit.avatar.enabled && avatarImg}
          <div role="presentation" class="avatar" style="left:{av.left}px;top:{av.top}px;width:{av.w}px;height:{av.h}px" onpointerdown={dragAvatar}>
            <img src={fileUrl(avatarImg)} alt="" draggable="false" onload={(e) => { const i = e.currentTarget as HTMLImageElement; imgRatio = i.naturalWidth / i.naturalHeight; }} />
            <div role="presentation" class="handle" onpointerdown={resizeAvatar}></div>
          </div>
        {/if}
      </div>
      {#if portrait}<span class="small muted">Drag the picture sideways to move the 9:16 crop. Drag the character to move it; corner to resize.</span>{/if}

      <div class="row">
        <button onclick={togglePlay} style="width:80px">{playing ? 'Pause' : 'Play'}</button>
        <span class="small">{fmtTime(t)}</span>
        <span class="grow"></span>
        <span class="small muted">length {(edit.end - edit.start).toFixed(1)} s</span>
      </div>
      <div role="presentation" class="timeline" bind:this={track} onpointerdown={(e) => seek(timeAt(e.clientX))}>
        <div class="sel" style="left:{pct(edit.start)}%;width:{pct(edit.end) - pct(edit.start)}%"></div>
        <div role="presentation" class="h" style="left:{pct(edit.start)}%" onpointerdown={(e) => dragHandle(e, 'start')}></div>
        <div role="presentation" class="h" style="left:{pct(edit.end)}%" onpointerdown={(e) => dragHandle(e, 'end')}></div>
        <div class="ph" style="left:{pct(t)}%"></div>
      </div>
      <div class="row small muted"><span>{fmtTime(win.a)}</span><span class="grow"></span><span>{fmtTime(win.b)}</span></div>
      <div class="row">
        <label>Start (s) <input type="number" step="0.1" min="0" value={edit.start.toFixed(2)} onchange={(e) => { edit.start = Math.max(0, +(e.currentTarget as HTMLInputElement).value); seek(edit.start); }} style="width:110px" /></label>
        <label>End (s) <input type="number" step="0.1" value={edit.end.toFixed(2)} onchange={(e) => { edit.end = +(e.currentTarget as HTMLInputElement).value; seek(edit.end - 1); }} style="width:110px" /></label>
        <button onclick={() => (edit.start = t)}>Start = playhead</button>
        <button onclick={() => (edit.end = t)}>End = playhead</button>
      </div>
    </div>

    <div class="col side">
      <section class="panel col">
        <h3>Format</h3>
        <div class="row">
          <label><input type="radio" bind:group={edit.aspect} value="9:16" /> 9:16 vertical</label>
          <label><input type="radio" bind:group={edit.aspect} value="16:9" /> 16:9 original</label>
        </div>
        <div class="row">
          <label><input type="checkbox" bind:checked={edit.captions} /> Captions</label>
          <label><input type="checkbox" bind:checked={edit.avatar.enabled} /> Character</label>
          <select bind:value={edit.avatar.pack} disabled={!edit.avatar.enabled}>
            {#each packs as p}<option value={p}>{p}</option>{/each}
          </select>
        </div>
      </section>

      <section class="panel col">
        <h3>Captions <span class="small muted" style="text-transform:none">— edit words; timings stay. Empty = remove word.</span></h3>
        <div class="words">
          {#each words as w (w.key)}
            <span class="word" class:changed={w.text !== w.original} class:now={t >= w.start && t < w.end}>
              <button class="link small" title="Jump here" onclick={() => seek(w.start)}>{fmtTime(w.start)}</button>
              <input dir="auto" value={w.text} oninput={(e) => setWord(w, (e.currentTarget as HTMLInputElement).value)} size={Math.max(3, w.text.length)} />
            </span>
          {:else}
            <span class="muted small">No speech in this range.</span>
          {/each}
        </div>
      </section>

      <section class="panel col">
        <div class="row">
          <button class="primary" onclick={renderPreview} disabled={!!progress}>Render preview</button>
          <button onclick={exportThis} disabled={!!progress}>Export this clip…</button>
          <span class="grow"></span>
          <button onclick={resetEdit}>Reset to auto</button>
        </div>
        <Busy p={progress} />
        {#if previewPath && !showPreview}<button class="link small" onclick={() => (showPreview = true)}>Show last preview</button>{/if}
      </section>
    </div>
  </div>

  {#if showPreview && previewPath}
    <div role="presentation" class="modal" onpointerdown={() => (showPreview = false)}>
      <div role="presentation" class="panel col" onpointerdown={(e) => e.stopPropagation()}>
        <div class="row"><strong class="grow">Preview (low resolution)</strong><button onclick={() => (showPreview = false)}>Close</button></div>
        <!-- svelte-ignore a11y_media_has_caption -->
        <video src={fileUrl(previewPath) + '?v=' + previewStamp} controls autoplay style="max-height:75vh;max-width:80vw"></video>
      </div>
    </div>
  {/if}
{/if}

<style>
  .layout { display: grid; grid-template-columns: auto 1fr; gap: 18px; align-items: start; }
  .frame { position: relative; overflow: hidden; background: #000; border-radius: 6px; user-select: none; }
  .frame.croppable { cursor: ew-resize; }
  .frame video { position: absolute; pointer-events: none; }
  .caption {
    position: absolute; left: 4%; right: 4%; transform: translateY(-50%); text-align: center; font-weight: 700;
    font-family: "Noto Sans", "Noto Sans Arabic", "Segoe UI", sans-serif; pointer-events: none; line-height: 1.15;
    text-shadow: 0 0 3px var(--o), 0 0 3px var(--o), 0 0 3px var(--o), 0 0 3px var(--o);
  }
  .avatar { position: absolute; cursor: move; outline: 1px dashed rgba(255,255,255,.5); }
  .avatar img { width: 100%; height: 100%; pointer-events: none; }
  .avatar .handle { position: absolute; right: -6px; bottom: -6px; width: 14px; height: 14px; background: var(--accent); border-radius: 3px; cursor: nwse-resize; }
  .timeline { position: relative; height: 36px; background: var(--panel2); border-radius: 6px; cursor: pointer; }
  .timeline .sel { position: absolute; top: 0; bottom: 0; background: rgba(255,212,0,.25); border: 1px solid var(--accent); }
  .timeline .h { position: absolute; top: -4px; bottom: -4px; width: 12px; margin-left: -6px; background: var(--accent); border-radius: 4px; cursor: ew-resize; }
  .timeline .ph { position: absolute; top: 0; bottom: 0; width: 2px; background: #fff; pointer-events: none; }
  .side { min-width: 360px; }
  .words { display: flex; flex-wrap: wrap; gap: 6px; max-height: 340px; overflow: auto; }
  .word { display: inline-flex; flex-direction: column; gap: 1px; }
  .word input { padding: 3px 5px; }
  .word.changed input { border-color: var(--accent); }
  .word.now input { background: #2d2a12; }
  .modal { position: fixed; inset: 0; background: rgba(0,0,0,.7); display: grid; place-items: center; z-index: 10; }
</style>
