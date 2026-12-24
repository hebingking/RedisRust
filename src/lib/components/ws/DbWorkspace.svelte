<script lang="ts">
  import { onMount, onDestroy, tick } from 'svelte';
  import Icons from '$lib/components/Icons.svelte';
  import KeyDetailPanel from './KeyDetailPanel.svelte';
  import {
    dbTabs,
    connRuntime,
    ensureDbTab,
    reconnectTab,
    browseTab,
    loadMoreKeys,
    selectKey,
    closeDetail,
    updateDbTab,
    prefs,
    savePrefs,
    escapeGlob,
    type WsTab,
    type BrowseMode,
    type DbTabState,
  } from '$lib/stores/workspace';
  import { savedConnections } from '$lib/stores/redis';
  import type { BrowseKey, KeyMeta, Metric } from '$lib/types';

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
  $: tree = st ? buildTree(st.keys, st.delimiter) : emptyFolder();
  $: currentFolder = st ? findFolder(tree, st.folderPath) : null;
  $: if (st && st.folderPath && !findFolder(tree, st.folderPath) && st.keys.length > 0) {
    updateDbTab(tab.id, { folderPath: '' });
  }
  $: crumbs = st ? buildCrumbs(st.folderPath, st.delimiter) : [];
  $: selectedMeta = st?.selectedKeyB64 && st?.metas ? st.metas[st.selectedKeyB64] : undefined;
  $: if (st && st.detailOpen && dock === 'right' && splitEl) {
    // layout handled by CSS
  }

  interface FolderView {
    name: string;
    path: string;
    folders: FolderView[];
    keys: BrowseKey[];
    count: number;
  }

  function emptyFolder(): FolderView {
    return { name: '', path: '', folders: [], keys: [], count: 0 };
  }

  function buildTree(keys: BrowseKey[], delimiter: string): FolderView {
    const root = emptyFolder();
    if (!delimiter) {
      root.keys = [...keys];
      root.count = keys.length;
      return root;
    }
    for (const k of keys) {
      const parts = k.displayName.split(delimiter);
      let node = root;
      node.count += 1;
      if (parts.length <= 1) {
        node.keys.push(k);
        continue;
      }
      for (let i = 0; i < parts.length - 1; i += 1) {
        const seg = parts[i];
        const path = parts.slice(0, i + 1).join(delimiter) + delimiter;
        let child = node.folders.find((f) => f.name === seg);
        if (!child) {
          child = { name: seg, path, folders: [], keys: [], count: 0 };
          node.folders.push(child);
        }
        child.count += 1;
        node = child;
      }
      node.keys.push(k);
    }
    const sortFolder = (f: FolderView) => {
      f.folders.sort((a, b) => a.name.localeCompare(b.name, 'zh-CN', { numeric: true }));
      f.keys.sort((a, b) => a.displayName.localeCompare(b.displayName, 'zh-CN', { numeric: true }));
      f.folders.forEach(sortFolder);
    };
    sortFolder(root);
    return root;
  }

  function findFolder(root: FolderView, path: string): FolderView | null {
    if (!path) return root;
    const matches = (n: FolderView): FolderView | null => {
      if (n.path === path) return n;
      for (const f of n.folders) {
        if (path === f.path || path.startsWith(f.path)) {
          const r = matches(f);
          if (r) return r;
        }
      }
      return null;
    };
    return matches(root) ?? root;
  }

  function buildCrumbs(path: string, delimiter: string): { name: string; path: string }[] {
    if (!path || !delimiter) return [];
    const segs = path.split(delimiter).filter((s) => s.length > 0);
    return segs.map((s, i) => ({ name: s, path: segs.slice(0, i + 1).join(delimiter) + delimiter }));
  }

  function enterFolder(path: string) {
    updateDbTab(tab.id, { folderPath: path });
  }

  function goUp() {
    if (!st) return;
    const crumbs = buildCrumbs(st.folderPath, st.delimiter);
    if (crumbs.length <= 1) enterFolder('');
    else enterFolder(crumbs[crumbs.length - 2].path);
  }

  function doBrowse(reset = true) {
    if (!st) return;
    void browseTab(tab.id, { reset });
  }

  function submitSearch() {
    if (!st) return;
    void browseTab(tab.id, { reset: true, pattern: st.pattern, mode: st.mode, type: st.typeFilter, delimiter: st.delimiter });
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
    updateDbTab(tab.id, { delimiter: v, folderPath: '' });
    void browseTab(tab.id, { reset: true, delimiter: v });
  }

  function setTreeMode(mode: 'tree' | 'flat') {
    updateDbTab(tab.id, { treeMode: mode });
  }

  function toggleDetail() {
    if (!st?.detailOpen) {
      if (st?.selectedKeyB64) updateDbTab(tab.id, { detailOpen: true });
      else if (visibleKeys.length > 0) void selectKey(tab.id, visibleKeys[0].keyB64);
    } else {
      closeDetail(tab.id);
    }
  }

  async function connectTab() {
    await ensureDbTab(tab.id);
  }

  // ─── 展示辅助 ────────────────────────────────────────────────────────────────

  $: visibleKeys = st ? (st.treeMode === 'flat' ? st.keys : (currentFolder?.keys ?? [])) : [];

  function fmtBytes(n: number): string {
    if (!Number.isFinite(n) || n < 0) return '—';
    const u = ['B', 'KB', 'MB', 'GB', 'TB'];
    let v = n;
    let i = 0;
    while (v >= 1024 && i < u.length - 1) {
      v /= 1024;
      i += 1;
    }
    return `${v >= 100 || i === 0 ? v.toFixed(0) : v.toFixed(1)} ${u[i]}`;
  }

  function fmtTtl(ms: string): string {
    const n = Number(ms);
    if (!Number.isFinite(n) || n === -2) return '已过期';
    if (n === -1) return '永久';
    if (n < 0) return '—';
    let s = Math.floor(n / 1000);
    const d = Math.floor(s / 86400);
    s %= 86400;
    const h = Math.floor(s / 3600);
    s %= 3600;
    const m = Math.floor(s / 60);
    s %= 60;
    if (d > 0) return `${d}天 ${h}时`;
    if (h > 0) return `${h}时 ${m}分`;
    if (m > 0) return `${m}分 ${s}秒`;
    return `${s}秒`;
  }

  const UNIT_LABEL: Record<string, string> = {
    bytes: '字节',
    fields: '字段',
    elements: '元素',
    members: '成员',
    messages: '消息',
    unknown: '元素',
  };

  function metricState(m: Metric | undefined): 'ok' | 'loading' | 'missing' | 'denied' | 'unsupported' | 'changed' | 'error' {
    if (!m) return 'loading';
    if (m.state === 'pending') return 'loading';
    return m.state as 'ok' | 'missing' | 'denied' | 'unsupported' | 'changed' | 'error';
  }

  function metricBrief(state: string): string {
    switch (state) {
      case 'loading':
        return '…';
      case 'missing':
        return '已消失';
      case 'denied':
        return '无权限';
      case 'unsupported':
        return '不支持';
      case 'changed':
        return '类型变化';
      case 'error':
        return '失败';
      default:
        return '—';
    }
  }

  function memText(meta?: KeyMeta): { text: string; state: string; title: string } {
    const s = metricState(meta?.memoryBytes);
    if (s === 'ok' && meta?.memoryBytes.value) {
      return { text: fmtBytes(Number(meta.memoryBytes.value)), state: s, title: `MEMORY USAGE = ${meta.memoryBytes.value} 字节` };
    }
    return { text: metricBrief(s), state: s, title: meta?.memoryBytes?.reason || '' };
  }

  function logicalText(meta?: KeyMeta): { text: string; state: string; title: string } {
    const s = metricState(meta?.logical);
    if (s === 'ok' && meta?.logical.value) {
      const unit = UNIT_LABEL[meta.unit] || meta.unit || '';
      return { text: `${meta.logical.value} ${unit === '字节' ? '' : unit}`.trim(), state: s, title: `类型 ${meta.keyType} · 逻辑大小` };
    }
    return { text: metricBrief(s), state: s, title: meta?.logical?.reason || '' };
  }

  function ttlText(meta?: KeyMeta): { text: string; state: string; title: string } {
    const s = metricState(meta?.pttlMs);
    if (s === 'ok' && meta?.pttlMs.value) {
      return { text: fmtTtl(meta.pttlMs.value), state: s, title: `PTTL = ${meta.pttlMs.value} ms` };
    }
    return { text: metricBrief(s), state: s, title: meta?.pttlMs?.reason || '' };
  }

  function typeColor(type: string | null | undefined): string {
    switch (type) {
      case 'string':
        return 'var(--type-string)';
      case 'hash':
        return 'var(--type-hash)';
      case 'list':
        return 'var(--type-list)';
      case 'set':
        return 'var(--type-set)';
      case 'zset':
        return 'var(--type-zset)';
      case 'stream':
        return 'var(--type-stream)';
      case 'array':
        return 'var(--type-array)';
      default:
        return 'var(--type-unknown)';
    }
  }

  // ─── 键盘与面板拖拽 ───────────────────────────────────────────────────────────

  function onFocusKeySearch() {
    void tick().then(() => {
      searchEl?.focus();
      searchEl?.select();
    });
  }
  function onRefreshEvent() {
    doBrowse(true);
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
    window.addEventListener('ws-refresh', onRefreshEvent);
  });
  onDestroy(() => {
    window.removeEventListener('ws-focus-key-search', onFocusKeySearch);
    window.removeEventListener('ws-refresh', onRefreshEvent);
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
        <button class="icon-btn" title="返回上一级目录" disabled={!st.folderPath} on:click={goUp}><Icons name="arrow-left" size={14} /></button>
        <button class="icon-btn" title="刷新 (F5)" on:click={() => doBrowse(true)}><span class:spinning={st.loading || st.loadingMore}><Icons name="refresh" size={14} /></span></button>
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
            <span class="crumb-current">({currentFolder?.count ?? 0} keys)</span>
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
            on:input={(e) => updateDbTab(tab.id, { pattern: (e.currentTarget as HTMLInputElement).value })}
            on:keydown={onSearchKey}
          />
          {#if st.pattern}
            <button class="field-clear" title="清空" on:click={() => { updateDbTab(tab.id, { pattern: '' }); void browseTab(tab.id, { reset: true, pattern: '' }); }}><Icons name="close" size={11} /></button>
          {/if}
          <button class="btn primary" on:click={submitSearch}><Icons name="search" size={12} /> 搜索</button>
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
        {#if st.metaLoading}<span class="meta-hint"><span class="spin"><Icons name="refresh" size={11} /></span> 正在读取元数据</span>{/if}
        <button class="btn" class:on={st.detailOpen} title={st.detailOpen ? '收起详情面板' : '展开详情面板'} on:click={toggleDetail}>
          <Icons name="layers" size={12} /> {st.detailOpen ? '收起详情' : '展开详情'}
        </button>
      </div>
    </div>

    <!-- 主体：左侧 Key 列表 + 详情面板 -->
    <div class="split" class:dock-bottom={dock === 'bottom' && st.detailOpen} class:no-detail={!st.detailOpen} bind:this={splitEl}>
      <section class="keys-pane">
        {#if st.loading}
          <div class="pane-state"><span class="spin"><Icons name="refresh" size={15} /></span> 正在扫描匹配的 Key…</div>
        {:else if st.error}
          <div class="pane-state err">
            <Icons name="alert" size={16} />
            <div><b>读取失败</b><p>{st.error}</p></div>
            {#if st.error.includes('代次') || st.error.includes('连接已关闭')}
              <button class="btn primary" on:click={() => reconnectTab(tab.id)}>重新连接</button>
            {:else}
              <button class="btn" on:click={() => doBrowse(true)}>重试</button>
            {/if}
          </div>
        {:else if st.keys.length === 0}
          <div class="pane-state">
            <Icons name="search" size={18} />
            <div>
              <b>没有匹配的 Key</b>
              <p>当前条件：{st.mode === 'glob' ? st.pattern || '*' : st.mode === 'exact' ? `精确 “${st.pattern}”` : st.mode === 'prefix' ? `前缀 “${st.pattern}”` : `包含 “${st.pattern || ''}”`}{st.typeFilter !== 'all' ? ` · 类型 ${st.typeFilter}` : ''}。已扫描 {st.scanned.toLocaleString()} 个候选。</p>
            </div>
          </div>
        {:else if st.treeMode === 'tree'}
          <!-- 目录 + Key 树；同一层允许目录与 Key 同名共存 -->
          <div class="tree-list">
            {#if st.folderPath}
              <button class="row folder up" on:click={goUp}>
                <span class="folder-ic"><Icons name="arrow-left" size={13} /></span>
                <span class="row-name">.. 返回上一级</span>
              </button>
            {/if}
            {#each currentFolder?.folders ?? [] as f (f.path)}
              <button class="row folder" on:click={() => enterFolder(f.path)} title={`进入目录 ${f.path}*`}>
                <span class="folder-ic"><Icons name="folder" size={14} /></span>
                <span class="row-name">{f.name}<span class="folder-slash">{st.delimiter}</span></span>
                <span class="folder-count">{f.count.toLocaleString()} keys</span>
              </button>
            {/each}
            {#each currentFolder?.keys ?? [] as k (k.keyB64)}
              {@const sel = st.selectedKeyB64 === k.keyB64}
              {@const meta = st.metas[k.keyB64]}
              {@const mt = memText(meta)}
              <div
                class="row key"
                class:selected={sel}
                role="button"
                tabindex="0"
                title={`${k.displayName}\n类型：${k.keyType} · Key 名 ${meta?.nameBytes ?? k.displayName.length} 字节\n内存：${meta?.memoryBytes?.value ?? '读取中'} 字节`}
                on:click={() => selectKey(tab.id, k.keyB64)}
                on:dblclick={() => selectKey(tab.id, k.keyB64)}
                on:keydown={(e) => { if (e.key === 'Enter') selectKey(tab.id, k.keyB64); }}
              >
                <span class="key-ic" style={`color:${typeColor(k.keyType)}`}><Icons name="key" size={12} /></span>
                <span class="row-name mono">{k.displayName}</span>
                <span class="type-tag" style={`color:${typeColor(k.keyType)};border-color:${typeColor(k.keyType)}`}>{k.keyType}</span>
                <span class="metric mem" title={`内存：${mt.title}`}>{mt.text}</span>
              </div>
            {/each}
          </div>
        {:else}
          <!-- 平铺表 -->
          <div class="table-wrap">
            <table class="key-table">
              <thead>
                <tr>
                  <th class="col-name">Key 名称</th>
                  <th class="col-type">类型</th>
                  <th class="col-num">键名大小</th>
                  <th class="col-num">逻辑大小</th>
                  <th class="col-num">内存</th>
                  <th class="col-ttl">TTL</th>
                </tr>
              </thead>
              <tbody>
                {#each st.keys as k (k.keyB64)}
                  {@const meta = st.metas[k.keyB64]}
                  {@const mt = memText(meta)}
                  {@const lt = logicalText(meta)}
                  {@const tt = ttlText(meta)}
                  <tr class:selected={st.selectedKeyB64 === k.keyB64} on:click={() => selectKey(tab.id, k.keyB64)}>
                    <td class="col-name mono" title={k.displayName}>{k.displayName}</td>
                    <td class="col-type"><span class="type-tag" style={`color:${typeColor(k.keyType)};border-color:${typeColor(k.keyType)}`}>{k.keyType}</span></td>
                    <td class="col-num" class:state-bad={metricState(meta?.memoryBytes) === 'missing'}>{meta ? `${meta.nameBytes} B` : '…'}</td>
                    <td class="col-num" class:state-bad={lt.state !== 'ok' && lt.state !== 'loading'} title={lt.title}>{lt.text}</td>
                    <td class="col-num" class:state-bad={mt.state !== 'ok' && mt.state !== 'loading'} title={mt.title}>{mt.text}</td>
                    <td class="col-ttl" class:state-bad={tt.state !== 'ok' && tt.state !== 'loading'} title={tt.title}>{tt.text}</td>
                  </tr>
                {/each}
              </tbody>
            </table>
          </div>
        {/if}

        <div class="pane-foot">
          <span>
            已加载 <b>{st.keys.length.toLocaleString()}</b> / 本次上限 2000 · 已扫描 <b>{st.scanned.toLocaleString()}</b> 个候选
            {#if st.exhausted}<span class="done">· 游标已结束</span>{:else}<span class="more-note">· 游标未结束</span>{/if}
          </span>
          <span class="spacer"></span>
          {#if !st.exhausted && !st.loading}
            <button class="btn" disabled={st.loadingMore} on:click={() => loadMoreKeys(tab.id)}>
              {st.loadingMore ? '扫描中…' : st.keys.length >= 2000 ? '已达到 2000 上限，请缩小搜索范围' : '继续扫描更多'}
            </button>
          {/if}
        </div>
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
  .tree-list { flex: 1; overflow: auto; padding: 4px 6px; min-height: 0; }
  .row { display: flex; align-items: center; gap: 7px; width: 100%; height: 28px; padding: 0 8px; border: none; background: transparent; border-radius: var(--radius-sm); cursor: pointer; color: var(--text-primary); text-align: left; font-size: 12.5px; }
  .row:hover { background: var(--bg-hover); }
  .row.selected { background: var(--bg-selected); box-shadow: inset 2px 0 0 var(--accent); }
  .folder .folder-ic { display: inline-flex; color: var(--tag-yellow); }
  .folder .row-name { flex: 1; color: var(--text-primary); font-family: var(--font-mono); font-size: 12.5px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .folder-slash { color: var(--text-faint); }
  .folder-count { font-size: 10.5px; color: var(--text-muted); flex-shrink: 0; }
  .key .key-ic { display: inline-flex; flex-shrink: 0; }
  .row-name { flex: 1; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .mono { font-family: var(--font-mono); }
  .type-tag { font-size: 10px; line-height: 15px; padding: 0 5px; border: 1px solid; border-radius: 3px; flex-shrink: 0; font-family: var(--font-mono); }
  .metric.mem { font-size: 11px; color: var(--text-muted); flex-shrink: 0; min-width: 54px; text-align: right; }
  .table-wrap { flex: 1; overflow: auto; min-height: 0; }
  .key-table { width: 100%; border-collapse: collapse; font-size: 12px; table-layout: fixed; }
  .key-table thead th { position: sticky; top: 0; background: var(--bg-raised); color: var(--text-muted); font-weight: 600; text-align: left; padding: 6px 8px; border-bottom: 1px solid var(--border); font-size: 11.5px; z-index: 1; }
  .key-table tbody td { padding: 5px 8px; border-bottom: 1px solid var(--border); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .key-table tbody tr { cursor: pointer; }
  .key-table tbody tr:hover { background: var(--bg-hover); }
  .key-table tbody tr.selected { background: var(--bg-selected); }
  .col-name { width: auto; }
  .col-type { width: 76px; }
  .col-num { width: 96px; text-align: right; }
  .col-ttl { width: 100px; }
  .state-bad { color: var(--warning); }
  .pane-foot { display: flex; align-items: center; gap: 8px; padding: 5px 10px; border-top: 1px solid var(--border); font-size: 11.5px; color: var(--text-muted); background: var(--bg-raised); flex-shrink: 0; }
  .pane-foot b { color: var(--text-secondary); font-weight: 600; }
  .pane-foot .done { color: var(--success); }
  .pane-foot .more-note { color: var(--warning); }
</style>
