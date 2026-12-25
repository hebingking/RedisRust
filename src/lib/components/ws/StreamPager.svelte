<script lang="ts">
  import StreamTable, { type StreamActions } from './StreamTable.svelte';
  import type { StreamBrowser } from '$lib/stores/streamBrowser';
  import { rangeLabel } from '$lib/search/streamRange';

  export let browser: StreamBrowser;
  export let actions: StreamActions;
  export let showId: boolean;
  export let showMs: boolean;
  export let onExit: (() => void) | undefined = undefined;

  $: selection = browser.selection;
  $: page = $browser.page;
</script>

<div class="pager" class:context={!!selection.anchor}>
  <div class="tools">
    <span class="caption">{rangeLabel(selection, selection.range.mode === 'id')} · {selection.ascending ? '旧到新' : '新到旧'}</span>
    {#if onExit}<button on:click={onExit}>返回预览</button>{/if}
  </div>
  <div class="tools">
    <span class="caption" aria-live="polite">
      {#if $browser.loading}正在读取…{:else if page}本页 {page.entries.length} 条{/if}
    </span>
    {#if selection.anchor}<button disabled={$browser.loading} on:click={() => browser.load()}>回到中心</button>{/if}
    <button disabled={$browser.loading || !page?.previous} on:click={() => browser.load('previous')}>上一页</button>
    <button disabled={$browser.loading || !page?.next} on:click={() => browser.load('next')}>下一页</button>
  </div>
  {#if $browser.error}
    <div class="error">{$browser.error} {#if !page}<button on:click={() => browser.load()}>重试</button>{/if}</div>
  {/if}
  {#if page?.entries.length}
    {#key $browser.revision}
      <StreamTable rows={page.entries} {actions} {showId} {showMs} anchor={selection.anchor ?? ''} />
    {/key}
  {:else if page && !$browser.loading}
    <div class="empty">该范围内没有消息。</div>
  {/if}
</div>

<style>
  .pager { flex: 1; min-height: 190px; padding: 4px 10px 8px; display: flex; flex-direction: column; gap: 4px; }
  .context { height: min(58vh, 620px); padding: 0; }
  .tools { display: flex; flex-wrap: wrap; align-items: center; gap: 6px; color: var(--text-secondary); font-size: 11.5px; }
  .caption { flex: 1; overflow-wrap: anywhere; }
  button { height: 25px; padding: 0 9px; cursor: pointer; border: 1px solid var(--border); border-radius: var(--radius-sm); background: var(--bg-panel); font-size: 12px; }
  button:disabled { opacity: .5; cursor: default; }
  button:hover:not(:disabled) { background: var(--bg-hover); }
  .empty { text-align: center; padding: 18px; color: var(--text-muted); }
  .error { color: var(--error); }
</style>
