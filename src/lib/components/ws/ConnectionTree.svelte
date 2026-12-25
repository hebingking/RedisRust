<script lang="ts">
  import { ratioOf, defaultPolicy } from '$lib/stores/memoryPolicy';
  import { analysisJobs, configureAnalysis } from '$lib/stores/analysis';
  import { onMount } from 'svelte';
  import { get } from 'svelte/store';
  import Icons from '$lib/components/Icons.svelte';
  import {
    savedConnections,
    saveConnection,
    removeConnection,
    duplicateConnection,
    connectionTabs,
    tauriInvoke,
    isTauriEnvironment,
  } from '$lib/stores/redis';
  import {
    connRuntime,
    patchRuntime,
    ensureConnected,
    disconnectScoped,
    refreshConnectionInfo,
    openTab,
    tabs,
    activeTabId,
    activateTab,
    type ConnRuntime,
  } from '$lib/stores/workspace';
  import { notify, notifyError } from '$lib/stores/toast';
  import type { SavedConnection } from '$lib/types';

  export let onManage: (id: string | null) => void = () => {};

  let filter = '';
  let expanded: Record<string, boolean> = {};
  let collapsedGroups: Record<string, boolean> = {};
  let menu: { id: string; x: number; y: number } | null = null;
  let editGroup = '';

  const ENV_LABEL: Record<string, string> = { dev: '开发', test: '测试', prod: '生产', none: '' };

  $: groups = buildGroups($savedConnections, filter);
  $: if (menu) {
    const c = $savedConnections.find((x) => x.id === menu?.id);
    if (c) editGroup = c.group || '';
  }

  function buildGroups(list: SavedConnection[], q: string) {
    const needle = q.trim().toLowerCase();
    const filtered = list.filter((c) => {
      if (!needle) return true;
      return (
        c.name.toLowerCase().includes(needle) ||
        c.url.toLowerCase().includes(needle) ||
        (c.group || '').toLowerCase().includes(needle) ||
        (c.envTag && ENV_LABEL[c.envTag]?.includes(needle))
      );
    });
    const map = new Map<string, SavedConnection[]>();
    for (const c of filtered) {
      const g = (c.group || '').trim() || '默认分组';
      if (!map.has(g)) map.set(g, []);
      map.get(g)!.push(c);
    }
    return [...map.entries()].sort((a, b) => a[0].localeCompare(b[0], 'zh-CN'));
  }

  onMount(async () => {
    if (!isTauriEnvironment()) return;
    // 本次会话中已经打开的后端连接：同步其连接代次与 DB 信息（不主动连接任何未打开的保存项）
    for (const t of get(connectionTabs)) {
      try {
        const epoch = await tauriInvoke<string>('connection_epoch', { connectionId: t.id });
        patchRuntime(t.id, { epoch });
        expanded[t.id] = true;
        await refreshConnectionInfo(t.id, epoch);
      } catch {}
    }
  });

  async function toggleConn(conn: SavedConnection, ev?: MouseEvent) {
    if (ev) ev.stopPropagation();
    const rt = $connRuntime[conn.id];
    const open = !!rt?.epoch && get(connectionTabs).some((t) => t.id === conn.id);
    if (open) {
      expanded[conn.id] = !expanded[conn.id];
      if (expanded[conn.id]) void refreshConnectionInfo(conn.id);
      return;
    }
    try {
      expanded[conn.id] = true;
      await ensureConnected(conn);
    } catch (e) {
      notifyError(e);
    }
  }

  async function connect(conn: SavedConnection) {
    try {
      expanded[conn.id] = true;
      await ensureConnected(conn);
      notify(`已连接：${conn.name}`);
    } catch (e) {
      notifyError(e);
    }
  }

  async function disconnect(conn: SavedConnection) {
    try {
      await disconnectScoped(conn.id);
      notify(`已断开：${conn.name}`);
    } catch (e) {
      notifyError(e);
    }
  }

  function openDb(conn: SavedConnection, db: number) {
    openTab('db', conn.id, db);
  }

  function dbCount(rt: ConnRuntime | undefined, db: number): number {
    if (!rt?.dbs) return 0;
    if (rt.dbs.cluster) return rt.overview?.dbSize ?? 0;
    return rt.dbs.discovered.find((d) => d.db === db)?.keys ?? 0;
  }

  function dbList(rt: ConnRuntime | undefined): number[] {
    if (!rt) return [0];
    const dbs = rt.dbs;
    if (!dbs) return [0];
    if (dbs.cluster) return [0];
    const set = new Set<number>();
    set.add(0);
    for (const d of dbs.discovered) set.add(d.db);
    if (dbs.configured && dbs.configured > 0) {
      const max = Math.min(dbs.configured, 64);
      for (let i = 0; i < max; i += 1) set.add(i);
      return [...set].sort((a, b) => a - b);
    }
    // 未知配置：只展示已发现 DB 与 DB0，避免硬编码 16 个空 DB
    return [...set].sort((a, b) => a - b);
  }

  function aliasOf(conn: SavedConnection, db: number): string {
    return conn.dbAliases?.[String(db)] || '';
  }

  function memoryInfo(rt: ConnRuntime | undefined, db: number) {
    const la = rt?.lastAnalysis || {};
    const mine = la[db];
    if (!mine) return null;
    const ids = rt?.dbs?.cluster ? [0] : rt?.dbs?.discovered.map(d => d.db) ?? [];
    const label = mine.state === 'estimate' ? '估算 · 样本 ' + mine.samples.toLocaleString() : '上次全扫';
    return { ...mine, ratio: ratioOf(la, ids, db), label };
  }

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

  function fmtTime(ms: number): string {
    const d = new Date(ms);
    const pad = (x: number) => String(x).padStart(2, '0');
    return `${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
  }

  function openMenu(conn: SavedConnection, ev: MouseEvent) {
    ev.preventDefault();
    ev.stopPropagation();
    menu = { id: conn.id, x: Math.min(ev.clientX, window.innerWidth - 220), y: Math.min(ev.clientY, window.innerHeight - 320) };
  }

  function closeMenu() {
    menu = null;
  }

  function updateConn(id: string, patch: Partial<SavedConnection>) {
    const conn = get(savedConnections).find((c) => c.id === id);
    if (!conn) return;
    const updated = { ...conn, ...patch };
    saveConnection(updated);
    if (patch.envTag && patch.envTag !== conn.envTag && get(analysisJobs)[id]) {
      void configureAnalysis(id, defaultPolicy(updated));
    }
  }

  async function duplicate(id: string) {
    const copy = await duplicateConnection(id);
    if (copy) notify(`已复制连接：${copy.name}`);
    closeMenu();
  }

  async function remove(id: string) {
    const c = get(savedConnections).find((x) => x.id === id);
    if (!c) return;
    if (!confirm(`删除连接“${c.name}”？已保存的密码也会一并删除。`)) return;
    if ($connRuntime[id]?.epoch) {
      try {
        await disconnectScoped(id);
      } catch {}
    }
    await removeConnection(id);
    closeMenu();
    notify('已删除连接');
  }

  function envClass(tag?: string) {
    return tag && tag !== 'none' ? `env-${tag}` : '';
  }

  function selectConn(conn: SavedConnection) {
    // 选中连接：若已连接则切换展开，否则只选中并显示未连接提示
    if ($connRuntime[conn.id]?.epoch) expanded[conn.id] = !expanded[conn.id];
    else expanded[conn.id] = true;
  }
</script>

<svelte:window on:click={closeMenu} />

<div class="tree">
  <div class="tree-head">
    <div class="search">
      <Icons name="search" size={13} />
      <input placeholder="筛选连接、分组或环境" bind:value={filter} />
      {#if filter}<button class="clear" on:click={() => (filter = '')} aria-label="清除筛选"><Icons name="close" size={11} /></button>{/if}
    </div>
    <button class="add-btn" title="新建连接" on:click={() => onManage(null)}><Icons name="plus" size={14} /></button>
  </div>

  <div class="tree-body">
    {#if groups.length === 0}
      <div class="empty">
        {#if $savedConnections.length === 0}
          <p>还没有保存的连接</p>
          <button class="btn primary" on:click={() => onManage(null)}>新建连接</button>
        {:else}
          <p>没有匹配“{filter}”的连接</p>
        {/if}
      </div>
    {/if}
    {#each groups as [groupName, list] (groupName)}
      <div class="group">
        <button class="group-head" on:click={() => (collapsedGroups = { ...collapsedGroups, [groupName]: !collapsedGroups[groupName] })}>
          <Icons name={collapsedGroups[groupName] ? 'chevron-right' : 'chevron-down'} size={12} />
          <span class="group-name">{groupName}</span>
          <span class="count">{list.length}</span>
        </button>
        {#if !collapsedGroups[groupName]}
          {#each list as conn (conn.id)}
            {@const rt = $connRuntime[conn.id]}
            {@const open = !!rt?.epoch && $connectionTabs.some((t) => t.id === conn.id)}
            {@const isExpanded = expanded[conn.id]}
            <div class="conn" role="group" aria-label={conn.name} class:selected={$tabs.find((t) => t.id === $activeTabId)?.connectionId === conn.id} on:contextmenu={(e) => openMenu(conn, e)}>
              <div class="conn-row">
                <button class="chev" title="展开/折叠" on:click={(e) => toggleConn(conn, e)}>
                  <Icons name={isExpanded ? 'chevron-down' : 'chevron-right'} size={12} />
                </button>
                <button class="conn-select" on:click={() => selectConn(conn)} aria-expanded={!!isExpanded}>
                <span class="dot" class:on={open} style={conn.color && conn.color !== 'none' ? `background: var(--tag-${conn.color})` : ''}></span>
                <span class="conn-name" title={`${conn.name}\n${conn.url}`}>{conn.name}</span>
                {#if conn.envTag && conn.envTag !== 'none'}
                  <span class="env {envClass(conn.envTag)}">{ENV_LABEL[conn.envTag]}</span>
                {/if}
                {#if conn.readOnly}
                  <span class="lock" title="只读连接"><Icons name="lock" size={11} /></span>
                {/if}
                {#if $connectionTabs.find((t) => t.id === conn.id)?.mode === 'cluster'}
                  <span class="mode" title="Cluster">C</span>
                {/if}
                </button>
                {#if rt?.opening}
                  <span class="spin"><Icons name="refresh" size={12} /></span>
                {:else if open}
                  <button class="conn-act" title="断开连接" on:click={(e) => { e.stopPropagation(); void disconnect(conn); }}><Icons name="unplug" size={12} /></button>
                {:else}
                  <button class="conn-act" title="连接" on:click={(e) => { e.stopPropagation(); void connect(conn); }}><Icons name="plug" size={12} /></button>
                {/if}
              </div>
              {#if rt?.error && !open}
                <div class="conn-err">{rt.error}</div>
              {/if}

              {#if isExpanded}
                <div class="dbs">
                  {#if !open}
                    <div class="db-hint">
                      <span>未连接</span>
                      <button class="mini" on:click={() => void connect(conn)}>连接</button>
                    </div>
                  {:else if !rt?.dbs}
                    <div class="db-hint"><span>正在读取 DB 列表…</span></div>
                  {:else}
                    {#each dbList(rt) as db (db)}
                      {@const mem = memoryInfo(rt, db)}
                      {@const active = $tabs.find((t) => t.id === $activeTabId)?.kind === 'db' && $tabs.find((t) => t.id === $activeTabId)?.connectionId === conn.id && $tabs.find((t) => t.id === $activeTabId)?.db === db}
                      <button class="db-row" class:active on:click={() => openDb(conn, db)} title={mem ? `${mem.label} · ${fmtTime(mem.at)} · ${fmtBytes(mem.bytes)}` : '尚未进行内存分析'}>
                        <span class="db-num">DB{db}</span>
                        {#if aliasOf(conn, db)}<span class="db-alias">{aliasOf(conn, db)}</span>{/if}
                        <span class="db-keys">{dbCount(rt, db).toLocaleString()} keys</span>
                        {#if mem}
                          <span class="db-mem" title={`${mem.label} · ${fmtTime(mem.at)}`}>
                            {#if mem.ratio != null}<span class="bar"><i style={`width:${mem.ratio * 100}%`}></i></span>{/if}
                            <span class="mem-txt">{mem.state === 'estimate' ? '≈' : ''}{fmtBytes(mem.bytes)}</span>
                          </span>
                        {:else}
                          <span class="db-mem none">{$analysisJobs[conn.id]?.progress[db] ? '分析中' : '未测内存'}</span>
                        {/if}
                      </button>
                    {/each}
                    {#if !rt.dbs.databasesKnown}
                      <div class="db-note">当前用户无法读取 CONFIG databases，仅列出已发现的 DB</div>
                    {/if}
                  {/if}
                </div>
              {/if}
            </div>
          {/each}
        {/if}
      </div>
    {/each}
  </div>

  <div class="tree-foot">
    <button class="btn primary full" on:click={() => onManage(null)}><Icons name="plus" size={13} /> 新建连接</button>
  </div>
</div>

{#if menu}
  {@const conn = $savedConnections.find((c) => c.id === menu?.id)}
  {#if conn}
    <!-- svelte-ignore a11y_click_events_have_key_events a11y_no_static_element_interactions -->
    <div class="menu" style={`left:${menu.x}px; top:${menu.y}px`} on:click|stopPropagation on:contextmenu|preventDefault>
      <button on:click={() => { onManage(conn.id); closeMenu(); }}>编辑连接</button>
      <button on:click={() => { openTab('db', conn.id, conn.db ?? 0); closeMenu(); }}>打开默认 DB</button>
      <button on:click={() => { openTab('memory', conn.id); closeMenu(); }}>内存分析</button>
      <button on:click={() => { openTab('slowlog', conn.id); closeMenu(); }}>慢日志</button>
      <button on:click={() => { openTab('console', conn.id, conn.db ?? 0); closeMenu(); }}>命令终端</button>
      <button on:click={() => duplicate(conn.id)}>复制连接</button>
      <div class="sep"></div>
      <div class="menu-field">
        <span>分组</span>
        <input bind:value={editGroup} placeholder="默认分组" on:keydown={(e) => { if (e.key === 'Enter') { updateConn(conn.id, { group: editGroup.trim() || undefined }); closeMenu(); } }} />
        <button class="mini" on:click={() => { updateConn(conn.id, { group: editGroup.trim() || undefined }); closeMenu(); }}>保存</button>
      </div>
      <div class="menu-field">
        <span>环境</span>
        <div class="env-opts">
          {#each [['none', '无'], ['dev', '开发'], ['test', '测试'], ['prod', '生产']] as [val, label]}
            <button class:on={(conn.envTag || 'none') === val} on:click={() => { updateConn(conn.id, { envTag: val as SavedConnection['envTag'] }); closeMenu(); }}>{label}</button>
          {/each}
        </div>
      </div>
      <div class="sep"></div>
      {#if $connRuntime[conn.id]?.epoch}
        <button class="danger" on:click={() => { void disconnect(conn); closeMenu(); }}>断开连接</button>
      {:else}
        <button on:click={() => { void connect(conn); closeMenu(); }}>连接</button>
      {/if}
      <button class="danger" on:click={() => remove(conn.id)}>删除连接</button>
    </div>
  {/if}
{/if}

<style>
  .tree { display: flex; flex-direction: column; height: 100%; min-height: 0; }
  .tree-head { display: flex; align-items: center; gap: 6px; padding: 8px 8px 6px; }
  .search { flex: 1; display: flex; align-items: center; gap: 5px; height: 28px; padding: 0 7px; background: var(--bg-input); border: 1px solid var(--border); border-radius: var(--radius-sm); color: var(--text-muted); }
  .search:focus-within { border-color: var(--border-focus); }
  .search input { flex: 1; border: none; outline: none; background: transparent; color: var(--text-primary); font-size: 12px; min-width: 0; }
  .clear { border: none; background: transparent; color: var(--text-muted); cursor: pointer; display: flex; padding: 2px; }
  .add-btn { height: 28px; width: 28px; border: 1px solid var(--border); background: var(--bg-panel); color: var(--text-secondary); border-radius: var(--radius-sm); cursor: pointer; display: flex; align-items: center; justify-content: center; }
  .add-btn:hover { background: var(--bg-hover); color: var(--text-primary); }
  .tree-body { flex: 1; overflow: auto; padding: 2px 6px 8px; min-height: 0; }
  .empty { padding: 24px 10px; text-align: center; color: var(--text-muted); font-size: 12px; display: flex; flex-direction: column; gap: 10px; align-items: center; }
  .group { margin-bottom: 4px; }
  .group-head { display: flex; align-items: center; gap: 4px; width: 100%; border: none; background: transparent; color: var(--text-muted); font-size: 11px; font-weight: 600; letter-spacing: 0.3px; padding: 5px 4px; cursor: pointer; text-transform: none; }
  .group-head:hover { color: var(--text-secondary); }
  .group-name { flex: 1; text-align: left; }
  .count { font-weight: 400; opacity: 0.8; }
  .conn { border-radius: var(--radius-sm); }
  .conn.selected > .conn-row { background: var(--bg-selected); }
  .conn-row { display: flex; align-items: center; gap: 4px; height: 28px; padding: 0 4px 0 0; border-radius: var(--radius-sm); cursor: pointer; }
  .conn-select { display: flex; align-items: center; gap: 4px; height: 100%; flex: 1; min-width: 0; background: transparent; border: none; padding: 0; cursor: pointer; }
  .conn-row:hover { background: var(--bg-hover); }
  .chev { width: 20px; height: 22px; display: inline-flex; align-items: center; justify-content: center; border: none; background: transparent; color: var(--text-muted); cursor: pointer; flex-shrink: 0; }
  .chev:hover { color: var(--text-primary); }
  .dot { width: 7px; height: 7px; border-radius: 50%; background: var(--text-faint); flex-shrink: 0; }
  .dot.on { background: var(--success); }
  .conn-name { font-size: 12.5px; color: var(--text-primary); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .env { font-size: 10px; padding: 0 4px; border-radius: 3px; line-height: 16px; flex-shrink: 0; border: 1px solid transparent; }
  .env-dev { color: var(--tag-blue); background: var(--accent-weak); }
  .env-test { color: var(--warning); background: var(--warning-weak); }
  .env-prod { color: var(--error); background: var(--error-weak); }
  .lock { display: inline-flex; color: var(--warning); flex-shrink: 0; }
  .mode { font-size: 10px; color: var(--tag-purple); border: 1px solid currentColor; border-radius: 3px; padding: 0 3px; line-height: 14px; flex-shrink: 0; }
  .spacer { flex: 1; }
  .conn-act { width: 22px; height: 22px; border: none; background: transparent; color: var(--text-muted); border-radius: var(--radius-sm); cursor: pointer; display: inline-flex; align-items: center; justify-content: center; opacity: 0.75; }
  .conn-act:hover { background: var(--bg-active); color: var(--accent-text); opacity: 1; }
  .spin { display: inline-flex; color: var(--accent); animation: spin 1s linear infinite; }
  @keyframes spin { to { transform: rotate(360deg); } }
  .conn-err { font-size: 11px; color: var(--error); padding: 0 6px 4px 24px; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .dbs { padding: 0 0 4px 24px; }
  .db-hint { display: flex; align-items: center; gap: 8px; font-size: 11.5px; color: var(--text-muted); padding: 3px 4px 5px; }
  .db-row { display: flex; align-items: center; gap: 5px; width: 100%; height: 24px; border: none; background: transparent; border-radius: var(--radius-sm); padding: 0 5px; cursor: pointer; text-align: left; color: var(--text-secondary); }
  .db-row:hover { background: var(--bg-hover); }
  .db-row.active { background: var(--bg-selected); color: var(--accent-text); }
  .db-num { font-family: var(--font-mono); font-size: 11px; color: var(--text-primary); flex-shrink: 0; }
  .db-row.active .db-num { color: var(--accent-text); font-weight: 600; }
  .db-alias { font-size: 11px; color: var(--text-secondary); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; max-width: 60px; }
  .db-keys { font-size: 10.5px; color: var(--text-muted); flex-shrink: 0; }
  .db-mem { margin-left: auto; display: inline-flex; align-items: center; gap: 4px; flex-shrink: 0; }
  .db-mem.none { font-size: 10px; color: var(--text-faint); }
  .bar { width: 30px; height: 4px; border-radius: 2px; background: var(--bg-active); overflow: hidden; display: inline-block; }
  .bar i { display: block; height: 100%; background: var(--accent); border-radius: 2px; }
  .mem-txt { font-size: 10px; color: var(--text-muted); }
  .db-note { font-size: 10.5px; color: var(--text-faint); padding: 4px; line-height: 1.4; }
  .tree-foot { padding: 8px; border-top: 1px solid var(--border); }
  .btn { display: inline-flex; align-items: center; justify-content: center; gap: 5px; height: 28px; padding: 0 10px; border: 1px solid var(--border); border-radius: var(--radius-sm); background: var(--bg-panel); color: var(--text-primary); font-size: 12px; cursor: pointer; }
  .btn.primary { background: var(--accent); border-color: var(--accent); color: #fff; }
  .btn.primary:hover { background: var(--accent-hover); }
  .btn.full { width: 100%; }
  .mini { border: 1px solid var(--border); background: var(--bg-panel); color: var(--text-primary); border-radius: 3px; font-size: 11px; padding: 1px 7px; cursor: pointer; }
  .mini:hover { background: var(--bg-hover); }
  .menu { position: fixed; z-index: 2000; min-width: 200px; background: var(--bg-panel); border: 1px solid var(--border-strong); border-radius: var(--radius-md); box-shadow: var(--shadow-lg); padding: 4px; display: flex; flex-direction: column; font-size: 12.5px; }
  .menu > button { text-align: left; border: none; background: transparent; padding: 6px 10px; border-radius: var(--radius-sm); cursor: pointer; color: var(--text-primary); }
  .menu > button:hover { background: var(--bg-hover); }
  .menu > button.danger { color: var(--error); }
  .sep { height: 1px; background: var(--border); margin: 4px 2px; }
  .menu-field { display: flex; align-items: center; gap: 5px; padding: 4px 6px; font-size: 11.5px; color: var(--text-muted); }
  .menu-field input { flex: 1; min-width: 0; height: 24px; border: 1px solid var(--border); background: var(--bg-input); color: var(--text-primary); border-radius: 3px; padding: 0 5px; font-size: 12px; }
  .env-opts { display: flex; gap: 3px; }
  .env-opts button { border: 1px solid var(--border); background: transparent; color: var(--text-secondary); border-radius: 3px; font-size: 11px; padding: 2px 5px; cursor: pointer; }
  .env-opts button.on { background: var(--accent-weak); color: var(--accent-text); border-color: var(--border-accent); }
</style>
