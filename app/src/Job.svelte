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
  let formats = $state({ mp4: true, srt: true, clipproj: true, fcpxml: false, capcut: false });
  let exported = $state<any>(null);

  const COLORS: Record<string, string> = {
    loudness: '#ffd400', chat: '#5ad19a', keywords: '#6aa7ff', heatmap: '#ff8a5c', speech_rate: '#c58aff',
  };
  const LABELS: Record<string, string> = {
    loudness: 'Loudness', chat: 'Chat', keywords: 'Keywords', heatmap: 'Most replayed', speech_rate: 'Fast/loud speech',
  };

  async function load() {
    try {
      data = await call('get_job', { id });
      const s = await call<any>('get_settings');
      count = data.options?.count ?? s.clip_count;
      language = data.options?.language ?? s.language;
      outDir = s.output_dir;
      selected = Object.fromEntries((data.candidates?.candidates ?? []).map((c: any) => [c.id, true]));
    } catch (e) {
      error = toError(e);
    }
  }
  load();

  const range = (clip: number) => data.edits.find((e: any) => e.clip_id === clip);
  const maxContribution = $derived(
    Math.max(0.01, ...(data?.candidates?.candidates ?? []).flatMap((c: any) => c.breakdown.map((b: any) => b.contribution))),
  );

  async function rerun() {
    error = null;
    try {
      await task('reprocess_job', { id, count, language }, (p) => (progress = p));
      await load();
    } catch (e) {
      error = toError(e);
    }
    progress = null;
  }

  async function pickDir() {
    const d = await open({ directory: true, defaultPath: outDir || undefined });
    if (d) outDir = d as string;
  }

  async function doExport() {
    error = null;
    exported = null;
    const clipIds = Object.entries(selected).filter(([, v]) => v).map(([k]) => Number(k));
    try {
      exported = await task('export_clips', { jobId: id, clipIds, outDir, formats }, (p) => (progress = p));
    } catch (e) {
      error = toError(e);
    }
    progress = null;
  }

  const anySelected = $derived(Object.values(selected).some(Boolean));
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
    <div class="small muted">{data.job.extractor} · {fmtTime(data.job.duration)} · <a href={data.job.url} target="_blank">{data.job.url}</a></div>
    <div class="row">
      <label>Clips <input type="number" min="1" max="50" bind:value={count} style="width:70px" /></label>
      <label>Language
        <select bind:value={language}>
          <option value="auto">Auto-detect</option><option value="en">English</option><option value="ar">Arabic</option>
        </select>
      </label>
      <button onclick={rerun} disabled={!!progress}>{data.candidates ? 'Re-run analysis' : 'Continue processing'}</button>
      <span class="small muted">Re-running resets manual edits. The transcript is reused unless the language or model changed.</span>
    </div>
    <Busy p={progress} />
  </section>

  {#if data.candidates}
    {#if data.candidates.missing.length}
      <div class="small muted">
        Signals not used: {data.candidates.missing.map((m: any) => `${LABELS[m[0]] ?? m[0]} (${m[1]})`).join(' · ')}
      </div>
    {/if}

    <div class="clips">
      {#each data.candidates.candidates as c (c.id)}
        {@const r = range(c.id) ?? c}
        <article class="panel col">
          <div class="row">
            <input type="checkbox" bind:checked={selected[c.id]} />
            <h2 style="margin:0">Clip {c.id + 1}</h2>
            <span class="tag">{fmtTime(r.start)} → {fmtTime(r.end)}</span>
            <span class="tag">{(r.end - r.start).toFixed(1)} s</span>
            <span class="tag">{r.aspect ?? ''}</span>
            <span class="grow"></span>
            <span class="small muted">score {c.score.toFixed(2)}</span>
            <button class="primary" onclick={() => onedit(c.id)}>Edit</button>
          </div>
          <div class="breakdown">
            {#each c.breakdown as b}
              <span class="small">{LABELS[b.name] ?? b.name}</span>
              <div class="bar"><div style="width:{(b.contribution / maxContribution) * 100}%; background:{COLORS[b.name]}"></div></div>
              <span class="small muted">peak z {b.at_peak >= 0 ? '+' : ''}{b.at_peak.toFixed(1)} · ×{b.weight}</span>
            {/each}
          </div>
          <div class="small"><strong>Why it starts here:</strong> {c.start_reason}</div>
          <div class="small"><strong>Why it ends here:</strong> {c.end_reason}</div>
          <div class="small muted">Peak at {fmtTime(c.peak)} · detected event {fmtTime(c.event_start)}–{fmtTime(c.event_end)}</div>
          {#if c.text}<blockquote dir="auto">{c.text.length > 280 ? c.text.slice(0, 280) + '…' : c.text}</blockquote>{/if}
        </article>
      {:else}
        <p class="muted">No interesting moments found (the score never rose above its baseline).</p>
      {/each}
    </div>

    <section class="panel col">
      <h2>Export selected clips</h2>
      <div class="row">
        <label><input type="checkbox" bind:checked={formats.mp4} /> MP4</label>
        <label><input type="checkbox" bind:checked={formats.srt} /> SRT captions</label>
        <label><input type="checkbox" bind:checked={formats.clipproj} /> Clipper project</label>
        <label><input type="checkbox" bind:checked={formats.fcpxml} /> Premiere / Resolve (XML)</label>
        <label><input type="checkbox" bind:checked={formats.capcut} /> CapCut kit</label>
      </div>
      <div class="row">
        <input class="grow" bind:value={outDir} placeholder="Output folder" />
        <button onclick={pickDir}>Choose…</button>
        <button class="primary" disabled={!outDir || !anySelected || !anyFormat || !!progress} onclick={doExport}>Export</button>
      </div>
      {#if exported}
        <div class="row small" style="color:var(--good)">
          Exported {exported.files.length} item(s).
          <button class="link" onclick={() => call('reveal', { path: exported.dir })}>Show in folder</button>
        </div>
      {/if}
    </section>
  {/if}
{:else if !error}
  <p class="muted">Loading…</p>
{/if}

<style>
  .clips { display: grid; grid-template-columns: repeat(auto-fill, minmax(460px, 1fr)); gap: 14px; }
  .breakdown { display: grid; grid-template-columns: 120px 1fr 150px; gap: 4px 10px; align-items: center; }
  blockquote { margin: 0; padding: 6px 10px; border-left: 3px solid var(--line); color: var(--muted); font-size: 13px; }
  a { color: var(--muted); }
</style>
