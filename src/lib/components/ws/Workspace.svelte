<script lang="ts">
  import { onMount, onDestroy, tick } from 'svelte';
  import { version as appVersion } from '../../../../src-tauri/tauri.conf.json';
  import { get } from 'svelte/store';
  import {
    tabs,
    activeTabId,
    activateTab,
    openTab,
    closeTab,
    togglePinTab,
    connRuntime,
    patchRuntime,
    refreshConnectionInfo,
    ensureConnected,
    prefs,
    savePrefs,
    applyTheme,
    loadPrefs,
    dbTabs,
    createKeyScoped,
    stopContentSearch,
    ensureDbTab,
    prepareDbTab,
    updateDbTab,
    type WsTab,
  } from '$lib/stores/workspace';
  import { savedConnections, tauriInvoke } from '$lib/stores/redis';
  import { liveCounts } from '$lib/stores/memoryPolicy';
  import { initAnalysisEvents, analysisJobs } from '$lib/stores/analysis';
  import { notify } from '$lib/stores/toast';
  import { errorText } from '$lib/stores/toast';
  import Icons from '$lib/components/Icons.svelte';
  import Toaster from '$lib/components/Toaster.svelte';
  import Modal from '$lib/components/Modal.svelte';
  import ConnectionManager from '$lib/components/ConnectionManager.svelte';
  import ConnectionTree from './ConnectionTree.svelte';
  import WorkspaceTabs from './WorkspaceTabs.svelte';
  import Home from './Home.svelte';
  import DbWorkspace from './DbWorkspace.svelte';
  import MemoryAnalysisPage from './MemoryAnalysisPage.svelte';
  import ConsolePage from './ConsolePage.svelte';
  import SlowLogPage from './SlowLogPage.svelte';
  import QueuesPage from './QueuesPage.svelte';

  let sidebarWidth = 252;
  let sidebarCollapsed = false;
  let dragging = false;
  let layoutEl: HTMLDivElement;
  let prefsInit = false;

  let managerOpen = false;
  let managerId: string | null = null;
  let settingsOpen = false;
  let shortcutsOpen = false;
  let createOpen = false;
  let createKey = '';
  let createType = 'string';
  let createValue = '';
  let createTtl = '';
  let createError = '';
  let creating = false;

  $: activeTab = $tabs.find((t) => t.id === $activeTabId) || $tabs[0];
  $: activeConnId = activeTab?.connectionId || null;
  $: rt = activeConnId ? $connRuntime[activeConnId] : null;

  let tickTimer: ReturnType<typeof setInterval> | null = null;
  let errorCheck: string | null = null;

  onMount(async () => {
    const p = loadPrefs();
    sidebarWidth = p.sidebarWidth;
    sidebarCollapsed = p.sidebarCollapsed;
    prefsInit = true;
    applyTheme(p.theme);
    try {
      await initAnalysisEvents();
    } catch (e) {
      console.warn('analysis events unavailable', e);
    }
    // 仅刷新已打开连接的信息（不自动连接任何保存的连接）
    tickTimer = setInterval(() => {
      for (const [id, r] of Object.entries(get(connRuntime))) {
        if (r.epoch) void refreshConnectionInfo(id);
      }
    }, 10000);
    // 恢复当前 DB 标签页：仅当该连接已在本次会话中打开时加载
    const cur = get(tabs).find((t) => t.id === get(activeTabId));
    if (cur?.kind === 'db' && cur.connectionId) {
      const r = get(connRuntime)[cur.connectionId];
      if (r?.epoch) void ensureDbTab(cur.id);
      else prepareDbTab(cur.id);
    }
  });

  onDestroy(() => {
    if (tickTimer) clearInterval(tickTimer);
  });

  function startDrag(e: MouseEvent) {
    e.preventDefault();
    dragging = true;
    const move = (ev: MouseEvent) => {
      const left = layoutEl?.getBoundingClientRect().left ?? 0;
      sidebarWidth = Math.max(190, Math.min(420, ev.clientX - left));
    };
    const up = () => {
      dragging = false;
      window.removeEventListener('mousemove', move);
      window.removeEventListener('mouseup', up);
      savePrefs({ sidebarWidth });
    };
    window.addEventListener('mousemove', move);
    window.addEventListener('mouseup', up);
  }

  function toggleSidebar() {
    sidebarCollapsed = !sidebarCollapsed;
    savePrefs({ sidebarCollapsed });
  }

  function toggleTheme() {
    const next = loadPrefs().theme === 'dark' ? 'light' : 'dark';
    savePrefs({ theme: next });
    applyTheme(next);
    prefs.update((p) => ({ ...p, theme: next }));
  }

  function activeDbTabId(): string | null {
    const t = get(activeTabId);
    const tab = get(tabs).find((x) => x.id === t);
    if (tab?.kind === 'db') return tab.id;
    const dbTab = get(tabs).find((x) => x.kind === 'db');
    return dbTab?.id || null;
  }

  function openCreateKey() {
    const id = activeDbTabId();
    if (!id) {
      notify('请先打开一个 DB 标签页', 'info');
      return;
    }
    if (get(activeTabId) !== id) activateTab(id);
    createKey = '';
    createType = 'string';
    createValue = '';
    createTtl = '';
    createError = '';
    createOpen = true;
  }

  async function submitCreateKey() {
    const id = activeDbTabId();
    if (!id) return;
    if (!createKey.trim()) {
      createError = '请输入 Key 名称';
      return;
    }
    creating = true;
    createError = '';
    try {
      const ttl = createTtl.trim() ? Number(createTtl.trim()) : undefined;
      if (ttl !== undefined && (!Number.isFinite(ttl) || ttl <= 0)) throw new Error('TTL 必须是正整数秒');
      await createKeyScoped(id, createKey, createType, createValue, ttl);
      createOpen = false;
    } catch (e) {
      createError = errorText(e);
    } finally {
      creating = false;
    }
  }

  function openCreateFor(tabId: string) {
    const tab = get(tabs).find((t) => t.id === tabId);
    if (!tab || tab.kind !== 'db') return;
    activateTab(tabId);
    openCreateKey();
  }

  function openTerminal() {
    const t = activeTab;
    const connId = t.connectionId || Object.values(get(connRuntime)).find((r) => r.epoch)?.connectionId;
    if (!connId) {
      notify('请先连接一个 Redis 实例', 'info');
      return;
    }
    openTab('console', connId, t.kind === 'db' ? t.db ?? 0 : 0);
  }

  function openMemory() {
    const connId = activeTab.connectionId || Object.values(get(connRuntime)).find((r) => r.epoch)?.connectionId;
    if (!connId) {
      notify('请先连接一个 Redis 实例', 'info');
      return;
    }
    openTab('memory', connId);
  }

  function openSlowlog() {
    const connId = activeTab.connectionId || Object.values(get(connRuntime)).find((r) => r.epoch)?.connectionId;
    if (!connId) {
      notify('请先连接一个 Redis 实例', 'info');
      return;
    }
    openTab('slowlog', connId);
  }

  function openQueues() {
    const connId = activeTab.connectionId || Object.values(get(connRuntime)).find((r) => r.epoch)?.connectionId;
    if (!connId) {
      notify('请先连接一个 Redis 实例', 'info');
      return;
    }
    openTab('queues', connId, activeTab.kind === 'db' ? activeTab.db ?? 0 : 0);
  }

  function newConnection() {
    managerId = null;
    managerOpen = true;
  }

  function editConnection(id: string | null) {
    managerId = id;
    managerOpen = true;
  }

  async function onConnected(id: string) {
    managerOpen = false;
    managerId = null;
    // 从连接表单进入时同步新的连接代次，不依赖用户再次点击连接树。
    try {
      const epoch = await tauriInvoke<string>('connection_epoch', { connectionId: id });
      if (get(connRuntime)[id]?.epoch === epoch) return;
      patchRuntime(id, { epoch, dbs: null, overview: null, lastAnalysis: {} });
      await refreshConnectionInfo(id, epoch);
    } catch (e) { notify(errorText(e), 'error'); }
  }

  async function focusKeySearch() {
    const id = activeDbTabId();
    if (!id) return;
    if (get(activeTabId) !== id) activateTab(id);
    await tick();
    window.dispatchEvent(new CustomEvent('ws-focus-key-search'));
  }

  async function focusContentSearch() {
    await tick();
    window.dispatchEvent(new CustomEvent('ws-focus-content-search'));
  }

  async function refreshCurrent() {
    const tab = activeTab;
    if (tab.kind === 'db') {
      const st = get(dbTabs)[tab.id];
      if (st?.scope) {
        await refreshConnectionInfo(st.connectionId);
        window.dispatchEvent(new CustomEvent('ws-refresh'));
      }
    } else if (tab.kind === 'memory' || tab.kind === 'slowlog') {
      window.dispatchEvent(new CustomEvent('ws-refresh'));
    }
  }

  async function escapeAction() {
    if (createOpen) {
      createOpen = false;
      return;
    }
    if (settingsOpen) {
      settingsOpen = false;
      return;
    }
    if (shortcutsOpen) {
      shortcutsOpen = false;
      return;
    }
    if (managerOpen) return;
    const tab = activeTab;
    if (tab.kind === 'db') {
      const st = get(dbTabs)[tab.id];
      if (st?.search?.scanning) {
        await stopContentSearch(tab.id);
        notify('已停止内容搜索');
      }
    }
  }

  function onGlobalKey(e: KeyboardEvent) {
    const target = e.target as HTMLElement | null;
    const typing = !!target && (target.tagName === 'INPUT' || target.tagName === 'TEXTAREA' || target.isContentEditable);
    const mod = e.ctrlKey || e.metaKey;
    if (e.key === 'F5') {
      e.preventDefault();
      if (!managerOpen && !settingsOpen && !createOpen) void refreshCurrent();
      return;
    }
    if (e.key === 'Escape') {
      if (document.querySelector('[aria-modal="true"]')) return; // Modal 自己处理
      void escapeAction();
      return;
    }
    if (mod && e.shiftKey && e.key.toLowerCase() === 'f') {
      e.preventDefault();
      void focusKeySearch();
      return;
    }
    if (mod && e.key.toLowerCase() === 'f' && !e.shiftKey) {
      if (typing) return;
      e.preventDefault();
      void focusContentSearch();
      return;
    }
    if (typing || managerOpen || settingsOpen || createOpen) return;
    if (mod && e.key.toLowerCase() === 'n') {
      e.preventDefault();
      openCreateKey();
    } else if (mod && e.key.toLowerCase() === 'm') {
      e.preventDefault();
      openMemory();
    } else if (mod && e.key === '`') {
      e.preventDefault();
      openTerminal();
    }
  }

  function tabTitle(t: WsTab | undefined) {
    return t ? t.title : '首页';
  }

  function fmtBytes(n: number): string {
    if (!Number.isFinite(n) || n <= 0) return '0 B';
    const units = ['B', 'KB', 'MB', 'GB', 'TB'];
    let v = n;
    let i = 0;
    while (v >= 1024 && i < units.length - 1) {
      v /= 1024;
      i += 1;
    }
    return `${v >= 100 || i === 0 ? v.toFixed(0) : v.toFixed(2)} ${units[i]}`;
  }
</script>

<svelte:window on:keydown={onGlobalKey} />

<div class="ws" bind:this={layoutEl} class:dragging>
  <!-- 顶部工具栏（44px） -->
  <header class="topbar">
    <div class="brand" title="RedisRust">
      <button class="icon-btn" title="收起/展开连接树" on:click={toggleSidebar}>
        <Icons name="bars" size={15} />
      </button>
      <span class="logo">Redis<span>Rust</span></span>
    </div>
    <div class="actions">
      <button class="btn" on:click={newConnection} title="新建连接"><Icons name="plus" size={13} /> 新建连接</button>
      <button class="btn" on:click={openCreateKey} title="新建 Key (Ctrl+N)"><Icons name="key" size={13} /> 新建 Key</button>
      <button class="btn" on:click={openTerminal} title="命令终端 (Ctrl+`)"><Icons name="terminal" size={13} /> 命令终端</button>
      <button class="btn" on:click={openMemory} title="多 DB 内存分析 (Ctrl+M)"><Icons name="bars" size={13} /> 内存分析</button>
      <button class="btn" on:click={openSlowlog} title="慢日志"><Icons name="clock" size={13} /> 慢日志</button>
      <button class="btn" on:click={openQueues} title="BullMQ 队列"><Icons name="queue" size={13} /> 队列</button>
    </div>
    <div class="spacer"></div>
    <div class="right">
      <button class="icon-btn" title={$prefs.theme === 'dark' ? '切换到浅色' : '切换到深色'} on:click={toggleTheme}>
        <Icons name={$prefs.theme === 'dark' ? 'bolt' : 'eye'} size={15} />
      </button>
      <button class="icon-btn" title="快捷键" on:click={() => (shortcutsOpen = true)}><Icons name="info" size={15} /></button>
      <button class="icon-btn" title="设置" on:click={() => (settingsOpen = true)}><Icons name="settings" size={15} /></button>
    </div>
  </header>

  <div class="body" style={sidebarCollapsed ? 'grid-template-columns: 0 1fr' : `grid-template-columns: ${sidebarWidth}px 1fr`}>
    {#if !sidebarCollapsed}
      <aside class="sidebar">
        <ConnectionTree onManage={editConnection} />
      </aside>
      <!-- svelte-ignore a11y_no_static_element_interactions -->
      <div class="handle" class:active={dragging} on:mousedown={startDrag}></div>
    {/if}

    <main class="main">
      <WorkspaceTabs />

      <section class="content">
        {#if activeTab?.kind === 'home'}
          <Home onNewConnection={newConnection} />
        {:else if activeTab?.kind === 'db'}
          {#key activeTab.id}
            <DbWorkspace tab={activeTab} onOpenCreate={() => openCreateFor(activeTab.id)} />
          {/key}
        {:else if activeTab?.kind === 'memory'}
          {#key activeTab.connectionId}
            <MemoryAnalysisPage connectionId={activeTab.connectionId || ''} />
          {/key}
        {:else if activeTab?.kind === 'console'}
          <ConsolePage tab={activeTab} />
        {:else if activeTab?.kind === 'slowlog'}
          <SlowLogPage tab={activeTab} />
        {:else if activeTab?.kind === 'queues'}
          <QueuesPage tab={activeTab} />
        {/if}
      </section>
    </main>
  </div>

  <!-- 底部状态栏（26px） -->
  <footer class="statusbar">
    {#if rt?.epoch && activeConnId}
      <span class="st-item"><i class="dot on"></i> 已连接</span>
      <span class="st-item">{savedConnections ? $savedConnections.find((c) => c.id === activeConnId)?.name || activeConnId : activeConnId}</span>
      {@const analysis = $analysisJobs[activeConnId]}
      {#if analysis?.sampling || (analysis?.jobId && !analysis.snapshot?.finishedAt)}
        <button class="st-item analysis-link" on:click={openMemory}>
          {analysis.sampling ? '内存抽样中' : analysis.snapshot?.state === 'paused' ? '内存分析已暂停' : '内存分析中'}
          {#if !analysis.sampling && analysis.snapshot?.currentDb != null}
            DB{analysis.snapshot.currentDb} · {(analysis.progress[analysis.snapshot.currentDb]?.measured ?? 0).toLocaleString()} keys
          {/if}
        </button>
      {/if}
      {#if activeTab?.kind === 'db'}<span class="st-item">DB{activeTab.db ?? 0}</span>{/if}
      {#if rt.overview}
        <span class="st-item">v{rt.overview.version}</span>
        <span class="st-item">{rt.overview.mode === 'cluster' ? 'Cluster' : rt.overview.mode === 'sentinel' ? 'Sentinel' : '单机'} · {rt.overview.role}</span>
        <span class="st-item">Key {Object.values(liveCounts(rt.dbs, rt.overview)).reduce((n, count) => n + count, 0).toLocaleString()}</span>
        <span class="st-item">内存 {fmtBytes(rt.overview.usedMemory)}</span>
        <span class="st-item">连接 {rt.overview.connectedClients}</span>
        {#if rt.overview.nodes > 1}<span class="st-item">节点 {rt.overview.nodes}</span>{/if}
        {#if rt.overview.uptimeSeconds > 0}<span class="st-item">运行 {Math.floor(rt.overview.uptimeSeconds / 3600)}h</span>{/if}
      {/if}
      {#if savedConnections && $savedConnections.find((c) => c.id === activeConnId)?.readOnly}<span class="st-item ro">只读</span>{/if}
    {:else}
      <span class="st-item"><i class="dot"></i> 未连接</span>
      <span class="st-item">启动时不会自动连接 · 在左侧选择连接或新建连接</span>
    {/if}
    <span class="spacer"></span>
    <span class="st-item muted">RedisRust {appVersion}</span>
  </footer>
</div>

<!-- 新建 Key -->
{#if createOpen}
  <Modal title="新建 Key" width={480} onClose={() => (createOpen = false)}>
    <div class="form">
      <label>Key 名称<input bind:value={createKey} placeholder="例如 user:42:profile" /></label>
      <label>类型
        <select bind:value={createType}>
          <option value="string">string</option>
          <option value="hash">hash（field:value 或 JSON 对象）</option>
          <option value="list">list</option>
          <option value="set">set</option>
          <option value="zset">zset（score member）</option>
        </select>
      </label>
      <label>初始值<textarea rows="4" bind:value={createValue} placeholder="String 直接填写；Hash 填写 field:value 或 JSON"></textarea></label>
      <label>TTL（秒，留空表示永不过期）<input bind:value={createTtl} placeholder="例如 3600" /></label>
      {#if createError}<div class="err">{createError}</div>{/if}
      <div class="form-foot">
        <button class="btn" on:click={() => (createOpen = false)}>取消</button>
        <button class="btn primary" disabled={creating} on:click={submitCreateKey}>{creating ? '创建中…' : '创建'}</button>
      </div>
    </div>
  </Modal>
{/if}

<!-- 设置 -->
{#if settingsOpen}
  <Modal title="设置" width={460} onClose={() => (settingsOpen = false)}>
    <div class="form">
      <div class="row">
        <span>主题</span>
        <div class="seg">
          <button class:on={$prefs.theme === 'light'} on:click={() => { savePrefs({ theme: 'light' }); applyTheme('light'); prefs.update((p) => ({ ...p, theme: 'light' })); }}>浅色</button>
          <button class:on={$prefs.theme === 'dark'} on:click={() => { savePrefs({ theme: 'dark' }); applyTheme('dark'); prefs.update((p) => ({ ...p, theme: 'dark' })); }}>深色</button>
        </div>
      </div>
      <div class="row">
        <span>详情面板位置</span>
        <div class="seg">
          <button class:on={$prefs.detailDock === 'right'} on:click={() => { savePrefs({ detailDock: 'right' }); prefs.update((p) => ({ ...p, detailDock: 'right' })); }}>右侧</button>
          <button class:on={$prefs.detailDock === 'bottom'} on:click={() => { savePrefs({ detailDock: 'bottom' }); prefs.update((p) => ({ ...p, detailDock: 'bottom' })); }}>底部</button>
        </div>
      </div>
      <label>默认分隔符
        <input value={$prefs.delimiter} maxlength="3" on:change={(e) => { const v = (e.currentTarget as HTMLInputElement).value; savePrefs({ delimiter: v }); prefs.update((p) => ({ ...p, delimiter: v })); }} />
      </label>
      <div class="about">
        <b>RedisRust {appVersion}</b> · 基于 redis-manager（MIT）自主改造，产品标识、密钥存储与本地存储均与原应用隔离。
      </div>
      <div class="form-foot">
        <button class="btn" on:click={() => (shortcutsOpen = true)}>查看快捷键</button>
        <button class="btn primary" on:click={() => (settingsOpen = false)}>完成</button>
      </div>
    </div>
  </Modal>
{/if}

<!-- 快捷键 -->
{#if shortcutsOpen}
  <Modal title="快捷键" width={440} onClose={() => (shortcutsOpen = false)}>
    <table class="keys">
      <tbody>
        <tr><td><kbd>Ctrl</kbd> + <kbd>F</kbd></td><td>聚焦当前视图的搜索区（Key 搜索 / 详情内容搜索 / 终端输入）</td></tr>
        <tr><td><kbd>Ctrl</kbd> + <kbd>Shift</kbd> + <kbd>F</kbd></td><td>聚焦 Key 名称搜索框</td></tr>
        <tr><td><kbd>F5</kbd></td><td>刷新当前视图（不重载窗口）</td></tr>
        <tr><td><kbd>Esc</kbd></td><td>关闭最上层浮层；否则停止当前内容搜索</td></tr>
        <tr><td><kbd>Ctrl</kbd> + <kbd>N</kbd></td><td>新建 Key</td></tr>
        <tr><td><kbd>Ctrl</kbd> + <kbd>M</kbd></td><td>打开内存分析</td></tr>
        <tr><td><kbd>Ctrl</kbd> + <kbd>`</kbd></td><td>打开命令终端</td></tr>
        <tr><td>双击标签页</td><td>固定 / 取消固定标签页</td></tr>
        <tr><td>中文输入法</td><td>组合输入期间的 Enter 不会提交搜索</td></tr>
      </tbody>
    </table>
  </Modal>
{/if}

{#if managerOpen}
  <div class="modal-wrap">
    <div class="modal-card">
      <div class="modal-head">
        <b>{managerId ? '编辑连接' : '新建连接'}</b>
        <button class="icon-btn" on:click={() => { managerOpen = false; managerId = null; }}><Icons name="close" size={15} /></button>
      </div>
      <div class="modal-body">
        {#key managerId}
          <ConnectionManager variant="modal" initialId={managerId ?? 'new'} onConnected={onConnected} onClose={() => { managerOpen = false; managerId = null; }} />
        {/key}
      </div>
    </div>
  </div>
{/if}

<Toaster />

<style>
  .analysis-link { color: var(--accent-text); cursor: pointer; background: transparent; border: none; font: inherit; }
  .ws {
    height: 100vh;
    display: grid;
    grid-template-rows: var(--topbar-h) minmax(0, 1fr) var(--statusbar-h);
    background: var(--bg-app);
    color: var(--text-primary);
  }
  .ws.dragging { cursor: col-resize; user-select: none; }
  .topbar {
    display: flex; align-items: center; gap: 10px; padding: 0 10px;
    background: var(--bg-topbar); border-bottom: 1px solid var(--border);
  }
  .brand { display: flex; align-items: center; gap: 8px; }
  .logo { font-weight: 700; font-size: 15px; letter-spacing: 0.2px; color: var(--text-primary); }
  .logo span { color: var(--accent); }
  .actions { display: flex; align-items: center; gap: 4px; }
  .spacer { flex: 1; }
  .right { display: flex; align-items: center; gap: 2px; }
  .icon-btn {
    display: inline-flex; align-items: center; justify-content: center; width: 28px; height: 28px;
    border: 1px solid transparent; border-radius: var(--radius-sm); background: transparent; color: var(--text-secondary); cursor: pointer;
  }
  .icon-btn:hover { background: var(--bg-hover); color: var(--text-primary); }
  .btn {
    display: inline-flex; align-items: center; gap: 5px; height: 28px; padding: 0 10px;
    border: 1px solid var(--border); border-radius: var(--radius-sm); background: var(--bg-panel); color: var(--text-primary);
    font-size: 12px; cursor: pointer; white-space: nowrap;
  }
  .btn:hover { background: var(--bg-hover); border-color: var(--border-strong); }
  .btn.primary { background: var(--accent); border-color: var(--accent); color: #fff; }
  .btn.primary:hover { background: var(--accent-hover); }
  .btn:disabled { opacity: 0.6; cursor: default; }
  .body { display: grid; min-height: 0; position: relative; }
  .sidebar { background: var(--bg-sidebar); border-right: 1px solid var(--border); min-height: 0; overflow: hidden; }
  .handle { position: absolute; top: 0; bottom: 0; width: 5px; margin-left: -2px; cursor: col-resize; z-index: 5; }
  .handle:hover, .handle.active { background: var(--accent-weak); }
  .main { display: grid; grid-template-rows: var(--tabbar-h) minmax(0, 1fr); min-width: 0; min-height: 0; background: var(--bg-panel); }
  .content { min-height: 0; min-width: 0; overflow: hidden; display: flex; flex-direction: column; }
  .statusbar {
    display: flex; align-items: center; gap: 14px; padding: 0 12px; font-size: 11.5px;
    background: var(--bg-topbar); border-top: 1px solid var(--border); color: var(--text-secondary); white-space: nowrap; overflow: hidden;
  }
  .statusbar .st-item { display: inline-flex; align-items: center; gap: 5px; }
  .statusbar .muted { color: var(--text-muted); }
  .statusbar .ro { color: var(--warning); font-weight: 600; }
  .dot { width: 7px; height: 7px; border-radius: 50%; background: var(--text-faint); display: inline-block; }
  .dot.on { background: var(--success); }
  .form { display: flex; flex-direction: column; gap: 12px; font-size: 12.5px; }
  .form label { display: flex; flex-direction: column; gap: 5px; color: var(--text-secondary); }
  .form input, .form select, .form textarea {
    background: var(--bg-input); border: 1px solid var(--border); border-radius: var(--radius-sm); color: var(--text-primary);
    padding: 6px 8px; font-size: 12.5px; font-family: inherit; outline: none;
  }
  .form textarea { font-family: var(--font-mono); resize: vertical; }
  .form input:focus, .form select:focus, .form textarea:focus { border-color: var(--border-focus); }
  .form-foot { display: flex; justify-content: flex-end; gap: 8px; margin-top: 4px; }
  .row { display: flex; align-items: center; justify-content: space-between; gap: 10px; color: var(--text-secondary); }
  .seg { display: inline-flex; border: 1px solid var(--border); border-radius: var(--radius-sm); overflow: hidden; }
  .seg button { border: none; background: transparent; color: var(--text-secondary); padding: 5px 14px; font-size: 12px; cursor: pointer; }
  .seg button.on { background: var(--accent-weak); color: var(--accent-text); font-weight: 600; }
  .err { color: var(--error); font-size: 12px; }
  .about { font-size: 12px; color: var(--text-muted); line-height: 1.6; padding-top: 6px; border-top: 1px solid var(--border); }
  table.keys { width: 100%; border-collapse: collapse; font-size: 12.5px; }
  table.keys td { padding: 6px 4px; border-bottom: 1px solid var(--border); vertical-align: top; }
  table.keys td:first-child { white-space: nowrap; color: var(--text-secondary); width: 160px; }
  kbd {
    display: inline-block; padding: 1px 5px; border: 1px solid var(--border-strong); border-bottom-width: 2px;
    border-radius: 4px; font-family: var(--font-mono); font-size: 11px; background: var(--bg-raised); color: var(--text-primary);
  }
  .modal-wrap { position: fixed; inset: 0; background: rgba(10, 14, 22, 0.45); z-index: 1000; display: flex; align-items: center; justify-content: center; }
  .modal-card { width: min(880px, 94vw); height: min(720px, 90vh); background: var(--bg-panel); border: 1px solid var(--border-strong); border-radius: var(--radius-lg); box-shadow: var(--shadow-lg); display: flex; flex-direction: column; overflow: hidden; }
  .modal-head { display: flex; align-items: center; justify-content: space-between; padding: 10px 14px; border-bottom: 1px solid var(--border); font-size: 13.5px; }
  .modal-body { flex: 1; min-height: 0; overflow: auto; }
</style>
