<script lang="ts">
  import { cancelTask, type Progress } from './api';
  let { p, cancellable = true }: { p: Progress | null; cancellable?: boolean } = $props();
</script>

{#if p}
  <div class="col" style="gap:4px">
    <div class="row small">
      <span class="grow">{p.stage}{p.frac != null ? ` — ${(p.frac * 100).toFixed(0)}%` : '…'}</span>
      {#if cancellable}<button onclick={() => cancelTask(p!.id)}>Cancel</button>{/if}
    </div>
    <div class="bar" class:indeterminate={p.frac == null}><div style="width:{(p.frac ?? 0) * 100}%"></div></div>
  </div>
{/if}
