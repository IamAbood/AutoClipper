<script lang="ts">
  import { open } from '@tauri-apps/plugin-dialog';
  import { call, task, toError, fmtTime, type ApiError, type Progress } from './lib/api';
  import Busy from './lib/Busy.svelte';
  import ErrorBox from './lib/ErrorBox.svelte';

  let { id, onedit, ondeleted }: { id: string; onedit: (clip: number) => void; ondeleted: () => void } = $props();

  async function deleteJob() {
    if (!confirm(`Delete "${data.job.title}"?\n\nThis removes the downloaded video, transcript and clip edits. Files you already exported are kept.`)) return;
    try {
      await call('delete_job', { id });
      ondeleted();
    } catch (e) {
      error = toError(e);
    }
  }

  let data = $state<any>(null);
  let error = $state<ApiError | null>(null);
  let progress = $state<Progress | null>(null);
  let selected = $state<Record<number, boolean>>({});
  let count = $state(5);
  let language = $state('auto');
  let outDir = $state('');
  let formats = $state({ mp4: true, srt: true, clipproj: true, fcpxml: false, capcut: false, thumbnail: false });
  let exported = $state<any>(null);
  let learned = $state('');
  let query = $state('');
  let hits = $state<any[] | null>(null);
  let off = $state<string[]>([]);
  let copied = $state('');

  function copy(text: string) {
    navigator.clipboard.writeText(text);
    copied = text;
    setTimeout(() => (copied = ''), 1500);
  }
  /** YouTube chapter timestamps: 0:00, 12:34, 1:02:03. */
  function ytTime(s: number) {
    const h = Math.floor(s / 3600), m = Math.floor((s % 3600) / 60), x = Math.floor(s % 60);
    return (h ? `${h}:${String(m).padStart(2, '0')}` : `${m}`) + ':' + String(x).padStart(2, '0');
  }
  const chapterText = $derived((data?.chapters ?? []).map((c: any) => `${ytTime(c.start)} ${c.title}`).join('\n'));

  const COLORS: Record<string, string> = {
    loudness: '#ffd400', chat: '#5ad19a', keywords: '#6aa7ff', heatmap: '#ff8a5c', speech_rate: '#c58aff', reactions: '#ff6fae',
  };
  const LABELS: Record<string, string> = {
    loudness: 'Loudness', chat: 'Chat', keywords: 'Keywords', heatmap: 'Most replayed', speech_rate: 'Fast/loud speech', reactions: 'Reactions',
  };
  const MOODS: Record<string, string> = { funny: '😂 funny', hype: '🔥 hype', shocking: '😱 shocking' };

  async function load() {
    try {
      data = await call('get_job', { id });
      const s = await call<any>('get_settings');
      count = data.options?.count ?? s.clip_count;
      language = data.options?.language ?? s.language;
      off = data.options?.off ?? [];
      outDir = s.output_dir;
      const prev = selected;
      selected = Object.fromEntries((data.candidates?.candidates ?? []).map((c: any) => [c.id, prev[c.id] ?? c.feedback >= 0]));
    } catch (e) {
      error = toError(e);
    }
  }
  load();

  // Rough picks get replaced when speech recognition finishes: check back every 10 s.
  $effect(() => {
    if (!data?.candidates?.preliminary) return;
    const iv = setInterval(load, 10000);
    return () => clearInterval(iv);
  });

  const range = (clip: number) => data.edits.find((e: any) => e.clip_id === clip);
  const maxContribution = $derived(
    Math.max(0.01, ...(data?.candidates?.candidates ?? []).flatMap((c: any) => c.breakdown.map((b: any) => b.contribution))),
  );
  const rough = $derived(!!data?.candidates?.preliminary);

  async function rerun() {
    error = null;
    try {
      await task('reprocess_job', { id, count, language, off }, (p) => (progress = p));
      await load();
    } catch (e) {
      error = toError(e);
    }
    progress = null;
  }

  async function vote(c: any, v: number) {
    const next = c.feedback === v ? 0 : v;
    try {
      const w = await call<any>('clip_feedback', { jobId: id, clipId: c.id, vote: next });
      c.feedback = next;
      if (next < 0) selected[c.id] = false;
      learned = 'Clipper adjusted its signal weights: ' + Object.entries(w).map(([k, x]) => `${LABELS[k] ?? k} ×${(x as number).toFixed(2)}`).join(' · ');
    } catch (e) {
      error = toError(e);
    }
  }

  async function search() {
    error = null;
    try {
      hits = await call('search_transcript', { id, query });
    } catch (e) {
      error = toError(e);
    }
  }
  async function makeClip(h: any) {
    try {
      const clip = await call<number>('add_clip', { jobId: id, start: Math.max(0, h.start - 2), end: h.end + 1.5, why: `search “${query.trim()}”` });
      onedit(clip);
    } catch (e) {
      error = toError(e);
    }
  }

  async function pickDir() {
    const d = await open({ directory: true, defaultPath: outDir || undefined });
    if (d) outDir = d as string;
  }

  const chosen = () => Object.entries(selected).filter(([, v]) => v).map(([k]) => Number(k));

  async function doExport(all = false) {
    error = null;
    exported = null;
    if (all) {
      formats = { mp4: true, srt: true, clipproj: true, fcpxml: true, capcut: true, thumbnail: true };
      selected = Object.fromEntries(data.candidates.candidates.map((c: any) => [c.id, true]));
    }
    try {
      exported = await task('export_clips', { jobId: id, clipIds: chosen(), outDir, formats }, (p) => (progress = p));
    } catch (e) {
      error = toError(e);
    }
    progress = null;
  }

  async function doCompilation() {
    error = null;
    exported = null;
    try {
      exported = await task('export_compilation', { jobId: id, clipIds: chosen(), outDir }, (p) => (progress = p));
    } catch (e) {
      error = toError(e);
    }
    progress = null;
  }

  const anySelected = $derived(Object.values(selected).some(Boolean));
  const nSelected = $derived(Object.values(selected).filter(Boolean).length);
  const anyFormat = $derived(Object.values(formats).some(Boolean));
</script>

<ErrorBox {error} onclose={() => (error = null)} />

{#if data}
  <section class="panel col">
    <div class="row">
      <h1 class="grow" style="margin:0">{data.job.title}</h1>
      <button onclick={() => call('reveal', { path: data.dir })}>Open folder</button>
      <button onclick={deleteJob} disabled={!!progress}>Delete job</button>
    </div>
    <div class="small muted">{data.job.extractor} · {fmtTime(data.job.duration)} · {#if data.job.url.startsWith('http')}<a href={data.job.url} target="_blank">{data.job.url}</a>{:else}{data.job.url}{/if}</div>
    <div class="row">
      <label>Clips <input type="number" min="1" max="50" bind:value={count} style="width:70px" /></label>
      <label>Language
        <select bind:value={language}>
          <option value="auto">Auto-detect</option><option value="en">English</option><option value="ar">Arabic</option>
        </select>
      </label>
      <button onclick={rerun} disabled={!!progress || rough}>{data.candidates ? 'Re-run analysis' : 'Continue processing'}</button>
      <span class="small muted">Re-running resets manual edits. The transcript is reused unless the language or model changed.</span>
    </div>
    <div class="row small">
      <span>Use for this video:</span>
      {#each Object.entries(LABELS) as [k, label]}
        <label><input type="checkbox" checked={!off.includes(k)} onchange={(e) => (off = (e.currentTarget as HTMLInputElement).checked ? off.filter((x) => x !== k) : [...off, k])} /> {label}</label>
      {/each}
      {#if off.length}<span class="muted">(click Re-run analysis to apply)</span>{/if}
    </div>
    <Busy p={progress} />
  </section>

  {#if rough}
    <div class="panel small" style="border-color:var(--accent)">
      <strong>Rough picks</strong> from loudness, chat and "most replayed" only. Speech recognition is still running; the final
      clips (with captions and keyword scoring) replace these automatically. Editing unlocks then.
    </div>
  {/if}

  {#if data.candidates}
    {#if data.candidates.missing.length}
      <div class="small muted">
        Signals not used: {data.candidates.missing.map((m: any) => `${LABELS[m[0]] ?? m[0]} (${m[1]})`).join(' · ')}
      </div>
    {/if}

    {#if data.has_transcript && !rough}
      <section class="panel col">
        <div class="row">
          <h2 class="grow" style="margin:0">Find a moment yourself</h2>
          <input placeholder="Word or phrase said in the video" bind:value={query} onkeydown={(e) => e.key === 'Enter' && query.trim() && search()} style="width:320px" dir="auto" />
          <button onclick={search} disabled={!query.trim()}>Search</button>
        </div>
        {#if hits}
          {#each hits as h}
            <div class="row hit">
              <button class="link small" onclick={() => makeClip(h)} title="Make a clip around this">{fmtTime(h.start)}</button>
              <span class="grow small" dir="auto">{h.text}</span>
              <button onclick={() => makeClip(h)}>Make clip</button>
            </div>
          {:else}
            <span class="small muted">Not said anywhere in this video.</span>
          {/each}
        {/if}
      </section>
    {/if}

    <div class="clips">
      {#each data.candidates.candidates as c (c.id)}
        {@const r = range(c.id) ?? c}
        <article class="panel col" class:down={c.feedback < 0}>
          <div class="row">
            <input type="checkbox" bind:checked={selected[c.id]} />
            <h2 style="margin:0">Clip {c.id + 1}</h2>
            <span class="tag">{fmtTime(r.start)} → {fmtTime(r.end)}</span>
            <span class="tag">{(r.end - r.start).toFixed(1)} s</span>
            {#each c.labels ?? [] as l}<span class="tag">{MOODS[l] ?? l}</span>{/each}
            <span class="grow"></span>
            {#if c.breakdown.length}
              <button class="vote" class:on={c.feedback > 0} title="Good pick: find more like this" onclick={() => vote(c, 1)}>👍</button>
              <button class="vote" class:on={c.feedback < 0} title="Bad pick: find fewer like this" onclick={() => vote(c, -1)}>👎</button>
            {/if}
            <button class="primary" onclick={() => onedit(c.id)} disabled={rough}>Edit</button>
          </div>
          {#if c.breakdown.length}
            <div class="breakdown">
              {#each c.breakdown as b}
                <span class="small">{LABELS[b.name] ?? b.name}</span>
                <div class="bar"><div style="width:{(b.contribution / maxContribution) * 100}%; background:{COLORS[b.name]}"></div></div>
                <span class="small muted">peak z {b.at_peak >= 0 ? '+' : ''}{b.at_peak.toFixed(1)} · ×{b.weight.toFixed(2)}</span>
              {/each}
            </div>
            <div class="small"><strong>Why it starts here:</strong> {c.start_reason}</div>
            <div class="small"><strong>Why it ends here:</strong> {c.end_reason}</div>
            <div class="small muted">Peak at {fmtTime(c.peak)} · detected event {fmtTime(c.event_start)}–{fmtTime(c.event_end)} · score {c.score.toFixed(2)}</div>
          {:else}
            <div class="small"><strong>{c.start_reason}</strong></div>
          {/if}
          {#if c.text}<blockquote dir="auto">{c.text.length > 280 ? c.text.slice(0, 280) + '…' : c.text}</blockquote>{/if}
          {#if data.ideas?.[c.id] && c.text}
            {@const idea = data.ideas[c.id]}
            <div class="small ideas">
              <strong>Title ideas</strong> <span class="muted">(click to copy)</span>
              {#each idea.titles as title}<button class="link idea" dir="auto" onclick={() => copy(title)}>{title}</button>{/each}
              <button class="link idea muted" dir="auto" onclick={() => copy(idea.hashtags.join(' '))}>{idea.hashtags.join(' ')}</button>
            </div>
          {/if}
        </article>
      {:else}
        <p class="muted">No interesting moments found (the score never rose above its baseline).</p>
      {/each}
    </div>
    {#if learned}<div class="small muted">{learned}</div>{/if}
    {#if copied}<div class="small" style="color:var(--good)">Copied: {copied}</div>{/if}

    {#if data.chapters?.length && !rough}
      <section class="panel col">
        <div class="row">
          <h2 class="grow" style="margin:0">Chapters</h2>
          <button onclick={() => copy(chapterText)}>Copy for YouTube description</button>
        </div>
        <span class="small muted">Where the topic changes, from the words used. Rename them before posting.</span>
        {#each data.chapters as ch}
          <div class="row small"><span class="tag">{ytTime(ch.start)}</span><span dir="auto">{ch.title}</span></div>
        {/each}
      </section>
    {/if}

    {#if !rough}
      <section class="panel col">
        <h2>Export selected clips</h2>
        <div class="row">
          <label><input type="checkbox" bind:checked={formats.mp4} /> MP4</label>
          <label><input type="checkbox" bind:checked={formats.srt} /> SRT captions</label>
          <label><input type="checkbox" bind:checked={formats.thumbnail} /> Thumbnail</label>
          <label><input type="checkbox" bind:checked={formats.clipproj} /> Clipper project</label>
          <label><input type="checkbox" bind:checked={formats.fcpxml} /> Premiere / Resolve (XML)</label>
          <label><input type="checkbox" bind:checked={formats.capcut} /> CapCut kit</label>
        </div>
        <div class="row">
          <input class="grow" bind:value={outDir} placeholder="Output folder" />
          <button onclick={pickDir}>Choose…</button>
          <button class="primary" disabled={!outDir || !anySelected || !anyFormat || !!progress} onclick={() => doExport()}>Export</button>
          <button disabled={!outDir || !!progress} onclick={() => doExport(true)} title="Every clip, every format">Export everything</button>
          <button disabled={!outDir || nSelected < 2 || !!progress} onclick={doCompilation} title="Selected clips joined into one video with crossfades">Make compilation</button>
        </div>
        {#if exported}
          <div class="row small" style="color:var(--good)">
            Exported {exported.files.length} item(s).
            <button class="link" onclick={() => call('reveal', { path: exported.dir })}>Show in folder</button>
          </div>
        {/if}
      </section>
    {/if}
  {/if}
{:else if !error}
  <p class="muted">Loading…</p>
{/if}

<style>
  .clips { display: grid; grid-template-columns: repeat(auto-fill, minmax(460px, 1fr)); gap: 14px; }
  .breakdown { display: grid; grid-template-columns: 120px 1fr 150px; gap: 4px 10px; align-items: center; }
  blockquote { margin: 0; padding: 6px 10px; border-left: 3px solid var(--line); color: var(--muted); font-size: 13px; }
  a { color: var(--muted); }
  .down { opacity: .55; }
  .vote { padding: 2px 6px; opacity: .5; }
  .vote.on { opacity: 1; border-color: var(--accent); }
  .ideas { display: flex; flex-wrap: wrap; gap: 4px 10px; align-items: baseline; }
  .idea { text-align: left; }
  .hit { border-top: 1px solid var(--line); padding-top: 4px; }
</style>
