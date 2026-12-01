<script lang="ts">
  import { open } from '@tauri-apps/plugin-dialog';
  import { call, task, toError, type ApiError, type Progress } from './lib/api';
  import Busy from './lib/Busy.svelte';
  import ErrorBox from './lib/ErrorBox.svelte';

  let { onclose }: { onclose: () => void } = $props();

  let s = $state<any>(null);
  let original = '';
  let models = $state<any[]>([]);
  let packs = $state<string[]>([]);
  let transcriptKw = $state('');
  let chatKw = $state('');
  let error = $state<ApiError | null>(null);
  let note = $state('');

  const kwToText = (l: any[]) => l.map((k) => `${k.text} = ${k.weight}`).join('\n');
  const textToKw = (t: string) =>
    t.split('\n').map((l) => l.trim()).filter(Boolean).map((l) => {
      const i = l.lastIndexOf('=');
      const w = i > 0 ? parseFloat(l.slice(i + 1)) : NaN;
      return i > 0 && isFinite(w) ? { text: l.slice(0, i).trim(), weight: w } : { text: l, weight: 1 };
    });

  function take(v: any) {
    s = v;
    original = JSON.stringify(v);
    transcriptKw = kwToText(v.transcript_keywords);
    chatKw = kwToText(v.chat_keywords);
  }

  async function load() {
    take(await call('get_settings'));
    models = await call('model_list');
    packs = await call('list_packs');
  }
  load();

  async function save() {
    error = null;
    try {
      s.transcript_keywords = textToKw(transcriptKw);
      s.chat_keywords = textToKw(chatKw);
      take(await call('save_settings', { settings: s }));
      note = 'Saved.';
    } catch (e) {
      error = toError(e);
    }
  }

  async function reset() {
    if (!confirm('Reset all settings to defaults? (Your data folder is kept.)')) return;
    take(await call('reset_settings'));
    note = 'Defaults restored.';
  }

  async function pick(field: 'output_dir') {
    const d = await open({ directory: true, defaultPath: s[field] || undefined });
    if (d) s[field] = d;
  }

  let status = $state<any>(null);
  let moving = $state<Progress | null>(null);
  call('setup_status').then((v) => (status = v));

  async function moveData() {
    const d = await open({ directory: true, defaultPath: status.data_dir });
    if (!d) return;
    if (!confirm(`Move all Clipper data to\n${d}\n\nClipper restarts when it's done.`)) return;
    error = null;
    try {
      await save();
      await task('set_data_dir', { path: d, moveExisting: true }, (p) => (moving = p));
      await call('restart_app');
    } catch (e) {
      error = toError(e);
    }
    moving = null;
  }

  async function importPack() {
    const d = await open({ directory: true });
    if (!d) return;
    try {
      const name = await call<string>('import_pack', { path: d });
      packs = await call('list_packs');
      s.avatar.pack = name;
      note = `Imported character "${name}".`;
    } catch (e) {
      error = toError(e);
    }
  }
</script>

<div class="row">
  <button onclick={onclose}>← Back</button>
  <h1 style="margin:0" class="grow">Settings</h1>
  <span class="small" style="color:var(--good)">{note}</span>
  <button onclick={reset}>Reset to defaults</button>
  <button class="primary" onclick={save}>Save</button>
</div>
<ErrorBox {error} onclose={() => (error = null)} />

{#if s}
  <div class="grid">
    <section class="panel col">
      <h3>Clips</h3>
      <label>Default number of clips <input type="number" min="1" max="50" bind:value={s.clip_count} /></label>
      <label>Minimum length (s) <input type="number" min="1" step="1" bind:value={s.min_len} /></label>
      <label>Maximum length (s) <input type="number" min="5" step="1" bind:value={s.max_len} /></label>
      <label>Sustain threshold (fraction of peak) <input type="number" min="0.05" max="0.95" step="0.05" bind:value={s.sustain} /></label>
      <label>Allowed quiet dip (s) <input type="number" min="0" step="0.5" bind:value={s.max_gap} /></label>
      <label>Pre-roll before build-up (s) <input type="number" min="0" step="0.5" bind:value={s.pre_roll} /></label>
      <label>Default format
        <select bind:value={s.aspect}><option value="9:16">9:16 vertical</option><option value="16:9">16:9 original</option></select>
      </label>
    </section>

    <section class="panel col">
      <h3>Signal weights</h3>
      <label>Loudness spikes <input type="number" min="0" step="0.1" bind:value={s.weights.loudness} /></label>
      <label>Chat activity <input type="number" min="0" step="0.1" bind:value={s.weights.chat} /></label>
      <label>Transcript keywords <input type="number" min="0" step="0.1" bind:value={s.weights.keywords} /></label>
      <label>Most-replayed graph <input type="number" min="0" step="0.1" bind:value={s.weights.heatmap} /></label>
      <label>Fast / loud speech <input type="number" min="0" step="0.1" bind:value={s.weights.speech_rate} /></label>
      <label>Reactions (laughs, screams, sudden noise) <input type="number" min="0" step="0.1" bind:value={s.weights.reactions} /></label>
      <p class="small muted">0 turns a signal off. Each signal is normalized, so weights compare directly. 👍 / 👎 on clips nudge these automatically.</p>
    </section>

    <section class="panel col">
      <h3>Keywords</h3>
      <span class="small muted">One per line: <code>phrase = weight</code>. A trailing * matches word starts (haha* → hahaha).</span>
      <label class="col" style="align-items:stretch">Said in the video<textarea rows="8" dir="auto" bind:value={transcriptKw}></textarea></label>
      <label class="col" style="align-items:stretch">In chat (emotes too)<textarea rows="6" dir="auto" bind:value={chatKw}></textarea></label>
    </section>

    <section class="panel col">
      <h3>Speech recognition</h3>
      <label><input type="checkbox" bind:checked={s.transcribe} /> Turn speech into text (captions, keyword scoring)</label>
      <label><input type="checkbox" bind:checked={s.gpu} /> Use the NVIDIA graphics card (faster; off = processor only, keeps the GPU free)</label>
      <label><input type="checkbox" bind:checked={s.youtube_captions} /> Use YouTube's own captions when the video has them (no work for your PC)</label>
      <label><input type="checkbox" bind:checked={s.gentle} /> Gentle mode: low priority, fewer CPU cores (slower, PC stays usable)</label>
      <label>What to transcribe
        <select bind:value={s.transcribe_scope}>
          <option value="all">The whole video</option>
          <option value="picks">Only around the picks (much less work)</option>
        </select>
      </label>
      {#if s.transcribe_scope === 'picks'}<p class="small muted">Transcript search and clips you make yourself only have text near the picks.</p>{/if}
      <p class="small muted">Without the graphics card a smaller model (small or base) keeps long streams reasonable.</p>
      <label>Whisper model
        <select bind:value={s.whisper_model}>
          {#each models as m}<option value={m.name}>{m.name} ({m.mb} MB)</option>{/each}
        </select>
      </label>
      <label>Default language
        <select bind:value={s.language}><option value="auto">Auto-detect</option><option value="en">English</option><option value="ar">Arabic</option></select>
      </label>
      <p class="small muted">A new model downloads when the next job starts.</p>
    </section>

    <section class="panel col">
      <h3>Captions</h3>
      <label>Font size (px at 1080p) <input type="number" min="20" max="200" bind:value={s.caption.size} /></label>
      <label>Words per line <input type="number" min="1" max="12" bind:value={s.caption.words_per_line} /></label>
      <label>Style
        <select bind:value={s.caption.animation}>
          <option value="none">Classic</option><option value="pop">Pop</option><option value="bounce">Bounce</option><option value="box">Boxed</option>
        </select>
      </label>
      <label><input type="checkbox" bind:checked={s.caption.emoji} /> Emoji on keywords (haha 😂, insane 🔥…)</label>
      <label>Vertical position (0 top – 1 bottom) <input type="number" min="0.05" max="0.95" step="0.01" bind:value={s.caption.position} /></label>
      <label>Text <input type="color" bind:value={s.caption.color} /></label>
      <label>Highlight <input type="color" bind:value={s.caption.highlight} /></label>
      <label>Outline <input type="color" bind:value={s.caption.outline} /></label>
      <p class="small muted">Font: Noto Sans / Noto Sans Arabic (bundled). Applies to clips you open for the first time.</p>
    </section>

    <section class="panel col">
      <h3>Character</h3>
      <label><input type="checkbox" bind:checked={s.avatar.enabled} /> Show character by default</label>
      <div class="row">
        <select bind:value={s.avatar.pack}>{#each packs as p}<option value={p}>{p}</option>{/each}</select>
        <button onclick={importPack}>Import pack…</button>
      </div>
      <label>Mouth opens at (dB above quiet) <input type="number" step="1" bind:value={s.avatar.open_db} /></label>
      <label>Mouth closes below (dB) <input type="number" step="1" bind:value={s.avatar.close_db} /></label>
      <label>Scream face at (dB) <input type="number" step="1" bind:value={s.avatar.scream_db} /></label>
      <label>Bounce strength (px) <input type="number" min="0" step="1" bind:value={s.avatar.bounce} /></label>
      <label>Default size (fraction of height) <input type="number" min="0.05" max="1" step="0.01" bind:value={s.avatar.scale} /></label>
      <p class="small muted">A pack is a folder with manifest.toml and idle_closed.png (plus optional idle_open, blink_closed, blink_open, scream).</p>
    </section>

    <section class="panel col">
      <h3>Folders</h3>
      <label class="col" style="align-items:stretch">Default export folder
        <div class="row"><input class="grow" bind:value={s.output_dir} /><button onclick={() => pick('output_dir')}>Choose…</button></div>
      </label>
      <div class="col" style="gap:6px">
        <span>Data folder (tools, models, downloaded videos, log)</span>
        <code class="small">{status?.data_dir}</code>
        <div class="row">
          <button onclick={() => call('reveal', { path: status.data_dir })}>Open</button>
          <button onclick={moveData} disabled={!!moving}>Move to another folder…</button>
          <button onclick={() => call('reveal', { path: status.log })}>View log</button>
        </div>
        <Busy p={moving} />
      </div>
      <p class="small muted">Moving copies everything to the new folder, removes it from the old one, and restarts Clipper.</p>
    </section>
  </div>
{/if}

<style>
  .grid { display: grid; grid-template-columns: repeat(auto-fill, minmax(380px, 1fr)); gap: 14px; }
  section label:not(.col) { justify-content: space-between; }
  section label input[type=number] { width: 100px; }
  textarea { width: 100%; resize: vertical; }
</style>
