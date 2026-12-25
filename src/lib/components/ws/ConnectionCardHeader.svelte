<script lang="ts">
  import Icons from '$lib/components/Icons.svelte';
  import { connectionCardAddress } from '$lib/redisAddress';
  import { notifyError, notifySuccess } from '$lib/stores/toast';
  import type { SavedConnection } from '$lib/types';

  export let conn: SavedConnection | undefined;
  export let fallback = '';
  export let showDot = false;

  $: info = conn ? connectionCardAddress(conn.name, conn.url) : null;

  async function copyAddress() {
    if (!info?.address) return;
    try {
      await navigator.clipboard.writeText(info.address);
      notifySuccess('已复制完整连接地址');
    } catch {
      notifyError('复制失败，请检查剪贴板权限');
    }
  }
</script>

<div class="card-header">
  {#if showDot}
    <span class="dot" style={conn?.color && conn.color !== 'none' ? `background: var(--tag-${conn.color})` : ''}></span>
  {/if}
  {#if info?.address}
    <button type="button" class="address" title={info.tooltip}
      aria-label={`复制连接地址 ${info.address}`} on:click={copyAddress}>
      <b class="line">{info.title}</b>
      {#if info.subtitle}<span class="line host">{info.subtitle}</span>{/if}
      <span class="port">
        <span class="line">端口 {info.ports}</span>
        <Icons name="copy" size={12} />
      </span>
    </button>
  {:else}
    <b class="line fallback" title={info?.tooltip ?? fallback}>{info?.title ?? fallback}</b>
  {/if}
  <slot />
</div>

<style>
  .card-header { display: flex; align-items: flex-start; min-width: 0; gap: 6px; font-size: 13px; }
  .dot { flex: none; width: 8px; height: 8px; margin-top: 5px; border-radius: 50%; background: var(--text-faint); }
  .address, .fallback { flex: 1; min-width: 0; }
  .address {
    display: grid; grid-template-columns: minmax(0, 1fr); gap: 4px;
    border: 0; background: transparent; text-align: left; font: inherit; cursor: pointer;
  }
  .line { display: block; min-width: 0; overflow: hidden; white-space: nowrap; text-overflow: ellipsis; }
  .host, .port { color: var(--text-secondary); font-size: 11.5px; }
  .host { font-family: var(--font-mono); }
  .port { display: flex; align-items: center; gap: 6px; font-variant-numeric: tabular-nums; }
  .address:is(:hover, :focus-visible), .address:is(:hover, :focus-visible) .port { color: var(--accent-text); }
</style>
