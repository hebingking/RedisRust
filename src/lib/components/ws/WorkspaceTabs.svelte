<script lang="ts">
  import { get } from 'svelte/store';
  import Icons from '$lib/components/Icons.svelte';
  import {
    tabs,
    activeTabId,
    activateTab,
    closeTab,
    togglePinTab,
    openTab,
    connRuntime,
    ensureConnected,
    type WsTab,
  } from '$lib/stores/workspace';
  import { savedConnections } from '$lib/stores/redis';
  import { notifyError } from '$lib/stores/toast';

  let plusOpen = false;

  function iconFor(t: WsTab): string {
    switch (t.kind) {
      case 'home':
        return 'server';
      case 'db':
        return 'database';
      case 'memory':
        return 'bars';
      case 'console':
        return 'terminal';
      case 'slowlog':
        return 'clock';
      case 'queues':
        return 'queue';
      default:
        return 'key';
    }
  }

  function dbTabTitle(t: WsTab): string {
    const conn = $savedConnections.find((c) => c.id === t.connectionId);
    const name = conn?.name || t.connectionId || '';
    const alias = conn?.dbAliases?.[String(t.db ?? 0)];
    return alias ? `${name} · DB${t.db ?? 0} (${alias})` : `${name} · DB${t.db ?? 0}`;
  }

  function titleOf(t: WsTab): string {
    return t.kind === 'db' ? dbTabTitle(t) : t.title;
  }

  async function openDbQuick(connId: string) {
    plusOpen = false;
    const conn = get(savedConnections).find((c) => c.id === connId);
    if (!conn) return;
    try {
      await ensureConnected(conn);
      openTab('db', conn.id, conn.db ?? 0);
    } catch (e) {
      notifyError(e);
    }
  }

  function openKind(kind: WsTab['kind']) {
    plusOpen = false;
    const connId =
      $tabs.find((t) => t.id === $activeTabId)?.connectionId ||
      Object.values($connRuntime).find((r) => r.epoch)?.connectionId;
    if (kind === 'home') {
      activateTab('home');
      return;
    }
    if (!connId) {
      // 没有已连接实例：用最近使用的连接
      const recent = [...$savedConnections].sort((a, b) => (b.lastUsedAt || 0) - (a.lastUsedAt || 0))[0];
      if (!recent) return;
      void openDbQuick(recent.id);
      return;
    }
    const active = $tabs.find((t) => t.id === $activeTabId);
    openTab(kind, connId, active?.kind === 'db' ? active.db ?? 0 : 0);
  }
</script>

<svelte:window on:click={() => (plusOpen = false)} />

<div class="tabbar">
  <div class="tab-scroll">
    {#each $tabs as tab (tab.id)}
      <div
        class="tab"
        class:active={tab.id === $activeTabId}
        class:pinned={tab.pinned}
        role="tab"
        tabindex="0"
        aria-selected={tab.id === $activeTabId}
        title={`${titleOf(tab)}${tab.pinned ? '（已固定）' : ''}\n双击固定/取消固定，中键或 × 关闭`}
        on:click={() => activateTab(tab.id)}
        on:dblclick={() => togglePinTab(tab.id)}
        on:auxclick={(e) => { if (e.button === 1) { e.preventDefault(); closeTab(tab.id); } }}
        on:keydown={(e) => { if (e.key === 'Enter' || e.key === ' ') activateTab(tab.id); }}
      >
        <span class="ticon"><Icons name={iconFor(tab)} size={12} /></span>
        <span class="ttitle">{titleOf(tab)}</span>
        {#if tab.pinned && tab.kind !== 'home'}<span class="pin" title="已固定">●</span>{/if}
        {#if tab.kind !== 'home'}
          <button class="tclose" title="关闭标签页" on:click|stopPropagation={() => closeTab(tab.id)}>
            <Icons name="close" size={10} />
          </button>
        {/if}
      </div>
    {/each}
  </div>
  <div class="plus-wrap">
    <button class="plus" title="新建标签页" on:click|stopPropagation={() => (plusOpen = !plusOpen)}><Icons name="plus" size={14} /></button>
    {#if plusOpen}
      <!-- svelte-ignore a11y_click_events_have_key_events a11y_no_static_element_interactions -->
      <div class="plus-menu" on:click|stopPropagation>
        <div class="pm-title">打开标签页</div>
        <button on:click={() => openKind('home')}><Icons name="server" size={12} /> 首页</button>
        <button on:click={() => openKind('memory')}><Icons name="bars" size={12} /> 内存分析</button>
        <button on:click={() => openKind('console')}><Icons name="terminal" size={12} /> 命令终端</button>
        <button on:click={() => openKind('slowlog')}><Icons name="clock" size={12} /> 慢日志</button>
        <button on:click={() => openKind('queues')}><Icons name="queue" size={12} /> 队列</button>
        <div class="pm-sep"></div>
        <div class="pm-title">DB 标签页</div>
        {#if $savedConnections.length === 0}
          <div class="pm-empty">暂无保存的连接</div>
        {:else}
          {#each $savedConnections as conn (conn.id)}
            <button on:click={() => openDbQuick(conn.id)}>
              <Icons name="database" size={12} /> {conn.name}
              <span class="pm-db">DB{conn.db ?? 0}</span>
            </button>
          {/each}
        {/if}
      </div>
    {/if}
  </div>
</div>

<style>
  .tabbar {
    display: flex; align-items: stretch; height: var(--tabbar-h); background: var(--bg-raised);
    border-bottom: 1px solid var(--border); position: relative; min-width: 0;
  }
  .tab-scroll { display: flex; align-items: stretch; overflow-x: auto; overflow-y: hidden; flex: 1; scrollbar-width: none; }
  .tab-scroll::-webkit-scrollbar { height: 0; }
  .tab {
    display: inline-flex; align-items: center; gap: 6px; height: 100%; padding: 0 8px 0 10px; max-width: 240px; min-width: 90px;
    border-right: 1px solid var(--border); color: var(--text-secondary); font-size: 12px; cursor: pointer; user-select: none;
    position: relative; flex-shrink: 0; outline: none;
  }
  .tab:hover { background: var(--bg-hover); color: var(--text-primary); }
  .tab.active { background: var(--bg-panel); color: var(--text-primary); font-weight: 600; }
  .tab.active::after { content: ''; position: absolute; left: 0; right: 0; top: 0; height: 2px; background: var(--accent); }
  .tab.pinned { padding-right: 8px; }
  .ticon { display: inline-flex; color: var(--text-muted); flex-shrink: 0; }
  .tab.active .ticon { color: var(--accent-text); }
  .ttitle { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .pin { font-size: 6px; color: var(--accent); }
  .tclose { width: 18px; height: 18px; display: inline-flex; align-items: center; justify-content: center; border: none; background: transparent; color: var(--text-muted); border-radius: 3px; cursor: pointer; flex-shrink: 0; }
  .tclose:hover { background: var(--bg-active); color: var(--text-primary); }
  .plus-wrap { position: relative; display: flex; align-items: center; padding: 0 4px; }
  .plus { width: 28px; height: 26px; display: inline-flex; align-items: center; justify-content: center; border: none; background: transparent; color: var(--text-secondary); border-radius: var(--radius-sm); cursor: pointer; }
  .plus:hover { background: var(--bg-hover); color: var(--text-primary); }
  .plus-menu { position: absolute; left: 4px; top: 34px; z-index: 300; min-width: 210px; background: var(--bg-panel); border: 1px solid var(--border-strong); border-radius: var(--radius-md); box-shadow: var(--shadow-lg); padding: 5px; display: flex; flex-direction: column; }
  .plus-menu button { display: flex; align-items: center; gap: 7px; text-align: left; border: none; background: transparent; color: var(--text-primary); font-size: 12.5px; padding: 6px 8px; border-radius: var(--radius-sm); cursor: pointer; }
  .plus-menu button:hover { background: var(--bg-hover); }
  .pm-title { font-size: 10.5px; color: var(--text-muted); padding: 4px 8px 2px; }
  .pm-sep { height: 1px; background: var(--border); margin: 4px 2px; }
  .pm-empty { font-size: 11.5px; color: var(--text-muted); padding: 4px 8px 6px; }
  .pm-db { margin-left: auto; font-family: var(--font-mono); font-size: 10.5px; color: var(--text-muted); }
</style>
