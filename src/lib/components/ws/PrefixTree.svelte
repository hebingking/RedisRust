<script lang="ts">
  import Icons from '$lib/components/Icons.svelte';
  import type { TreeNode } from '$lib/types';
  import Self from './PrefixTree.svelte';

  export let node: TreeNode;
  export let totalBytes: number;
  export let depth = 0;
  export let maxDepth = 3;
  export let showDetails = true;
  export let showRoot = false;

  let open = depth <= 1 && (node.kind === 'prefix' || node.kind === 'other');

  $: pct = totalBytes > 0 ? (node.bytes / totalBytes) * 100 : 0;
  $: hasChildren = node.children.length > 0;
  $: indent = 10 + depth * 16;

  function fmtBytes(n: number): string {
    if (!n) return '0 B';
    const u = ['B', 'KB', 'MB', 'GB', 'TB'];
    let v = n;
    let i = 0;
    while (v >= 1024 && i < u.length - 1) {
      v /= 1024;
      i += 1;
    }
    return `${v >= 100 || i === 0 ? v.toFixed(0) : v.toFixed(1)} ${u[i]}`;
  }

  async function copy(s: string) {
    try {
      await navigator.clipboard.writeText(s);
    } catch {}
  }
</script>

{#if showRoot || depth > 0}
  <div class="pt-row" class:other={node.kind === 'other'} class:keys={node.kind === 'keys'} class:root={depth === 0}>
    <div class="cell-name" style={`padding-left:${indent}px`}>
      {#if hasChildren}
        <button class="tog" on:click={() => (open = !open)} title={open ? '折叠' : '展开'}>
          <Icons name={open ? 'chevron-down' : 'chevron-right'} size={11} />
        </button>
      {:else}
        <span class="tog placeholder"></span>
      {/if}
      {#if depth === 0}
        <span class="rootname">全部（{node.keys.toLocaleString()} keys）</span>
      {:else if node.kind === 'keys'}
        <span class="name keys-name">{node.name}</span>
      {:else if node.kind === 'other'}
        <span class="name other-name">{node.name}</span>
      {:else}
        <span class="name mono">{node.name}<span class="slash">/</span></span>
        {#if node.pattern}
          <button class="pat mono" title={`复制匹配模式 ${node.pattern}（可在 Key 搜索框的 Glob 模式使用）`} on:click={() => copy(node.pattern || '')}>{node.pattern}</button>
        {/if}
      {/if}
    </div>
    <div class="cell num">{node.keys.toLocaleString()}</div>
    <div class="cell num" title={`${node.bytes.toLocaleString()} 字节`}>{fmtBytes(node.bytes)}</div>
    <div class="cell bar-cell">
      <span class="bar"><i style={`width:${Math.max(pct > 0 ? 1 : 0, pct).toFixed(1)}%`}></i></span>
      <span class="pct">{pct.toFixed(1)}%</span>
    </div>
    <div class="cell num">{showDetails ? node.no_ttl.toLocaleString() : '—'}</div>
    <div class="cell types">
      {#if showDetails}
      {#each node.types.slice(0, 4) as t}
        <span class="tchip" title={`${t.key_type}: ${t.keys.toLocaleString()} keys / ${fmtBytes(t.bytes)}`}>{t.key_type} {t.keys.toLocaleString()}</span>
      {/each}
      {#if node.types.length > 4}<span class="more">+{node.types.length - 4}</span>{/if}
      {:else}—{/if}
    </div>
    {#if depth >= maxDepth && hasChildren}
      <div class="cell num muted">已折叠更深层</div>
    {/if}
  </div>
  {#if open && hasChildren}
    {#each node.children as child}
      <Self {showDetails} node={child} {totalBytes} depth={depth + 1} {maxDepth} />
    {/each}
  {/if}
{/if}

<style>
  .pt-row { display: grid; grid-template-columns: minmax(200px, 1fr) 70px 86px 130px 66px minmax(140px, 1.1fr); align-items: center; min-height: 27px; border-bottom: 1px solid var(--border); font-size: 12px; }
  .pt-row:hover { background: var(--bg-hover); }
  .pt-row.root { background: var(--bg-raised); font-weight: 600; position: sticky; top: 0; z-index: 1; }
  .pt-row.keys { background: color-mix(in srgb, var(--bg-panel) 92%, var(--bg-hover)); }
  .cell { padding: 3px 6px; min-width: 0; }
  .cell-name { display: flex; align-items: center; gap: 4px; min-width: 0; white-space: nowrap; overflow: hidden; }
  .tog { width: 16px; height: 16px; border: none; background: transparent; color: var(--text-muted); display: inline-flex; align-items: center; justify-content: center; cursor: pointer; flex-shrink: 0; padding: 0; }
  .tog.placeholder { visibility: hidden; }
  .name { overflow: hidden; text-overflow: ellipsis; }
  .mono { font-family: var(--font-mono); }
  .slash { color: var(--text-faint); }
  .keys-name { color: var(--text-muted); font-size: 11px; font-style: italic; }
  .other-name { color: var(--warning); }
  .rootname { font-family: var(--font-mono); font-size: 12px; }
  .pat { border: 1px solid var(--border); background: transparent; color: var(--text-faint); font-size: 10px; border-radius: 3px; padding: 0 4px; cursor: pointer; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; max-width: 150px; flex-shrink: 1; }
  .pat:hover { color: var(--accent-text); border-color: var(--border-accent); }
  .num { text-align: right; font-variant-numeric: tabular-nums; }
  .bar-cell { display: flex; align-items: center; gap: 5px; }
  .bar { flex: 1; height: 5px; background: var(--bg-active); border-radius: 3px; overflow: hidden; display: inline-block; min-width: 24px; }
  .bar i { display: block; height: 100%; background: var(--accent); border-radius: 3px; }
  .pct { font-size: 10.5px; color: var(--text-muted); width: 44px; text-align: right; flex-shrink: 0; }
  .types { display: flex; flex-wrap: wrap; gap: 3px; overflow: hidden; }
  .tchip { font-size: 10px; padding: 0 4px; border-radius: 3px; background: var(--bg-active); color: var(--text-secondary); font-family: var(--font-mono); white-space: nowrap; }
  .more { font-size: 10px; color: var(--text-muted); }
  .muted { color: var(--text-muted); font-size: 11px; text-align: left; }
</style>
