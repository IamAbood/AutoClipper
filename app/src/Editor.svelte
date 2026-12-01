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
  let platform = $state('');
  let presets = $state<any[]>([]);
  let presetSel = $state('');
  // What a style preset carries (not the clip's range, words or crop path).
  const STYLE = ['aspect', 'layout', 'cam', 'split_top', 'captions', 'caption', 'avatar', 'zoom_punch', 'music', 'music_volume', 'cut_silence'];

  let video = $state<HTMLVideoElement>();
  let t = $state(0);
  let playing = $state(false);
  let vw = $state(16);
  let vh = $state(9);
  let imgRatio = $state(1);

  const splitTop = () => clamp(edit?.split_top ?? 0.4, 0.2, 0.8);
  const VIEWS: Record<string, string> = { both: 'Both', top: 'Top person only', bottom: 'Bottom person only' };
  /** Who's on screen at source time s (split layout): the last mark at or before s. */
  function viewAt(s: number): string {
    let v = 'both';
    for (const k of [...(edit?.shots ?? [])].sort((a: any, b: any) => a.t - b.t)) if (k.t <= s + 1e-6) v = k.view;
    return v;
  }
  function markShot(view: string) {
    const at = Math.round(t * 100) / 100;
    edit.shots = [...edit.shots.filter((k: any) => Math.abs(k.t - at) > 0.05), { t: at, view }].sort((a: any, b: any) => a.t - b.t);
  }
  // Safe areas: where each app's buttons/labels cover the video (fractions of the frame).
  const PLATFORMS: Record<string, { name: string; max: number; cap: number; top: number; bottom: number; right: number }> = {
    tiktok: { name: 'TikTok', max: 600, cap: 0.62, top: 0.1, bottom: 0.22, right: 0.14 },
    shorts: { name: 'YouTube Shorts', max: 180, cap: 0.65, top: 0.08, bottom: 0.2, right: 0.13 },
    reels: { name: 'Instagram Reels', max: 180, cap: 0.62, top: 0.1, bottom: 0.24, right: 0.12 },
  };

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
      presets = (await call<any>('get_settings')).presets ?? [];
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
  const clamp = (v: number, a: number, b: number) => Math.min(Math.max(v, a), b);
  /** Crop position at source time s: the auto-follow path when set, else the fixed crop. */
  function cropAt(s: number) {
    const f = edit.follow as [number, number][];
    if (!f?.length) return edit.crop_x;
    const i = f.findIndex((k) => k[0] > s);
    if (i === 0) return f[0][1];
    if (i < 0) return f[f.length - 1][1];
    const [a, b] = [f[i - 1], f[i]];
    return a[1] + ((b[1] - a[1]) * (s - a[0])) / Math.max(b[0] - a[0], 1e-6);
  }
  const split = $derived(edit?.layout === 'split');
  const blur = $derived(edit?.layout === 'blur');
  const portrait = $derived(edit?.aspect === '9:16' || split || blur);
  const frameH = $derived(portrait ? 600 : 420);
  const frameW = $derived(portrait ? (frameH * 9) / 16 : (frameH * vw) / vh);
  const cropNow = $derived(edit ? cropAt(t) : 0.5);
  const vid = $derived.by(() => {
    if (!portrait) return { w: frameW, h: frameH, left: 0, top: 0 };
    if (vw / vh > 9 / 16) {
      const w = (frameH * vw) / vh;
      return { w, h: frameH, left: -cropNow * (w - frameW), top: 0 };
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

  // ---- split layout: drawn on canvases from the (hidden) video ----
  let cv = $state<HTMLCanvasElement>();
  let camCv = $state<HTMLCanvasElement>();
  const CAM_W = 320;
  function camRect(sw: number, sh: number, top: number, fw: number) {
    const cw = clamp(edit.cam.w * sw, 16, sw);
    const ch = Math.min((cw * top) / fw, sh);
    return { x: clamp(edit.cam.x * sw, 0, sw - cw), y: clamp(edit.cam.y * sh, 0, Math.max(sh - ch, 0)), w: cw, h: ch };
  }
  function drawSplit() {
    if (!video || !video.videoWidth) return;
    const sw = video.videoWidth, sh = video.videoHeight;
    const top = Math.round(frameH * splitTop()), bot = frameH - top;
    const cam = camRect(sw, sh, top, frameW);
    const c = cv?.getContext('2d');
    if (c) {
      const r = frameW / bot;
      const [gw, gh] = sw / sh > r ? [sh * r, sh] : [sw, sw / r];
      const gx = (sw - gw) * cropAt(video.currentTime);
      const view = viewAt(video.currentTime);
      if (view === 'top') {
        // Same zoom as the top panel, full 9:16 frame, centred on the box (mirrors the renderer).
        const fh = Math.min((cam.w * frameH) / frameW, sh), fw = (fh * frameW) / frameH;
        const fx = clamp(cam.x + cam.w / 2 - fw / 2, 0, sw - fw), fy = clamp(cam.y + cam.h / 2 - fh / 2, 0, Math.max(sh - fh, 0));
        c.drawImage(video, fx, fy, fw, fh, 0, 0, frameW, frameH);
      } else if (view === 'bottom') {
        const bw = Math.min((gh * frameW) / frameH, gw);
        c.drawImage(video, clamp(gx + (gw - bw) / 2, 0, sw - bw), (sh - gh) / 2, bw, gh, 0, 0, frameW, frameH);
      } else {
        c.drawImage(video, cam.x, cam.y, cam.w, cam.h, 0, 0, frameW, top);
        c.drawImage(video, gx, (sh - gh) / 2, gw, gh, 0, top, frameW, bot);
      }
    }
    const k = camCv?.getContext('2d');
    if (k && camCv) {
      const s = CAM_W / sw;
      k.drawImage(video, 0, 0, camCv.width, camCv.height);
      k.strokeStyle = '#ffd400';
      k.lineWidth = 2;
      k.strokeRect(cam.x * s, cam.y * s, cam.w * s, cam.h * s);
      k.fillStyle = '#ffd400';
      k.fillRect((cam.x + cam.w) * s - 7, (cam.y + cam.h) * s - 7, 10, 10);
    }
  }
  /** Whole picture fitted into 9:16 over a blurred, zoomed copy (mirrors the renderer). */
  function drawBlur() {
    const c = cv?.getContext('2d');
    if (!c || !video?.videoWidth) return;
    const sw = video.videoWidth, sh = video.videoHeight;
    const cover = Math.max(frameW / sw, frameH / sh), fit = Math.min(frameW / sw, frameH / sh);
    c.filter = 'blur(12px)';
    c.drawImage(video, (frameW - sw * cover) / 2, (frameH - sh * cover) / 2, sw * cover, sh * cover);
    c.filter = 'none';
    c.drawImage(video, (frameW - sw * fit) / 2, (frameH - sh * fit) / 2, sw * fit, sh * fit);
  }
  $effect(() => {
    if (!split && !blur) return;
    let alive = true;
    const loop = () => { if (!alive) return; if (blur) drawBlur(); else drawSplit(); requestAnimationFrame(loop); };
    loop();
    return () => { alive = false; };
  });
  function camDrag(e: PointerEvent) {
    if (!video?.videoWidth) return;
    const r = (e.currentTarget as HTMLElement).getBoundingClientRect();
    const s = CAM_W / video.videoWidth;
    const top = Math.round(frameH * splitTop());
    const cam = camRect(video.videoWidth, video.videoHeight, top, frameW);
    const px = (e.clientX - r.left) / s, py = (e.clientY - r.top) / s;
    const onHandle = Math.abs(px - (cam.x + cam.w)) < 14 / s && Math.abs(py - (cam.y + cam.h)) < 14 / s;
    const { x: x0, y: y0, w: w0 } = edit.cam;
    drag(e, (dx, dy) => {
      if (onHandle) edit.cam.w = clamp(w0 + dx / s / video!.videoWidth, 0.05, 1);
      else { edit.cam.x = clamp(x0 + dx / s / video!.videoWidth, 0, 1); edit.cam.y = clamp(y0 + dy / s / video!.videoHeight, 0, 1); }
    });
  }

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
    if (!portrait || blur) return;
    const span = split ? frameW * 2 : vid.w - frameW;
    if (span <= 0) return;
    edit.follow = []; // dragging takes over from auto-follow
    const c0 = edit.crop_x;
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
  const isNow = (w: any, l: any[]) => t >= w.start && (w === l[l.length - 1] || t < l[l.indexOf(w) + 1].start);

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

  // ---- format helpers ----
  function setLayout(l: string) {
    edit.layout = l;
    if (l !== 'single') edit.aspect = '9:16';
  }
  async function savePreset() {
    const name = prompt('Name for this style (layout, captions, character, music…)', presetSel || '')?.trim();
    if (!name) return;
    try {
      const s = await call<any>('get_settings');
      const style = JSON.stringify(Object.fromEntries(STYLE.map((k) => [k, edit[k]])));
      s.presets = [...(s.presets ?? []).filter((p: any) => p.name !== name), { name, style }];
      presets = (await call<any>('save_settings', { settings: s })).presets;
      presetSel = name;
    } catch (e) {
      error = toError(e);
    }
  }
  function applyPreset(name: string) {
    presetSel = name;
    const p = presets.find((x) => x.name === name);
    if (p) Object.assign(edit, JSON.parse(p.style));
  }
  async function deletePreset() {
    if (!presetSel || !confirm(`Delete the style "${presetSel}"?`)) return;
    const s = await call<any>('get_settings');
    s.presets = (s.presets ?? []).filter((p: any) => p.name !== presetSel);
    presets = (await call<any>('save_settings', { settings: s })).presets;
    presetSel = '';
  }
  function usePlatform(key: string) {
    platform = key;
    if (!key) return;
    const p = PLATFORMS[key];
    edit.aspect = '9:16';
    edit.end = Math.min(edit.end, edit.start + p.max);
    edit.caption.position = p.cap;
    edit.avatar.x = Math.min(edit.avatar.x, 1 - p.right - edit.avatar.scale * 0.3);
    edit.avatar.y = Math.min(edit.avatar.y, 1 - p.bottom - edit.avatar.scale * 0.5);
  }
  const safe = $derived(platform ? PLATFORMS[platform] : null);

  async function autoFollow() {
    error = null;
    try {
      edit.follow = await task<any>('follow_clip', { edit: JSON.parse(JSON.stringify(edit)) }, (p) => (progress = p));
      if (!edit.follow.length) error = { message: 'Nothing to follow: the whole picture already fits this format.', detail: null } as any;
    } catch (e) {
      error = toError(e);
    }
    progress = null;
  }
  async function pickMusic() {
    const f = await open({ filters: [{ name: 'Music', extensions: ['mp3', 'wav', 'm4a', 'aac', 'ogg', 'flac', 'opus'] }] });
    if (f) edit.music = f as string;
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
      const r = await task<any>('export_clips', { jobId, clipIds: [clipId], outDir: dir, formats: { mp4: true, srt: true, clipproj: true, fcpxml: false, capcut: false, thumbnail: true } }, (p) => (progress = p));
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
          style="width:{vid.w}px;height:{vid.h}px;left:{vid.left}px;top:{vid.top}px;opacity:{split || blur ? 0 : 1}" preload="auto"></video>
        {#if split || blur}<canvas bind:this={cv} width={frameW} height={frameH} class="splitcv"></canvas>{/if}
        {#if edit.title.trim()}
          <div class="title" dir="auto" style="font-size:{capSize * 0.85}px">{edit.title}</div>
        {/if}
        {#if edit.captions && lineNow}
          <div class="caption" class:boxed={edit.caption.animation === 'box'} dir="auto"
            style="top:{edit.caption.position * frameH}px;font-size:{capSize}px;color:{edit.caption.color};--o:{edit.caption.outline}">
            {#each lineNow as w}
              <span class:pop={isNow(w, lineNow) && (edit.caption.animation === 'pop' || edit.caption.animation === 'bounce')}
                style={isNow(w, lineNow) ? `color:${edit.caption.highlight}` : ''}>{w.text}</span>{#if w.emoji}{' '}{w.emoji}{/if}{' '}
            {/each}
          </div>
        {/if}
        {#if edit.avatar.enabled && avatarImg}
          <div role="presentation" class="avatar" style="left:{av.left}px;top:{av.top}px;width:{av.w}px;height:{av.h}px" onpointerdown={dragAvatar}>
            <img src={fileUrl(avatarImg)} alt="" draggable="false" onload={(e) => { const i = e.currentTarget as HTMLImageElement; imgRatio = i.naturalWidth / i.naturalHeight; }} />
            <div role="presentation" class="handle" onpointerdown={resizeAvatar}></div>
          </div>
        {/if}
        {#if safe}
          <div class="unsafe" style="left:0;right:0;top:0;height:{safe.top * 100}%"></div>
          <div class="unsafe" style="left:0;right:0;bottom:0;height:{safe.bottom * 100}%"></div>
          <div class="unsafe" style="right:0;top:{safe.top * 100}%;bottom:{safe.bottom * 100}%;width:{safe.right * 100}%"></div>
        {/if}
      </div>
      {#if portrait && !blur}<span class="small muted">Drag the picture sideways to move the crop{split ? ' (gameplay part)' : ''}. Drag the character to move it; corner to resize.{safe ? ' Red areas get covered by ' + safe.name + ' buttons.' : ''}</span>{/if}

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
        {#if split}{#each edit.shots as k}<div class="shot" style="left:{pct(k.t)}%" title={VIEWS[k.view]}></div>{/each}{/if}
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
          <label><input type="radio" checked={edit.layout === 'single' && edit.aspect === '9:16'} onchange={() => { setLayout('single'); edit.aspect = '9:16'; }} /> 9:16 vertical</label>
          <label><input type="radio" checked={blur} onchange={() => setLayout('blur')} /> 9:16 whole picture, blurred background</label>
          <label><input type="radio" checked={split} onchange={() => setLayout('split')} /> 9:16 split (two people, or facecam + game)</label>
          <label><input type="radio" checked={edit.layout === 'single' && edit.aspect === '16:9'} onchange={() => { setLayout('single'); edit.aspect = '16:9'; }} /> 16:9 original</label>
        </div>
        {#if split}
          <span class="small muted">Drag the yellow box onto the top person (or facecam); drag its corner to resize. Drag the main picture sideways for the bottom person.</span>
          <label class="row">Top part size <input type="range" min="0.2" max="0.8" step="0.05" bind:value={edit.split_top} />
            <span class="small">{Math.round(splitTop() * 100)}% / {Math.round((1 - splitTop()) * 100)}%</span>
            <button class="link small" onclick={() => (edit.split_top = 0.5)}>50/50</button></label>
          <canvas bind:this={camCv} class="campick" width={CAM_W} height={Math.round((CAM_W * vh) / vw)} onpointerdown={camDrag}></canvas>
          <div class="col shots">
            <span class="small"><strong>Who's on screen</strong> — move the playhead, then pick what shows from there on:</span>
            <div class="row">
              {#each Object.entries(VIEWS) as [v, label]}
                <button class:primary={viewAt(t) === v} onclick={() => markShot(v)}>{label}</button>
              {/each}
            </div>
            {#each edit.shots as k, i}
              <div class="row small">
                <button class="link" onclick={() => seek(k.t)}>{fmtTime(k.t)}</button>
                <span class="grow">→ {VIEWS[k.view]}</span>
                <button class="link" onclick={() => edit.shots.splice(i, 1)}>Remove</button>
              </div>
            {:else}
              <span class="small muted">No marks: both people are shown the whole clip.</span>
            {/each}
          </div>
        {/if}
        {#if portrait}
          <div class="row" class:hidden={blur}>
            <button onclick={autoFollow} disabled={!!progress}>Auto-follow action</button>
            {#if edit.follow.length}<span class="tag">following</span><button class="link small" onclick={() => (edit.follow = [])}>Stop following</button>{/if}
          </div>
          <div class="row">
            <span class="small">Platform</span>
            <select value={platform} onchange={(e) => usePlatform((e.currentTarget as HTMLSelectElement).value)}>
              <option value="">None</option>
              {#each Object.entries(PLATFORMS) as [k, p]}<option value={k}>{p.name}</option>{/each}
            </select>
            {#if safe}<span class="small muted">max {safe.max / 60} min</span>{/if}
          </div>
        {/if}
        <div class="row">
          <label><input type="checkbox" bind:checked={edit.captions} /> Captions</label>
          <label><input type="checkbox" bind:checked={edit.zoom_punch} /> Zoom on loud hits</label>
          <label title="Pauses are cut out when the clip is rendered (not in this live view)"><input type="checkbox" bind:checked={edit.cut_silence} /> Cut pauses</label>
          <label><input type="checkbox" bind:checked={edit.avatar.enabled} /> Character</label>
          <select bind:value={edit.avatar.pack} disabled={!edit.avatar.enabled}>
            {#each packs as p}<option value={p}>{p}</option>{/each}
          </select>
        </div>
        <label class="row">Hook text <input class="grow" dir="auto" bind:value={edit.title} placeholder="Shown at the top, e.g. “He did NOT expect that”" /></label>
        <div class="row">
          <label>Caption style
            <select bind:value={edit.caption.animation}>
              <option value="none">Classic</option><option value="pop">Pop</option><option value="bounce">Bounce</option><option value="box">Boxed</option>
            </select>
          </label>
          <label><input type="checkbox" bind:checked={edit.caption.emoji} /> Emoji on keywords</label>
        </div>
        <div class="row">
          <span class="small">Music</span>
          {#if edit.music}
            <span class="small grow ellipsis" title={edit.music}>{edit.music.split(/[\\/]/).pop()}</span>
            <input type="range" min="0" max="1" step="0.05" bind:value={edit.music_volume} title="Music volume" style="width:90px" />
            <button class="link small" onclick={() => (edit.music = '')}>Remove</button>
          {:else}
            <button onclick={pickMusic}>Add music…</button>
            <span class="small muted">quieter while people talk</span>
          {/if}
        </div>
      </section>

      <section class="panel col">
        <h3>Style presets</h3>
        <div class="row">
          <select value={presetSel} onchange={(e) => applyPreset((e.currentTarget as HTMLSelectElement).value)}>
            <option value="">{presets.length ? 'Apply a saved style…' : 'No saved styles yet'}</option>
            {#each presets as p}<option value={p.name}>{p.name}</option>{/each}
          </select>
          <button onclick={savePreset}>Save this style…</button>
          {#if presetSel}<button class="link small" onclick={deletePreset}>Delete</button>{/if}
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
  .splitcv { position: absolute; inset: 0; pointer-events: none; }
  .campick { width: 320px; border-radius: 4px; cursor: move; background: #000; }
  .caption {
    position: absolute; left: 4%; right: 4%; transform: translateY(-50%); text-align: center; font-weight: 700;
    font-family: "Noto Sans", "Noto Sans Arabic", "Segoe UI", sans-serif; pointer-events: none; line-height: 1.15;
    text-shadow: 0 0 3px var(--o), 0 0 3px var(--o), 0 0 3px var(--o), 0 0 3px var(--o);
  }
  .caption.boxed { text-shadow: none; }
  .caption.boxed span { background: var(--o); padding: 0 .15em; }
  .caption .pop { display: inline-block; transform: scale(1.15); }
  .title {
    position: absolute; left: 6%; right: 6%; top: 12%; transform: translateY(-50%); text-align: center; font-weight: 700;
    color: #fff; background: rgba(0,0,0,.85); padding: .15em .3em; border-radius: 4px; pointer-events: none;
    font-family: "Noto Sans", "Noto Sans Arabic", "Segoe UI", sans-serif;
  }
  .unsafe { position: absolute; background: rgba(255, 60, 60, .22); pointer-events: none; }
  .avatar { position: absolute; cursor: move; outline: 1px dashed rgba(255,255,255,.5); }
  .avatar img { width: 100%; height: 100%; pointer-events: none; }
  .avatar .handle { position: absolute; right: -6px; bottom: -6px; width: 14px; height: 14px; background: var(--accent); border-radius: 3px; cursor: nwse-resize; }
  .timeline { position: relative; height: 36px; background: var(--panel2); border-radius: 6px; cursor: pointer; }
  .timeline .sel { position: absolute; top: 0; bottom: 0; background: rgba(255,212,0,.25); border: 1px solid var(--accent); }
  .timeline .h { position: absolute; top: -4px; bottom: -4px; width: 12px; margin-left: -6px; background: var(--accent); border-radius: 4px; cursor: ew-resize; }
  .timeline .shot { position: absolute; top: 0; bottom: 0; width: 3px; margin-left: -1px; background: #6aa7ff; pointer-events: none; }
  .shots { border-top: 1px solid var(--line); padding-top: 6px; gap: 6px; }
  .timeline .ph { position: absolute; top: 0; bottom: 0; width: 2px; background: #fff; pointer-events: none; }
  .hidden { display: none; }
  .side { min-width: 360px; }
  .ellipsis { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; max-width: 180px; }
  .words { display: flex; flex-wrap: wrap; gap: 6px; max-height: 340px; overflow: auto; }
  .word { display: inline-flex; flex-direction: column; gap: 1px; }
  .word input { padding: 3px 5px; }
  .word.changed input { border-color: var(--accent); }
  .word.now input { background: #2d2a12; }
  .modal { position: fixed; inset: 0; background: rgba(0,0,0,.7); display: grid; place-items: center; z-index: 10; }
</style>
