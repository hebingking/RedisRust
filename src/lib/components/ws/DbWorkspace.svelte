<script lang="ts">
  import { onMount, onDestroy, tick } from 'svelte';
  import Icons from '$lib/components/Icons.svelte';
  import KeyWindow from './KeyWindow.svelte';
  import KeyDetailPanel from './KeyDetailPanel.svelte';
  import {
    dbTabs,
    connRuntime,
    ensureDbTab,
    reconnectTab,
    browseTab,
    loadMoreKeys,
    closeDetail,
    updateDbTab,
    prefs,
    savePrefs,
    type WsTab,
    type BrowseMode,
    type DbTabState,
  } from '$lib/stores/workspace';
  import { savedConnections } from '$lib/stores/redis';

  export let tab: WsTab;
  export let onOpenCreate: () => void = () => {};

  let searchEl: HTMLInputElement;
  let splitEl: HTMLDivElement;
  let dragging = false;

  $: st = $dbTabs[tab.id] as DbTabState | undefined;
  $: rt = tab.connectionId ? $connRuntime[tab.connectionId] : undefined;
  $: connected = !!st?.scope;
  $: conn = $savedConnections.find((c) => c.id === tab.connectionId);
  $: readOnly = !!conn?.readOnly;
  $: dock = $prefs.detailDock;
  let folderCount = 0;
  let metaLoading = false;
  let keyList: KeyWindow | undefined;
  $: crumbs = st?.treeMode === 'tree' ? st.crumbs : [];

  function enterFolder(path: string, name?: string) {
    const next = name !== undefined ? [...crumbs, { path, name }]
      : crumbs.slice(0, crumbs.findIndex((c) => c.path === path) + 1);
    updateDbTab(tab.id, { folderPath: path, crumbs: next });
  }

  function goUp() {
    enterFolder(crumbs[crumbs.length - 2]?.path ?? '');
  }

  function setPattern(pattern: string) {
    if (pattern.trim()) updateDbTab(tab.id, { pattern });
    else void browseTab(tab.id, { pattern });
  }

  function refreshKeys() {
    void browseTab(tab.id);
  }

  function submitSearch() {
    if (st?.pattern.trim()) refreshKeys();
  }

  function onSearchKey(e: KeyboardEvent) {
    if (e.key === 'Enter' && !e.isComposing && e.keyCode !== 229) {
      e.preventDefault();
      submitSearch();
    }
  }

  function setMode(mode: BrowseMode) {
    if (!st) return;
    void browseTab(tab.id, { reset: true, mode });
  }

  function setType(type: string) {
    if (!st) return;
    void browseTab(tab.id, { reset: true, type });
  }

  function setDelimiter(v: string) {
    if (!st) return;
    updateDbTab(tab.id, { delimiter: v, folderPath: '', crumbs: [] });
  }

  function setTreeMode(mode: 'tree' | 'flat') {
    updateDbTab(tab.id, { treeMode: mode });
  }

  function toggleDetail() {
    if (!st?.detailOpen) {
      if (st?.selectedKeyB64 != null) updateDbTab(tab.id, { detailOpen: true });
      else keyList?.openVisible();
    } else {
      closeDetail(tab.id);
    }
  }

  async function connectTab() {
    await ensureDbTab(tab.id);
  }

  // ─── 键盘与面板拖拽 ───────────────────────────────────────────────────────────

  function onFocusKeySearch() {
    void tick().then(() => {
      searchEl?.focus();
      searchEl?.select();
    });
  }

  function startDrag(e: MouseEvent) {
    e.preventDefault();
    dragging = true;
    const move = (ev: MouseEvent) => {
      if (!splitEl) return;
      const rect = splitEl.getBoundingClientRect();
      const ratio = dock === 'right' ? (ev.clientX - rect.left) / rect.width : (ev.clientY - rect.top) / rect.height;
      const clamped = Math.max(0.28, Math.min(0.75, dock === 'right' ? ratio : 1 - ratio));
      const width = Math.round(clamped * 460);
      savePrefs({ sidebarWidth: $prefs.sidebarWidth });
      void width;
    };
    const up = () => {
      dragging = false;
      window.removeEventListener('mousemove', move);
      window.removeEventListener('mouseup', up);
    };
    window.addEventListener('mousemove', move);
    window.addEventListener('mouseup', up);
  }

  onMount(() => {
    window.addEventListener('ws-focus-key-search', onFocusKeySearch);
    window.addEventListener('ws-refresh', refreshKeys);
  });
  onDestroy(() => {
    window.removeEventListener('ws-focus-key-search', onFocusKeySearch);
    window.removeEventListener('ws-refresh', refreshKeys);
  });
</script>

<div class="dbws">
  {#if !st}
    <div class="center"><span class="spin"><Icons name="refresh" size={16} /></span> 加载工作区…</div>
  {:else if !connected}
    <div class="center">
      {#if st.connecting || rt?.opening}
        <span class="spin"><Icons name="refresh" size={16} /></span> 正在连接 {conn?.name || st.connectionId} · DB{st.db}…
      {:else}
        <div class="gate">
          <div class="gate-icon"><Icons name="database" size={22} /></div>
          <b>{conn?.name || st.connectionId} · DB{st.db}</b>
          <p class="gate-url">{conn?.url || '连接配置不可用'}</p>
          {#if st.connectError || rt?.error}
            <div class="gate-err"><Icons name="alert" size={13} /> {st.connectError || rt?.error}</div>
          {/if}
          <div class="gate-actions">
            {#if conn}
              <button class="btn primary" on:click={connectTab}><Icons name="plug" size={13} /> 连接并打开</button>
              <button class="btn" on:click={() => reconnectTab(tab.id)} title="断开后使用保存的配置重新连接"><Icons name="retry" size={13} /> 重新连接</button>
            {:else}
              <span class="muted">该标签页对应的连接已被删除，请关闭标签页。</span>
            {/if}
          </div>
          {#if readOnly}<div class="gate-note">当前连接为只读模式：可浏览与搜索，写操作会被后端拒绝。</div>{/if}
        </div>
      {/if}
    </div>
  {:else}
    <!-- 顶部：面包屑 + 浏览工具栏 -->
    <div class="bar">
      <div class="bar-row">
        <button class="icon-btn" title="返回上一级目录" disabled={!st.folderPath || st.treeMode === 'flat'} on:click={goUp}><Icons name="arrow-left" size={14} /></button>
        <button class="icon-btn" title="刷新 (F5)" on:click={refreshKeys}><span class:spinning={st.loading || st.loadingMore}><Icons name="refresh" size={14} /></span></button>
        <nav class="crumbs" aria-label="键路径面包屑">
          <button class="crumb" on:click={() => enterFolder('')}>{conn?.name || '实例'}</button>
          <span class="sep">/</span>
          <button class="crumb" class:last={crumbs.length === 0} on:click={() => enterFolder('')}>
            DB{st.db}{conn?.dbAliases?.[String(st.db)] ? ` · ${conn.dbAliases[String(st.db)]}` : ''}
          </button>
          {#each crumbs as c (c.path)}
            <span class="sep">/</span>
            <button class="crumb" class:last={c.path === st.folderPath} on:click={() => enterFolder(c.path)}>{c.name}</button>
          {/each}
          {#if st.treeMode === 'tree' && st.folderPath}
            <span class="crumb-current">({folderCount} keys)</span>
          {/if}
        </nav>
        <span class="bar-spacer"></span>
        {#if readOnly}<span class="ro-badge" title="后端会拒绝所有写命令"><Icons name="lock" size={11} /> 只读</span>{/if}
        <button class="icon-btn" title="切换树形 / 平铺" on:click={() => setTreeMode(st.treeMode === 'tree' ? 'flat' : 'tree')}>
          <Icons name={st.treeMode === 'tree' ? 'tree' : 'flat'} size={14} />
        </button>
        <button class="btn" on:click={onOpenCreate}><Icons name="plus" size={12} /> 新建 Key</button>
      </div>

      <div class="bar-row search-row">
        <div class="search-field">
          <select value={st.mode} title="Key 名称搜索方式" on:change={(e) => setMode((e.currentTarget as HTMLSelectElement).value as BrowseMode)}>
            <option value="contains">包含</option>
            <option value="prefix">前缀</option>
            <option value="exact">精确</option>
            <option value="glob">Glob</option>
          </select>
          <input
            bind:this={searchEl}
            class="key-search"
            value={st.pattern}
            placeholder={st.mode === 'exact' ? '输入完整 Key 名称（按字面精确查找，不解释通配符）' : st.mode === 'glob' ? 'Redis 通配符，例如 user:*:profile' : '搜索 Key 名称（Ctrl+Shift+F）'}
            on:input={(e) => setPattern(e.currentTarget.value)}
            on:keydown={onSearchKey}
          />
          {#if st.pattern}
            <button class="field-clear" title="清空" on:click={() => setPattern('')}><Icons name="close" size={11} /></button>
          {/if}
          <button class="btn primary" disabled={!st.pattern.trim()} on:click={submitSearch}><Icons name="search" size={12} /> 搜索</button>
        </div>
        <select class="type-select" value={st.typeFilter} title="按类型筛选（服务端 SCAN TYPE）" on:change={(e) => setType((e.currentTarget as HTMLSelectElement).value)}>
          <option value="all">全部类型</option>
          <option value="string">string</option>
          <option value="hash">hash</option>
          <option value="list">list</option>
          <option value="set">set</option>
          <option value="zset">zset</option>
          <option value="stream">stream</option>
          <option value="array">array</option>
        </select>
        <label class="delim" title="目录分隔符">
          分隔符
          <input value={st.delimiter} maxlength="3" on:change={(e) => setDelimiter((e.currentTarget as HTMLInputElement).value)} />
        </label>
        <span class="bar-spacer"></span>
        {#if metaLoading && st.loaded > 0}<span class="meta-hint"><span class="spin"><Icons name="refresh" size={11} /></span> 正在读取元数据</span>{/if}
        <button class="btn" class:on={st.detailOpen} title={st.detailOpen ? '收起详情面板' : '展开详情面板'} on:click={toggleDetail}>
          <Icons name="layers" size={12} /> {st.detailOpen ? '收起详情' : '展开详情'}
        </button>
      </div>
    </div>

    <!-- 主体：左侧 Key 列表 + 详情面板 -->
    <div class="split" class:dock-bottom={dock === 'bottom' && st.detailOpen} class:no-detail={!st.detailOpen} bind:this={splitEl}>
      <section class="keys-pane">
        {#if st.loading}
          <div class="pane-state"><span class="spin"><Icons name="refresh" size={15} /></span> {st.appliedPattern ? '正在搜索 Key…' : '正在加载 Key…'}</div>
        {:else if st.error && !st.loaded}
          <div class="pane-state err">
            <Icons name="alert" size={16} />
            <div><b>读取失败</b><p>{st.error}</p></div>
            {#if st.error.includes('代次') || st.error.includes('连接已关闭')}
              <button class="btn primary" on:click={() => reconnectTab(tab.id)}>重新连接</button>
            {:else}
              <button class="btn" on:click={refreshKeys}>重试</button>
            {/if}
          </div>
        {:else if st.loaded === 0}
          <div class="pane-state">
            <Icons name="search" size={18} />
            <div>
              {#if !st.appliedPattern && st.typeFilter === 'all'}
                <b>{st.exhausted ? '当前 DB 暂无 Key' : '本批暂无 Key，可继续加载'}</b>
              {:else}
                <b>{st.exhausted ? '没有匹配的 Key' : '本批未匹配，可继续加载'}</b>
                <p>当前条件：{st.appliedPattern ? (st.mode === 'glob' ? 'Glob' : st.mode === 'exact' ? '精确' : st.mode === 'prefix' ? '前缀' : '包含') + ' “' + st.appliedPattern + '”' : '全部 Key'}{st.typeFilter !== 'all' ? ` · 类型 ${st.typeFilter}` : ''}。</p>
              {/if}
            </div>
          </div>
        {:else if st.scope && st.sessionId != null}
          {#key JSON.stringify([st.sessionId, st.treeMode, st.folderPath, st.delimiter])}
            <KeyWindow bind:this={keyList} bind:folderCount bind:metaLoading
              tabId={tab.id} scope={st.scope} sessionId={st.sessionId}
              tree={st.treeMode === 'tree'} folder={st.folderPath} delimiter={st.delimiter}
              selected={st.selectedKeyB64} loaded={st.loaded} revision={st.metaRevision}
              {enterFolder} />
          {/key}
        {/if}

        {#if st.error && st.loaded}<div class="append-error">{st.error}</div>{/if}
        {#if st.sessionId != null}
          <div class="pane-foot">
            <span title="当前浏览会话已去重的 Key 数">
              已加载 <b>{st.loaded.toLocaleString()}</b>
              {#if st.exhausted}<span class="done">· 已完成</span>{:else}<span class="more-note">· 未扫完</span>{/if}
            </span>
            <span class="spacer"></span>
            {#if !st.exhausted && !st.loading}
              {#if st.loadAll}
                <button class="btn" title="完成在途批次后停止" on:click={() => updateDbTab(tab.id, { loadAll: false })}>停止加载</button>
              {:else}
                <button class="btn" disabled={st.loadingMore} on:click={() => loadMoreKeys(tab.id)}>
                  {st.loadingMore ? '扫描中…' : '加载更多'}
                </button>
                <button class="btn" disabled={st.loadingMore} title="连续扫描当前查询，直到游标结束，可随时停止" on:click={() => loadMoreKeys(tab.id, true)}>加载全部</button>
              {/if}
            {/if}
          </div>
        {/if}
      </section>

      {#if st.detailOpen}
        <!-- svelte-ignore a11y_no_static_element_interactions -->
        <div class="splitter" on:mousedown={startDrag} title="拖动调整详情面板大小（占位）"></div>
        <section class="detail-pane">
          <KeyDetailPanel {tab} />
        </section>
      {/if}
    </div>
  {/if}
</div>

<style>
  .dbws { flex: 1; display: flex; flex-direction: column; min-height: 0; min-width: 0; background: var(--bg-panel); }
  .center { flex: 1; display: flex; flex-direction: column; align-items: center; justify-content: center; gap: 10px; color: var(--text-secondary); font-size: 13px; }
  .gate { display: flex; flex-direction: column; align-items: center; gap: 8px; padding: 28px 34px; border: 1px solid var(--border); border-radius: var(--radius-xl); background: var(--bg-raised); min-width: 360px; max-width: 520px; text-align: center; box-shadow: var(--shadow-sm); }
  .gate-icon { width: 44px; height: 44px; border-radius: 12px; background: var(--accent-weak); color: var(--accent); display: flex; align-items: center; justify-content: center; }
  .gate b { font-size: 14px; }
  .gate-url { font-family: var(--font-mono); font-size: 11.5px; color: var(--text-muted); word-break: break-all; }
  .gate-err { display: flex; align-items: center; gap: 6px; color: var(--error); font-size: 12px; background: var(--error-weak); padding: 6px 10px; border-radius: var(--radius-sm); max-width: 100%; word-break: break-word; }
  .gate-actions { display: flex; gap: 8px; margin-top: 4px; }
  .gate-note { font-size: 11.5px; color: var(--warning); }
  .muted { color: var(--text-muted); font-size: 12px; }
  .bar { display: flex; flex-direction: column; border-bottom: 1px solid var(--border); background: var(--bg-panel); flex-shrink: 0; }
  .bar-row { display: flex; align-items: center; gap: 6px; padding: 6px 10px; min-width: 0; }
  .search-row { padding-top: 0; padding-bottom: 8px; }
  .icon-btn { width: 28px; height: 28px; display: inline-flex; align-items: center; justify-content: center; border: 1px solid transparent; border-radius: var(--radius-sm); background: transparent; color: var(--text-secondary); cursor: pointer; flex-shrink: 0; }
  .icon-btn:hover:not(:disabled) { background: var(--bg-hover); color: var(--text-primary); }
  .icon-btn:disabled { opacity: 0.4; cursor: default; }
  .spinning { animation: spin 0.9s linear infinite; }
  @keyframes spin { to { transform: rotate(360deg); } }
  .crumbs { display: flex; align-items: center; gap: 2px; overflow: hidden; white-space: nowrap; flex: 1; min-width: 0; font-size: 12.5px; }
  .crumb { border: none; background: transparent; color: var(--text-secondary); padding: 3px 5px; border-radius: var(--radius-sm); cursor: pointer; overflow: hidden; text-overflow: ellipsis; max-width: 180px; font-family: var(--font-mono); font-size: 12px; }
  .crumb:hover { background: var(--bg-hover); color: var(--text-primary); }
  .crumb.last { color: var(--text-primary); font-weight: 600; }
  .sep { color: var(--text-faint); }
  .crumb-current { color: var(--text-muted); font-size: 11.5px; padding-left: 4px; }
  .bar-spacer { flex: 1; }
  .spacer { flex: 1; }
  .ro-badge { display: inline-flex; align-items: center; gap: 3px; font-size: 11px; color: var(--warning); background: var(--warning-weak); padding: 2px 6px; border-radius: 3px; font-weight: 600; }
  .btn { display: inline-flex; align-items: center; gap: 5px; height: 28px; padding: 0 10px; border: 1px solid var(--border); border-radius: var(--radius-sm); background: var(--bg-panel); color: var(--text-primary); font-size: 12px; cursor: pointer; white-space: nowrap; }
  .btn:hover:not(:disabled) { background: var(--bg-hover); border-color: var(--border-strong); }
  .btn.primary { background: var(--accent); border-color: var(--accent); color: #fff; }
  .btn.primary:hover:not(:disabled) { background: var(--accent-hover); }
  .btn.on { background: var(--accent-weak); color: var(--accent-text); border-color: var(--border-accent); }
  .btn:disabled { opacity: 0.55; cursor: default; }
  .search-field { display: flex; flex-direction: row; align-items: center; gap: 0; height: 30px; background: var(--bg-input); border: 1px solid var(--border); border-radius: var(--radius-sm); min-width: 0; flex: 1; max-width: 720px; }
  .search-field:focus-within { border-color: var(--border-focus); }
  .search-field select { border: none; outline: none; background: var(--bg-raised); color: var(--text-secondary); height: 100%; padding: 0 6px; font-size: 12px; border-right: 1px solid var(--border); border-radius: var(--radius-sm) 0 0 var(--radius-sm); }
  .key-search { flex: 1; min-width: 0; border: none; outline: none; background: transparent; color: var(--text-primary); font-family: var(--font-mono); font-size: 12px; padding: 0 8px; height: 100%; }
  .field-clear { border: none; background: transparent; color: var(--text-muted); cursor: pointer; display: inline-flex; padding: 0 4px; }
  .search-field .btn { margin: 2px; height: 24px; }
  .type-select { height: 30px; border: 1px solid var(--border); background: var(--bg-input); color: var(--text-primary); border-radius: var(--radius-sm); padding: 0 6px; font-size: 12px; outline: none; }
  .delim { display: inline-flex; align-items: center; gap: 4px; font-size: 11.5px; color: var(--text-muted); }
  .delim input { width: 34px; height: 30px; text-align: center; border: 1px solid var(--border); background: var(--bg-input); color: var(--text-primary); border-radius: var(--radius-sm); font-family: var(--font-mono); font-size: 12px; outline: none; }
  .meta-hint { display: inline-flex; align-items: center; gap: 4px; font-size: 11px; color: var(--text-muted); }
  .split { flex: 1; display: grid; grid-template-columns: minmax(300px, 1fr) 5px minmax(420px, 46%); min-height: 0; min-width: 0; }
  .split.no-detail { grid-template-columns: minmax(300px, 1fr); }
  .split.dock-bottom { grid-template-columns: minmax(300px, 1fr); grid-template-rows: minmax(160px, 42%) 5px minmax(200px, 1fr); }
  .keys-pane { display: flex; flex-direction: column; min-height: 0; min-width: 0; overflow: hidden; }
  .splitter { background: var(--border); cursor: col-resize; }
  .split.dock-bottom .splitter { cursor: row-resize; }
  .splitter:hover { background: var(--accent); }
  .detail-pane { min-height: 0; min-width: 0; overflow: hidden; display: flex; flex-direction: column; background: var(--bg-panel); }
  .pane-state { flex: 1; display: flex; align-items: center; justify-content: center; gap: 12px; padding: 26px; color: var(--text-secondary); font-size: 12.5px; text-align: left; }
  .pane-state.err { color: var(--error); }
  .pane-state.err p { color: var(--text-secondary); margin-top: 3px; max-width: 480px; word-break: break-word; }
  .append-error { color: var(--error); font-size: 12px; padding: 4px 10px; }
  .pane-foot { display: flex; align-items: center; gap: 8px; padding: 5px 10px; border-top: 1px solid var(--border); font-size: 11.5px; color: var(--text-muted); background: var(--bg-raised); flex-shrink: 0; }
  .pane-foot b { color: var(--text-secondary); font-weight: 600; }
  .pane-foot .done { color: var(--success); }
  .pane-foot .more-note { color: var(--warning); }
</style>
