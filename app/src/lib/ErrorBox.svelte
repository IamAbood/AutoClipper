<script lang="ts">
  import type { ApiError } from './api';
  let { error, onclose }: { error: ApiError | null; onclose?: () => void } = $props();
</script>

{#if error}
  <div class="err col" style="gap:6px">
    <div class="row">
      <strong class="grow">{error.message === 'cancelled' ? 'Cancelled.' : error.message}</strong>
      {#if onclose}<button class="link" onclick={onclose}>Dismiss</button>{/if}
    </div>
    {#if error.detail}
      <details>
        <summary class="small muted">Show tool output</summary>
        <pre>{error.detail}</pre>
      </details>
    {/if}
  </div>
{/if}
