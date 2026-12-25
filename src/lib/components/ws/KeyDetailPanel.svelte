<script lang="ts">
  import { onMount, tick } from 'svelte';
  import Icons from '$lib/components/Icons.svelte';
  import Modal from '$lib/components/Modal.svelte';
  import {
    dbTabs,
    closeDetail,
    reloadDetail,
    renameKeyScoped,
    setTtlScoped,
    deleteKeyScoped,
    saveStringValue,
    hashSet,
    hashRename,
    hashDelete,
    listAdd,
    listSet,
    listDelete,
    setAdd,
    setDelete,
    zsetAdd,
    zsetDelete,
    startContentSearch,
    stopContentSearch,
    clearContentSearch,
    pauseContentSearch,
    resumeContentSearch,
    changeHitPage,
    matchesKind,
    b64DecodeUtf8,
    updateDbTab,
    type WsTab,
    type ContentSearchUi,
  } from '$lib/stores/workspace';
  import { savedConnections } from '$lib/stores/redis';
  import { notify } from '$lib/stores/toast';
  import { contextRange, rangeLabel, shortcuts, streamRange, streamTime, type RangeMode, type StreamSelection } from '$lib/search/streamRange';
  import { createStreamBrowser, type StreamBrowser } from '$lib/stores/streamBrowser';
  import StreamTable, { type StreamActions } from './StreamTable.svelte';
  import StreamGroups from './StreamGroups.svelte';
  import StreamPager from './StreamPager.svelte';
  import { buildMatcher } from '$lib/search/valueMatcher';
  import type { ScopedKeyDetail, HashField, ZSetMember, StreamData, ArrayItem } from '$lib/types';

  export let tab: WsTab;

  $: st = $dbTabs[tab.id];
  $: detail = st?.detail || null;
  $: search = st?.search || null;
  $: conn = $savedConnections.find((c) => c.id === tab.connectionId);
  $: readOnly = !!conn?.readOnly;
  $: kind = detail?.keyType || '';
  $: isString = kind === 'string';
  $: isContainer = matchesKind(kind);
  let groupsPanel: StreamGroups | undefined;
  let groupCount: number | null = null;
  $: viewOptions = kind === 'stream' ? ['content', 'groups', 'meta'] as const
    : isString ? ['content', 'json', 'hex', 'meta'] as const : ['content', 'meta'] as const;
  $: activeView = st?.viewMode || 'content';
  $: keyReadyKey = detail ? `${tab.id}:${st.detailToken}:${detail.keyB64}@${detail.observedAt}` : '';

  // ─── 表单状态 ────────────────────────────────────────────────────────────────
  let renameOpen = false;
  let renameVal = '';
  let ttlOpen = false;
  let ttlVal = '';
  let confirmDelete = false;
  let stringEdit = '';
  let stringError = '';
  let savingString = false;

  let newHashField = '';
  let newHashValue = '';
  let editHashField: string | null = null;
  let editHashValue = '';
  let editHashName = '';
  let newListValue = '';
  let editListIndex: number | null = null;
  let editListValue = '';
  let newSetMember = '';
  let newZsetMember = '';
  let newZsetScore = '';
  let newArrayValue = '';

  // 内容搜索输入
  let searchMode: 'text' | 'regex' | 'json' = 'text';
  let searchQuery = '';
  let searchEl: HTMLInputElement;

  // String 本地查找
  let localMode: 'text' | 'regex' | 'json' = 'text';
  let localQuery = '';
  let localStats: { matches: number; lines: number; error: string; risky: boolean } | null = null;

  // Stream 条目详情弹窗
  interface StreamFieldDetail {
    name: string;
    raw: string;
    /** 转义成功后的格式化 JSON；null 表示仍显示原文 */
    json: string | null;
    error: string;
  }
  let entryDetail: { id: string; fields: StreamFieldDetail[] } | null = null;

  let rangeMode: RangeMode = 'all';
  let timeFrom: HTMLInputElement | undefined;
  let timeTo: HTMLInputElement | undefined;
  let ascending = false;
  let showId = true, showMs = true;
  let contextBrowser: StreamBrowser | null = null;
  let contextTitle = '';
  $: browser = st?.streamBrowser;
  let rangeFrom = '', rangeTo = '', rangeError = '';
  let pauseEvery = 0;

  // Only the primitive identity is reactive. Progress patches can invalidate
  // the detail object without changing the selected key or its observedAt.
  $: if (keyReadyKey) resetDetail();
  else { contextBrowser = null; entryDetail = null; }

  function resetDetail() {
    groupCount = streamData()?.group_count ?? null;
    const selection = st?.search?.selection ?? st?.streamBrowser?.selection;
    rangeMode = selection?.range.mode ?? 'all';
    rangeFrom = selection?.range.from ?? '';
    rangeTo = selection?.range.to ?? '';
    ascending = selection?.ascending ?? false;
    contextBrowser = null;
    rangeError = '';
    pauseEvery = st?.search?.pauseEvery ?? 0;
    stringEdit = detail?.value.type === 'String' ? detail.value.data : '';
    stringError = '';
    renameOpen = false;
    ttlOpen = false;
    confirmDelete = false;
    editHashField = null;
    editListIndex = null;
    newHashField = '';
    newHashValue = '';
    newListValue = '';
    newSetMember = '';
    newZsetMember = '';
    newZsetScore = '';
    newArrayValue = '';
    localQuery = '';
    localStats = null;
    searchQuery = st?.search?.query ?? '';
    searchMode = st?.search?.mode ?? 'text';
    entryDetail = null;
  }

  const VIEW_LABEL: Record<string, string> = {
    content: '内容',
    groups: '消费者组',
    json: 'JSON',
    hex: 'HEX',
    meta: '元数据',
  };

  function typeColor(type: string): string {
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

  function unitLabel(u: string | null | undefined): string {
    switch (u) {
      case 'bytes':
        return '字节';
      case 'fields':
        return '字段';
      case 'elements':
        return '元素';
      case 'members':
        return '成员';
      case 'messages':
        return '消息';
      default:
        return u || '';
    }
  }

  function fmtBytes(n: number | null): string {
    if (n === null || n === undefined) return '—';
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
    if (!Number.isFinite(n) || n === -2) return '不存在 / 已过期';
    if (n === -1) return '永久';
    if (n < 0) return '—';
    let s = Math.floor(n / 1000);
    const d = Math.floor(s / 86400);
    s %= 86400;
    const h = Math.floor(s / 3600);
    s %= 3600;
    const m = Math.floor(s / 60);
    s %= 60;
    if (d > 0) return `${d} 天 ${h} 小时 ${m} 分`;
    if (h > 0) return `${h} 小时 ${m} 分 ${s} 秒`;
    if (m > 0) return `${m} 分 ${s} 秒`;
    return `${s} 秒`;
  }

  function fmtTime(ms: string): string {
    const n = Number(ms);
    if (!Number.isFinite(n) || n <= 0) return '—';
    const d = new Date(n);
    const p = (x: number) => String(x).padStart(2, '0');
    return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}:${p(d.getSeconds())}`;
  }

  async function copyText(text: string, label = '已复制') {
    try {
      await navigator.clipboard.writeText(text);
      notify(label);
    } catch {
      const ta = document.createElement('textarea');
      ta.value = text;
      document.body.appendChild(ta);
      ta.select();
      try {
        document.execCommand('copy');
        notify(label);
      } catch {
        notify('复制失败，请手动选择文本', 'error');
      }
      document.body.removeChild(ta);
    }
  }

  async function submitRename() {
    if (!detail) return;
    const name = renameVal.trim();
    if (!name) {
      notify('请输入新的 Key 名称', 'error');
      return;
    }
    renameOpen = false;
    await renameKeyScoped(tab.id, detail.keyB64, name);
  }

  // ─── Stream 条目详情 ────────────────────────────────────────────────────────

  /** 将值解析为格式化 JSON，兼容被转义的一层或多层 JSON 文本（如 {\"a\":1}）。失败返回 null。 */
  function prettyJson(raw: string): string | null {
    let cur = raw.trim();
    if (!cur) return null;
    for (let level = 0; level < 3; level += 1) {
      let v: unknown;
      try {
        v = JSON.parse(cur);
      } catch {
        // 值可能是被转义过的 JSON 文本，尝试按 JSON 字符串字面量还原一层
        try {
          cur = JSON.parse(`"${cur}"`) as string;
        } catch {
          return null;
        }
        continue;
      }
      if (typeof v === 'string') {
        // 字符串字面量：仅当内容本身仍是 JSON 时才算成功，避免把普通文本误报为 JSON
        try {
          return JSON.stringify(JSON.parse(v), null, 2);
        } catch {
          return null;
        }
      }
      return JSON.stringify(v, null, 2);
    }
    return null;
  }

  function openStreamEntry(id: string, fields: [string, string][]) {
    entryDetail = {
      id,
      fields: fields.map(([name, raw]) => ({ name, raw, json: null, error: '' })),
    };
  }

  function convertEntryField(idx: number) {
    if (!entryDetail) return;
    const target = entryDetail.fields[idx];
    if (!target) return;
    const formatted = prettyJson(target.raw);
    entryDetail = {
      ...entryDetail,
      fields: entryDetail.fields.map((f, i) =>
        i === idx ? { ...f, json: formatted, error: formatted === null ? '不是 JSON' : '' } : f,
      ),
    };
  }

  function restoreEntryField(idx: number) {
    if (!entryDetail) return;
    entryDetail = {
      ...entryDetail,
      fields: entryDetail.fields.map((f, i) => (i === idx ? { ...f, json: null, error: '' } : f)),
    };
  }

  async function submitTtl() {
    if (!detail) return;
    const raw = ttlVal.trim();
    if (!raw) {
      notify('请输入 TTL 秒数（-1 表示移除过期时间）', 'error');
      return;
    }
    const n = Number(raw);
    if (!Number.isFinite(n) || !Number.isInteger(n)) {
      notify('TTL 必须是整数秒；-1 表示移除过期时间', 'error');
      return;
    }
    ttlOpen = false;
    await setTtlScoped(tab.id, detail.keyB64, n);
  }

  async function doDeleteKey() {
    if (!detail) return;
    confirmDelete = false;
    await deleteKeyScoped(tab.id, detail.keyB64);
  }

  async function saveString() {
    if (!detail || detail.truncated) return;
    savingString = true;
    stringError = '';
    try {
      const pttl = Number(detail.pttlMs);
      const ttl = Number.isFinite(pttl) && pttl > 0 ? Math.max(1, Math.ceil(pttl / 1000)) : undefined;
      await saveStringValue(tab.id, detail.keyB64, stringEdit, ttl);
    } finally {
      savingString = false;
    }
  }

  // ─── 容器编辑 ────────────────────────────────────────────────────────────────

  async function addHash() {
    if (!detail) return;
    if (!newHashField) {
      notify('请输入字段名', 'error');
      return;
    }
    const f = newHashField;
    const v = newHashValue;
    newHashField = '';
    newHashValue = '';
    await hashSet(tab.id, detail.keyB64, f, v);
  }

  function startEditHash(f: HashField) {
    editHashField = f.field;
    editHashName = f.field;
    editHashValue = f.value;
  }

  async function saveEditHash() {
    if (!detail || editHashField === null) return;
    const old = editHashField;
    const newName = editHashName;
    const value = editHashValue;
    editHashField = null;
    if (!newName) {
      notify('字段名不能为空', 'error');
      return;
    }
    if (newName === old) await hashSet(tab.id, detail.keyB64, old, value);
    else await hashRename(tab.id, detail.keyB64, old, newName, value);
  }

  async function addList() {
    if (!detail) return;
    const v = newListValue;
    newListValue = '';
    await listAdd(tab.id, detail.keyB64, v);
  }

  function startEditList(index: number, value: string) {
    editListIndex = index;
    editListValue = value;
  }

  async function saveEditList() {
    if (!detail || editListIndex === null) return;
    const idx = editListIndex;
    const v = editListValue;
    editListIndex = null;
    await listSet(tab.id, detail.keyB64, idx, v);
  }

  async function addSet() {
    if (!detail) return;
    const v = newSetMember;
    newSetMember = '';
    await setAdd(tab.id, detail.keyB64, v);
  }

  async function addZset() {
    if (!detail) return;
    const m = newZsetMember;
    const s = Number(newZsetScore || '0');
    if (!m) {
      notify('请输入成员', 'error');
      return;
    }
    if (!Number.isFinite(s)) {
      notify('分数必须是数字', 'error');
      return;
    }
    newZsetMember = '';
    newZsetScore = '';
    await zsetAdd(tab.id, detail.keyB64, s, m);
  }

  async function addArrayPlaceholder() {
    notify('Array 写入需要通过终端执行 ARSET（当前 Redis 版本需支持 Array 命令）', 'info');
    newArrayValue = '';
  }

  // ─── 内容搜索 ────────────────────────────────────────────────────────────────

  function submitContentSearch() {
    if (!detail) return;
    rangeError = '';
    try {
      let selection: StreamSelection | undefined;
      if (kind === 'stream') {
        if (rangeMode === 'time' && (timeFrom?.validity.badInput || timeTo?.validity.badInput)) {
          throw new Error('请补全日期和时间，或清空该端的输入');
        }
        selection = {
          ...streamRange(rangeMode, rangeFrom, rangeTo), ascending,
          range: { mode: rangeMode, from: rangeFrom, to: rangeTo },
        };
        if (!searchQuery.trim()) {
          if (!st.scope) return;
          clearContentSearch(tab.id);
          updateDbTab(tab.id, { streamBrowser: createStreamBrowser(st.scope, detail.keyB64, selection) });
          return;
        }
      }
      void startContentSearch(tab.id, searchMode, searchQuery, { pauseEvery, selection });
    } catch (e) {
      rangeError = e instanceof Error ? e.message : String(e);
    }
  }

  function selectRange(mode: RangeMode) {
    if (mode !== rangeMode) rangeFrom = rangeTo = '';
    rangeMode = mode;
    rangeError = '';
  }

  function selectBoundary(id: string, start: boolean) {
    // 使用精确 ID，保留同一毫秒内的序号。将另一个手工边界一并转换。
    const other = start ? rangeTo : rangeFrom;
    let bound = '';
    if (other && (rangeMode === 'id' || rangeMode === 'time')) {
      try {
        const saved = streamRange(rangeMode, start ? '' : other, start ? other : '');
        bound = (start ? saved.maxId : saved.minId) ?? '';
      } catch { /* 丢弃无法解析的另一端 */ }
    }
    rangeMode = 'id';
    rangeFrom = start ? id : bound;
    rangeTo = start ? bound : id;
    rangeError = '';
    contextBrowser = null;
    if (activeView === 'groups') updateDbTab(tab.id, {viewMode: 'content'});
    notify(start ? '已设置起始 ID，提交后生效' : '已设置结束 ID，提交后生效');
  }

  const streamActions: StreamActions = {
    open: openStreamEntry, copy: copyText, boundary: selectBoundary,
    context(id, minutes) {
      if (!st.scope || !detail) return;
      try {
        contextBrowser = createStreamBrowser(st.scope, detail.keyB64, {
          ...contextRange(id, minutes), anchor: id, ascending: false, range: { mode: 'time', from: '', to: '' },
        });
        contextTitle = '消息前后 ' + minutes + ' 分钟 · ' + id;
      } catch (e) {
        notify(e instanceof Error ? e.message : String(e), 'error');
      }
    },
  };

  function onSearchKey(e: KeyboardEvent) {
    if (e.key === 'Enter' && !e.isComposing && e.keyCode !== 229) {
      e.preventDefault();
      submitContentSearch();
    }
  }

  async function stopSearch() {
    await stopContentSearch(tab.id);
  }

  function clearSearch() {
    searchQuery = '';
    rangeError = '';
    clearContentSearch(tab.id);
  }

  function searchPlaceholder(mode: string): string {
    if (mode === 'json') return 'JSON 字段/关键字，例如 status=ok 或 "hello world"';
    if (mode === 'regex') return '正则表达式，例如 ^order:\\d+$（i 忽略大小写，/pattern/flags）';
    return '要查找的文本（区分大小写；直接回车搜索）';
  }

  function modeLabel(mode: string): string {
    return mode === 'json' ? 'JSON' : mode === 'regex' ? '正则' : '文本';
  }

  function searchStatusText(s: ContentSearchUi) {
    const label = s.error || (s.pausing ? '正在暂停' : s.paused ? '已暂停' : s.scanning ? '搜索中' : s.exhausted ? '搜索完成' : '已停止');
    const rate = s.elapsed > 0 ? Math.round(s.scanned * 1000 / s.elapsed) : 0;
    return [label, (s.serverPrefilter ? '候选 ' : '扫描 ') + s.scanned.toLocaleString() + ' 条',
      '命中 ' + s.total.toLocaleString() + ' 条', rate.toLocaleString() + ' 条/秒',
      fmtBytesStatic(s.bytes), (s.elapsed / 1000).toFixed(1) + ' 秒'].join(' · ');
  }

  function enterContentSearch() {
    void tick().then(() => {
      searchEl?.focus();
      searchEl?.select();
    });
  }

  // String 本地查找（仅已加载预览）
  function runLocalSearch() {
    const content = stringEdit;
    if (!localQuery.trim()) {
      localStats = null;
      return;
    }
    const m = buildMatcher(localMode, localQuery);
    if (m.error) {
      localStats = { matches: 0, lines: 0, error: '正则表达式无效', risky: false };
      return;
    }
    const lines = content.split('\n');
    let matches = 0;
    for (const line of lines) {
      if (m.test(line)) matches += 1;
    }
    localStats = { matches, lines: lines.length, error: '', risky: m.risky };
  }

  // ─── JSON / HEX 视图 ─────────────────────────────────────────────────────────

  $: jsonView = (() => {
    if (!detail || detail.value.type !== 'String') return { ok: false, text: '', error: '' };
    const raw = detail.value.data;
    try {
      const parsed = JSON.parse(raw);
      return { ok: true, text: JSON.stringify(parsed, null, 2), error: '' };
    } catch (e) {
      return { ok: false, text: raw, error: '不是合法的 JSON，已显示原文' };
    }
  })();

  interface HexLine {
    offset: string;
    hex: string;
    ascii: string;
  }

  let hexLines: HexLine[] = [];
  $: if (detail && activeView === 'hex' && detail.value.type === 'String') {
    hexLines = computeHex(detail.value.data);
  }

  function computeHex(s: string): HexLine[] {
    const bytes = new TextEncoder().encode(s);
    const out: HexLine[] = [];
    const max = Math.min(bytes.length, 64 * 1024);
    for (let i = 0; i < max; i += 16) {
      const chunk = bytes.slice(i, i + 16);
      const hex = [...chunk].map((b) => b.toString(16).padStart(2, '0')).join(' ');
      const ascii = [...chunk].map((b) => (b >= 0x20 && b <= 0x7e ? String.fromCharCode(b) : '.')).join('');
      out.push({ offset: i.toString(16).padStart(8, '0'), hex, ascii });
    }
    if (bytes.length > max) out.push({ offset: '…', hex: `仅显示前 ${max} 字节（共 ${bytes.length} 字节）`, ascii: '' });
    return out;
  }

  function triggerLocalSearch() {
    void tick().then(() => {
      const el = document.getElementById('str-local-search') as HTMLInputElement | null;
      el?.focus();
      el?.select();
    });
  }

  function useMode(mode: 'text' | 'regex' | 'json') {
    searchMode = mode;
    enterContentSearch();
  }

  function applyHitIndex(index: number | undefined) {
    if (index === undefined) return;
    void copyText(String(index), `已复制索引 ${index}`);
  }

  onMount(() => {
    const onFocusContent = () => {
      if (isContainer) enterContentSearch();
      else if (isString) triggerLocalSearch();
    };
    window.addEventListener('ws-focus-content-search', onFocusContent);
    return () => window.removeEventListener('ws-focus-content-search', onFocusContent);
  });

  function fmtBytesStatic(n: number): string {
    const u = ['B', 'KB', 'MB', 'GB', 'TB'];
    let v = n;
    let i = 0;
    while (v >= 1024 && i < u.length - 1) {
      v /= 1024;
      i += 1;
    }
    return `${v >= 100 || i === 0 ? v.toFixed(0) : v.toFixed(1)} ${u[i]}`;
  }

  function fetchedMeta(d: ScopedKeyDetail): string {
    if (d.memoryBytes === null) return '—（服务端未返回 MEMORY USAGE）';
    return `${d.memoryBytes.toLocaleString()} 字节（${fmtBytesStatic(d.memoryBytes)}，SAMPLES 5 抽样估算）`;
  }

  function arrayItems(): ArrayItem[] {
    return detail?.value.type === 'Array' ? detail.value.data : [];
  }
  function streamData(): StreamData | null {
    return detail?.value.type === 'Stream' ? detail.value.data : null;
  }
  function hashFields(): HashField[] {
    return detail?.value.type === 'Hash' ? detail.value.data : [];
  }
  function listItems(): string[] {
    return detail?.value.type === 'List' ? detail.value.data : [];
  }
  function setMembers(): string[] {
    return detail?.value.type === 'Set' ? detail.value.data : [];
  }
  function zsetMembers(): ZSetMember[] {
    return detail?.value.type === 'ZSet' ? detail.value.data : [];
  }
</script>

<div class="detail">
  {#if st?.detailLoading}
    <div class="state"><span class="spin"><Icons name="refresh" size={15} /></span> 正在读取 Key 详情…</div>
  {:else if st?.detailError}
    <div class="state err">
      <Icons name="alert" size={16} />
      <div><b>读取详情失败</b><p>{st.detailError}</p></div>
      <button class="btn" on:click={() => reloadDetail(tab.id)}>重试</button>
      <button class="btn" on:click={() => closeDetail(tab.id)}>关闭</button>
    </div>
  {:else if !detail}
    <div class="state">请选择一个 Key 查看详情</div>
  {:else}
    <!-- 头部 -->
    <div class="dhead">
      <div class="dhead-top">
        <span class="type-tag" style={`color:${typeColor(kind)};border-color:${typeColor(kind)}`}>{kind}</span>
        <span class="keyname mono" title={detail.displayName}>{detail.displayName}</span>
        <span class="spacer"></span>
        <button class="icon-btn" title={activeView === 'groups' ? '刷新消费者组' : '刷新详情'} on:click={() => activeView === 'groups' ? groupsPanel?.refresh() : reloadDetail(tab.id)}><Icons name="refresh" size={13} /></button>
        <button class="icon-btn" title="复制 Key 名称" on:click={() => copyText(detail.displayName, '已复制 Key 名称')}><Icons name="copy" size={13} /></button>
        <button class="icon-btn" title="关闭详情" on:click={() => closeDetail(tab.id)}><Icons name="close" size={14} /></button>
      </div>
      <div class="chips">
        <span class="chip" title="MEMORY USAGE">内存 {fmtBytes(detail.memoryBytes)}</span>
        <span class="chip" title="逻辑大小">逻辑 {detail.logicalValue ?? '—'}{detail.unit && detail.logicalValue ? ` ${unitLabel(detail.unit)}` : ''}</span>
        <span class="chip" title={`PTTL = ${detail.pttlMs} ms`}>TTL {fmtTtl(detail.pttlMs)}</span>
        <span class="chip">键名 {detail.nameBytes} B</span>
        {#if detail.truncated}<span class="chip warn" title="仅加载了部分数据">已截断预览</span>{/if}
        {#if readOnly}<span class="chip ro">只读</span>{/if}
        <span class="spacer"></span>
        <button class="link-btn" on:click={() => { renameVal = detail.displayName; renameOpen = true; ttlOpen = false; }} disabled={readOnly} title={readOnly ? '只读连接不可写' : '重命名 Key'}>
          <Icons name="edit" size={11} /> 重命名
        </button>
        <button class="link-btn" on:click={() => { ttlVal = detail.pttlMs === '-1' ? '' : String(Math.max(1, Math.ceil(Number(detail.pttlMs) / 1000))); ttlOpen = true; renameOpen = false; }} disabled={readOnly} title={readOnly ? '只读连接不可写' : '设置过期时间（秒）'}>
          <Icons name="clock" size={11} /> TTL
        </button>
        <button class="link-btn danger" on:click={() => (confirmDelete = true)} disabled={readOnly} title={readOnly ? '只读连接不可写' : '删除 Key'}>
          <Icons name="trash" size={11} /> 删除
        </button>
      </div>

      {#if renameOpen}
        <div class="inline-form">
          <span>新名称</span>
          <input class="mono" bind:value={renameVal} on:keydown={(e) => { if (e.key === 'Enter' && !e.isComposing && e.keyCode !== 229) void submitRename(); if (e.key === 'Escape') renameOpen = false; }} />
          <button class="btn primary" on:click={submitRename}>确定</button>
          <button class="btn" on:click={() => (renameOpen = false)}>取消</button>
        </div>
      {/if}
      {#if ttlOpen}
        <div class="inline-form">
          <span>TTL（秒，-1 永久）</span>
          <input bind:value={ttlVal} placeholder="例如 3600；-1 表示移除过期时间" on:keydown={(e) => { if (e.key === 'Enter' && !e.isComposing && e.keyCode !== 229) void submitTtl(); if (e.key === 'Escape') ttlOpen = false; }} />
          <button class="btn primary" on:click={submitTtl}>确定</button>
          <button class="btn" on:click={() => (ttlOpen = false)}>取消</button>
        </div>
      {/if}
      {#if confirmDelete}
        <div class="inline-form danger-row">
          <span>确认删除 Key “{detail.displayName}”？此操作不可撤销。</span>
          <button class="btn danger solid" on:click={doDeleteKey}>确认删除</button>
          <button class="btn" on:click={() => (confirmDelete = false)}>取消</button>
        </div>
      {/if}
    </div>

    {#if detail.note}
      <div class="note"><Icons name="info" size={12} /> {detail.note}</div>
    {/if}

    <!-- 视图切换 -->
    <div class="views">
      {#each viewOptions as v}
        <button class:on={activeView === v} aria-pressed={activeView === v} on:click={() => updateDbTab(tab.id, { viewMode: v })}>
          {kind === 'stream' && v === 'content' ? '消息内容' : VIEW_LABEL[v]}
          {#if v === 'groups' && groupCount != null}<span class="group-count">{groupCount}</span>{/if}
        </button>
      {/each}
      <span class="spacer"></span>
      {#if kind === 'stream'}
        <span class="range-hint">{activeView === 'groups' ? '只读查询' : '按条目 ID 换算本地时间'}</span>
      {:else if isContainer}
        <span class="range-hint">搜索范围：整个容器（服务端分页扫描）</span>
      {/if}
      {#if isString}<span class="range-hint">String 查找范围：已加载内容（前 64 KiB）</span>{/if}
    </div>

    <div class="dbody">
      {#if activeView === 'content'}
        {#if detail.value.type === 'String'}
          <!-- String 内容 + 本地查找 -->
          <div class="local-search">
            <select bind:value={localMode} title="查找模式">
              <option value="text">文本</option>
              <option value="regex">正则</option>
              <option value="json">JSON</option>
            </select>
            <input id="str-local-search" class="mono" bind:value={localQuery} placeholder="在已加载内容中查找（回车）" on:keydown={(e) => { if (e.key === 'Enter' && !e.isComposing && e.keyCode !== 229) { e.preventDefault(); runLocalSearch(); } }} />
            <button class="btn" on:click={runLocalSearch}>查找</button>
            {#if localStats}
              <span class="local-stat" class:err={!!localStats.error}>
                {#if localStats.error}{localStats.error}{:else}命中 {localStats.matches} 行 / 共 {localStats.lines} 行{/if}
                {#if localStats.risky}<span class="warn-inline">复杂正则</span>{/if}
              </span>
            {/if}
          </div>
          {#if detail.truncated}
            <div class="trunc-note">
              <Icons name="info" size={12} /> 值较大，仅加载前 64 KiB 预览；为避免覆盖丢失数据，请复制后在终端修改，或使用 SET 命令。
              <button class="btn" on:click={() => copyText(detail.value.type === 'String' ? detail.value.data : '', '已复制已加载内容')}>复制已加载内容</button>
            </div>
            <pre class="code-view">{detail.value.type === 'String' ? detail.value.data : ''}</pre>
          {:else}
            <textarea class="string-editor mono" spellcheck="false" readonly={readOnly} bind:value={stringEdit} placeholder="空字符串"></textarea>
            <div class="editor-foot">
              <span class="muted">{new TextEncoder().encode(stringEdit).length} 字节 · UTF-8 文本编辑；保存会保留当前 TTL</span>
              {#if stringError}<span class="err-text">{stringError}</span>{/if}
              <span class="spacer"></span>
              <button class="btn" on:click={() => detail && (stringEdit = detail.value.type === 'String' ? detail.value.data : '')} disabled={savingString}>还原</button>
              <button class="btn primary" on:click={saveString} disabled={readOnly || savingString}>{savingString ? '保存中…' : '保存'}</button>
            </div>
          {/if}
          {#if readOnly}<div class="ro-note">只读连接：文本框不可编辑，保存按钮已禁用。</div>{/if}
        {:else if isContainer}
          <!-- 三模式内容搜索栏 -->
          <div class="csearch">
            <div class="csearch-row">
              <div class="mode-seg" role="group" aria-label="搜索模式">
                <button class:on={searchMode === 'text'} on:click={() => useMode('text')} title="文本：区分大小写。Hash 只匹配 field；Set/ZSet/Array 用 Redis Glob 预筛；List/Stream 按 UTF-8 字节子串">文本</button>
                <button class:on={searchMode === 'regex'} on:click={() => useMode('regex')} title="正则：Hash 匹配字段和值，Set/ZSet 匹配成员，List/Array 匹配值，Stream 匹配紧凑 JSON">正则</button>
                <button class:on={searchMode === 'json'} on:click={() => useMode('json')} title="JSON：支持字段=值、引号短语与嵌套 JSON 解码"><Icons name="bars" size={10} /> JSON</button>
              </div>
              <input
                bind:this={searchEl}
                class="mono csearch-input"
                bind:value={searchQuery}
                placeholder={kind === 'stream' && searchMode === 'text' ? '输入关键词搜索，留空按时间浏览' : searchPlaceholder(searchMode)}
                on:keydown={onSearchKey}
              />
              {#if search?.scanning}
                <button class="btn" disabled={search.pausing} on:click={() => pauseContentSearch(tab.id)}>暂停</button>
                <button class="btn danger" on:click={stopSearch}><Icons name="stop" size={12} /> 停止</button>
              {:else}
                <button class="btn primary" on:click={submitContentSearch}><Icons name="search" size={12} /> {kind === 'stream' && !searchQuery.trim() ? '浏览消息' : '搜索内容'}</button>
              {/if}
            </div>
            {#if kind === 'stream'}
              <div class="quick-ranges" role="group" aria-label="时间范围">
                <span>时间范围</span>
                <button class:on={rangeMode === 'all'} aria-pressed={rangeMode === 'all'} on:click={() => selectRange('all')}>全部</button>
                {#each shortcuts as [mode, label]}
                  <button class:on={rangeMode === mode} aria-pressed={rangeMode === mode}
                    title={mode === 'today' ? '本地零点至提交时' : '最近 ' + label} on:click={() => selectRange(mode)}>{label}</button>
                {/each}
                <button class:on={rangeMode === 'time'} aria-pressed={rangeMode === 'time'} on:click={() => selectRange('time')}>自定义</button>
                <button class:on={rangeMode === 'id'} aria-pressed={rangeMode === 'id'} on:click={() => selectRange('id')}>条目 ID</button>
              </div>
              {#if rangeMode === 'time'}
                <div class="search-options">
                  <input type="datetime-local" step="1" aria-label="开始时间" bind:this={timeFrom} bind:value={rangeFrom} />
                  <span>至</span>
                  <input type="datetime-local" step="1" aria-label="结束时间" bind:this={timeTo} bind:value={rangeTo} />
                </div>
              {:else if rangeMode === 'id'}
                <div class="search-options">
                  <input class="range-id" aria-label="起始 ID" placeholder="起始 ID（可空）" bind:value={rangeFrom} on:keydown={onSearchKey} />
                  <span>至</span>
                  <input class="range-id" aria-label="结束 ID" placeholder="结束 ID（可空）" bind:value={rangeTo} on:keydown={onSearchKey} />
                </div>
              {/if}
            {/if}
            <div class="search-options">
              {#if kind === 'stream'}
                <select aria-label="消息顺序" bind:value={ascending} title="重新提交后生效">
                  <option value={false}>从新到旧</option>
                  <option value={true}>从旧到新</option>
                </select>
                <label><input type="checkbox" bind:checked={showMs} /> 毫秒</label>
                <label><input type="checkbox" bind:checked={showId} /> 显示 ID</label>
              {/if}
              {#if kind !== 'stream' || searchQuery.trim() || search}
                <select aria-label="命中后暂停" bind:value={pauseEvery} title="下次搜索生效">
                  <option value={0}>连续搜索</option>
                  {#each [1, 10, 50, 100, 200] as count}
                    <option value={count}>每命中 {count} 条暂停</option>
                  {/each}
                </select>
              {/if}
            </div>
            {#if rangeError}<div class="err-text">{rangeError}</div>{/if}
            {#if kind === 'list'}
              <div class="csearch-hint">List 按索引从 0 开始逐批读取，命中行显示原始索引。</div>
            {:else if kind === 'stream'}
              <div class="csearch-hint">关键词留空可浏览。点击正文查看详情，右键查看前后文。{rangeMode === 'time' || rangeMode === 'id' ? '范围含两端，留空不限。' : ''}</div>
              {#if search?.selection}
                <div class="applied-range">当前搜索 · {rangeLabel(search.selection, search.selection.range.mode === 'id')} · {search.selection.ascending ? '旧到新' : '新到旧'}</div>
              {/if}
            {:else if kind === 'array'}
              <div class="csearch-hint">Array 保留真实稀疏索引；文本模式由 ARGREP 预筛，正则/JSON 模式先按前缀预筛再本地校验。</div>
            {/if}
            {#if search}
              <div class="csearch-status">
                {#if search.risky}<span class="badge warn" title="嵌套量词可能引发回溯">复杂正则，可能较慢</span>{/if}
                {#if search.scanning}
                  <span class="spin"><Icons name="refresh" size={11} /></span>
                {/if}
                <span class:err-text={!!search.error} title="字节数为已读取的候选内容大小估算，不含协议开销">{searchStatusText(search)}</span>
                {#if search.note}<span class="badge warn">{search.note}</span>{/if}
                {#if search.unchecked > 0}
                  <span class="badge warn" title="单条记录超过 512 KiB 未完整检查，不会被静默判为未命中">有 {search.unchecked} 条超大记录未完整检查</span>
                {/if}
                {#if search.serverPrefilter && !search.error}
                  <span class="badge" title="Redis 服务端 MATCH/GREP 先过滤，无法得知服务端实际检查的候选总数">服务端预筛</span>
                {/if}
                <span class="spacer"></span>
                {#if search.paused}
                  <button class="btn primary" on:click={() => resumeContentSearch(tab.id)}>{search.note ? '释放结果并继续' : '继续搜索'}</button>
                  <button class="link-btn danger" on:click={stopSearch}>停止</button>
                  <button class="link-btn" on:click={clearSearch}>清除搜索</button>
                {:else if !search.scanning}
                  <button class="link-btn" on:click={submitContentSearch}>重新搜索</button>
                  <button class="link-btn" on:click={clearSearch}>清除搜索</button>
                {/if}
              </div>
              {#if search.hits.length > 0}
                <div class="hits">
                  <div class="hits-head">
                    <span>第 {search.page + 1} / {Math.ceil(search.hits.length / 200)} 页 · 每页 200 条</span>
                    <span class="spacer"></span>
                    <button class="btn" disabled={!search.page} on:click={() => search && changeHitPage(tab.id, search.page - 1)}>上一页</button>
                    <button class="btn" disabled={(search.page + 1) * 200 >= search.hits.length} on:click={() => search && changeHitPage(tab.id, search.page + 1)}>下一页</button>
                  </div>
                  {#key search.generation + ':' + search.page}
                  {#if kind === 'stream'}
                    <div class="stream-results">
                      <StreamTable rows={search.hits.slice(search.page * 200, (search.page + 1) * 200)} actions={streamActions} {showId} {showMs} />
                    </div>
                  {:else}
                  <div class="hits-table-wrap">
                    <table class="data-table hits-table">
                      <thead>
                        {#if kind === 'hash'}
                          <tr><th class="w-f">字段</th><th>值</th></tr>
                        {:else if kind === 'set'}
                          <tr><th>成员</th></tr>
                        {:else if kind === 'zset'}
                          <tr><th>分数</th><th>成员</th></tr>
                        {:else if kind === 'list' || kind === 'array'}
                          <tr><th class="w-idx">索引</th><th>值</th></tr>
                        {/if}
                      </thead>
                      <tbody>
                        {#each search.hits.slice(search.page * 200, (search.page + 1) * 200) as hit (hit.hitSeq)}
                          {#if kind === 'hash'}
                            <tr><td class="mono w-f">{hit.field}</td><td class="mono wrap">{hit.value}</td></tr>
                          {:else if kind === 'set'}
                            <tr><td class="mono wrap">{hit.member}</td></tr>
                          {:else if kind === 'zset'}
                            <tr><td class="mono w-score">{hit.score}</td><td class="mono wrap">{hit.member}</td></tr>
                          {:else if kind === 'list' || kind === 'array'}
                            <tr>
                              <td class="mono w-idx"><button class="idx-btn" title="复制索引" on:click={() => applyHitIndex(hit.index)}>#{hit.index}</button></td>
                              <td class="mono wrap">{hit.value}</td>
                            </tr>
                          {/if}
                        {/each}
                      </tbody>
                    </table>
                  </div>
                  {/if}
                  {/key}
                </div>
              {:else if search.scanning}
                <div class="hits-empty">正在扫描候选记录，命中结果会实时显示在这里…</div>
              {:else if search.exhausted && !search.error}
                <div class="hits-empty">已扫描 {search.scanned.toLocaleString()} 条，没有找到匹配的内容。</div>
              {/if}
            {/if}
          </div>

          <!-- 原始数据（搜索激活时折叠显示为次要区域） -->
          {#if browser && kind === 'stream'}
            <StreamPager {browser} actions={streamActions} {showId} {showMs}
              onExit={() => updateDbTab(tab.id, { streamBrowser: undefined })} />
          {:else if !search}
            {#if detail.value.type === 'Hash'}
              <div class="data-wrap">
                <div class="list-meta">共 {detail.size.toLocaleString()} 个字段，已加载 {hashFields().length.toLocaleString()} 个{detail.truncated ? '（预览上限 500，可用上方搜索扫描全部）' : ''}</div>
                <table class="data-table">
                  <thead><tr><th class="w-f">字段</th><th>值</th><th class="w-act">操作</th></tr></thead>
                  <tbody>
                    {#each hashFields() as f (f.field)}
                      <tr>
                        {#if editHashField === f.field}
                          <td><input class="cell-input mono" bind:value={editHashName} on:keydown={(e) => { if (e.key === 'Enter' && !e.isComposing && e.keyCode !== 229) void saveEditHash(); if (e.key === 'Escape') editHashField = null; }} /></td>
                          <td><input class="cell-input mono" bind:value={editHashValue} on:keydown={(e) => { if (e.key === 'Enter' && !e.isComposing && e.keyCode !== 229) void saveEditHash(); if (e.key === 'Escape') editHashField = null; }} /></td>
                          <td class="w-act"><button class="link-btn" on:click={saveEditHash}>保存</button><button class="link-btn" on:click={() => (editHashField = null)}>取消</button></td>
                        {:else}
                          <td class="mono wrap">{f.field}</td>
                          <td class="mono wrap">{f.value}</td>
                          <td class="w-act">
                            {#if !readOnly}
                              <button class="link-btn" on:click={() => startEditHash(f)}>编辑</button>
                              <button class="link-btn danger" on:click={() => detail && hashDelete(tab.id, detail.keyB64, f.field)}>删除</button>
                            {:else}<span class="muted">只读</span>{/if}
                          </td>
                        {/if}
                      </tr>
                    {/each}
                  </tbody>
                </table>
              </div>
              {#if !readOnly}
                <div class="add-row">
                  <input class="cell-input mono" bind:value={newHashField} placeholder="新字段" on:keydown={(e) => { if (e.key === 'Enter' && !e.isComposing && e.keyCode !== 229) void addHash(); }} />
                  <input class="cell-input mono grow" bind:value={newHashValue} placeholder="值" on:keydown={(e) => { if (e.key === 'Enter' && !e.isComposing && e.keyCode !== 229) void addHash(); }} />
                  <button class="btn" on:click={addHash}><Icons name="plus" size={12} /> 添加字段</button>
                </div>
              {/if}
            {:else if detail.value.type === 'List'}
              <div class="data-wrap">
                <div class="list-meta">共 {detail.size.toLocaleString()} 个元素，已加载 {listItems().length.toLocaleString()} 个（从索引 0 开始）{detail.truncated ? '；可搜索全部' : ''}</div>
                <table class="data-table">
                  <thead><tr><th class="w-idx">索引</th><th>值</th><th class="w-act">操作</th></tr></thead>
                  <tbody>
                    {#each listItems() as item, i (i)}
                      <tr>
                        <td class="mono w-idx">{i}</td>
                        {#if editListIndex === i}
                          <td><input class="cell-input mono" bind:value={editListValue} on:keydown={(e) => { if (e.key === 'Enter' && !e.isComposing && e.keyCode !== 229) void saveEditList(); if (e.key === 'Escape') editListIndex = null; }} /></td>
                          <td class="w-act"><button class="link-btn" on:click={saveEditList}>保存</button><button class="link-btn" on:click={() => (editListIndex = null)}>取消</button></td>
                        {:else}
                          <td class="mono wrap">{item}</td>
                          <td class="w-act">
                            {#if !readOnly}
                              <button class="link-btn" on:click={() => startEditList(i, item)}>编辑</button>
                              <button class="link-btn danger" title="删除第一个等于该值的元素" on:click={() => detail && listDelete(tab.id, detail.keyB64, item)}>删除</button>
                            {:else}<span class="muted">只读</span>{/if}
                          </td>
                        {/if}
                      </tr>
                    {/each}
                  </tbody>
                </table>
              </div>
              {#if !readOnly}
                <div class="add-row">
                  <input class="cell-input mono grow" bind:value={newListValue} placeholder="新元素（RPUSH 追加到尾部）" on:keydown={(e) => { if (e.key === 'Enter' && !e.isComposing && e.keyCode !== 229) void addList(); }} />
                  <button class="btn" on:click={addList}><Icons name="plus" size={12} /> 追加元素</button>
                </div>
              {/if}
            {:else if detail.value.type === 'Set'}
              <div class="data-wrap">
                <div class="list-meta">共 {detail.size.toLocaleString()} 个成员，已加载 {setMembers().length.toLocaleString()} 个{detail.truncated ? '（预览上限 500，可用上方搜索扫描全部）' : ''}</div>
                <table class="data-table">
                  <thead><tr><th>成员</th><th class="w-act">操作</th></tr></thead>
                  <tbody>
                    {#each setMembers() as m (m)}
                      <tr>
                        <td class="mono wrap">{m}</td>
                        <td class="w-act">
                          {#if !readOnly}<button class="link-btn danger" on:click={() => detail && setDelete(tab.id, detail.keyB64, m)}>删除</button>{:else}<span class="muted">只读</span>{/if}
                        </td>
                      </tr>
                    {/each}
                  </tbody>
                </table>
              </div>
              {#if !readOnly}
                <div class="add-row">
                  <input class="cell-input mono grow" bind:value={newSetMember} placeholder="新成员（添加/更新）" on:keydown={(e) => { if (e.key === 'Enter' && !e.isComposing && e.keyCode !== 229) void addSet(); }} />
                  <button class="btn" on:click={addSet}><Icons name="plus" size={12} /> 添加成员</button>
                </div>
              {/if}
            {:else if detail.value.type === 'ZSet'}
              <div class="data-wrap">
                <div class="list-meta">共 {detail.size.toLocaleString()} 个成员，已加载 {zsetMembers().length.toLocaleString()} 个（按分数升序）{detail.truncated ? '；可用上方搜索扫描全部' : ''}</div>
                <table class="data-table">
                  <thead><tr><th class="w-score">分数</th><th>成员</th><th class="w-act">操作</th></tr></thead>
                  <tbody>
                    {#each zsetMembers() as z (z.member)}
                      <tr>
                        <td class="mono w-score">{z.score}</td>
                        <td class="mono wrap">{z.member}</td>
                        <td class="w-act">
                          {#if !readOnly}<button class="link-btn danger" on:click={() => detail && zsetDelete(tab.id, detail.keyB64, z.member)}>删除</button>{:else}<span class="muted">只读</span>{/if}
                        </td>
                      </tr>
                    {/each}
                  </tbody>
                </table>
              </div>
              {#if !readOnly}
                <div class="add-row">
                  <input class="cell-input mono score-input" bind:value={newZsetScore} placeholder="分数" on:keydown={(e) => { if (e.key === 'Enter' && !e.isComposing && e.keyCode !== 229) void addZset(); }} />
                  <input class="cell-input mono grow" bind:value={newZsetMember} placeholder="成员（已存在则更新分数）" on:keydown={(e) => { if (e.key === 'Enter' && !e.isComposing && e.keyCode !== 229) void addZset(); }} />
                  <button class="btn" on:click={addZset}><Icons name="plus" size={12} /> 添加 / 更新</button>
                </div>
              {/if}
            {:else if detail.value.type === 'Stream'}
              {@const sd = streamData()}
              <div class="data-wrap">
                <div class="list-meta">
                  共 {sd?.length ?? 0} 条消息；first {sd?.first_id ?? '—'} · last {sd?.last_id ?? '—'} · 已加载最新 {sd?.entries?.length ?? 0} 条
                </div>
                {#if sd?.entries.length}
                  <StreamTable rows={sd.entries} actions={streamActions} {showId} {showMs} />
                {/if}
                {#if sd && sd.entries.length === 0}<div class="hits-empty">Stream 中暂无消息。</div>{/if}
              </div>
            {:else if detail.value.type === 'Array'}
              <div class="data-wrap">
                <div class="list-meta">{detail.logicalValue ?? ''} · 已加载 {arrayItems().length} 个元素（保留稀疏索引与空洞）{detail.truncated ? '；可用上方搜索扫描全部' : ''}</div>
                <table class="data-table">
                  <thead><tr><th class="w-idx">索引</th><th>值</th></tr></thead>
                  <tbody>
                    {#each arrayItems() as a (a.index)}
                      <tr>
                        <td class="mono w-idx"><button class="idx-btn" title="复制索引" on:click={() => applyHitIndex(a.index)}>#{a.index}</button></td>
                        <td class="mono wrap">{a.value}</td>
                      </tr>
                    {/each}
                  </tbody>
                </table>
              </div>
            {:else if detail.value.type === 'Unknown'}
              <div class="hits-empty">{detail.value.data}</div>
            {/if}
          {/if}
        {:else if detail.value.type === 'Unknown'}
          <div class="hits-empty">{detail.value.data}</div>
        {/if}
      {:else if activeView === 'groups' && kind === 'stream' && st.scope}
        {#key keyReadyKey}
          <StreamGroups bind:this={groupsPanel} scope={st.scope} keyB64={detail.keyB64}
            actions={streamActions} onCount={n => groupCount = n} />
        {/key}
      {:else if activeView === 'json'}
        {#if !jsonView.ok}<div class="note"><Icons name="info" size={12} /> {jsonView.error}</div>{/if}
        <pre class="code-view">{jsonView.text}</pre>
      {:else if activeView === 'hex'}
        <div class="hex-wrap">
          {#each hexLines as line}
            <div class="hex-line"><span class="hex-off">{line.offset}</span><span class="hex-bytes">{line.hex}</span><span class="hex-ascii">{line.ascii}</span></div>
          {/each}
          <div class="muted pad">HEX 视图按已加载文本的 UTF-8 字节展示，最多 64 KiB。</div>
        </div>
      {:else if activeView === 'meta'}
        <table class="meta-table">
          <tbody>
            <tr><th>类型</th><td><span class="type-tag" style={`color:${typeColor(kind)};border-color:${typeColor(kind)}`}>{kind}</span></td></tr>
            <tr><th>Key 名称（原始显示）</th><td class="mono wrap">{detail.displayName}</td></tr>
            <tr><th>Key 名称原始字节（Base64）</th><td class="mono wrap">{detail.keyB64} <button class="link-btn" on:click={() => copyText(detail.keyB64, '已复制 Base64')}>复制</button></td></tr>
            <tr><th>键名大小</th><td>{detail.nameBytes} 字节</td></tr>
            <tr><th>内存占用</th><td>{fetchedMeta(detail)}</td></tr>
            <tr><th>逻辑大小</th><td>{detail.logicalValue ?? '—'} {unitLabel(detail.unit)}</td></tr>
            <tr><th>PTTL</th><td>{detail.pttlMs} ms（{fmtTtl(detail.pttlMs)}）</td></tr>
            <tr><th>观测时间</th><td>{fmtTime(detail.observedAt)}</td></tr>
            <tr><th>预览状态</th><td>{detail.truncated ? '已截断（集合预览上限 500 条 / String 预览前 64 KiB）' : '完整'}</td></tr>
            <tr><th>作用域</th><td class="mono">连接 {st?.connectionId} · 代次 #{st?.scope?.connectionEpoch} · DB{st?.db}</td></tr>
            {#if detail.note}<tr><th>补充说明</th><td>{detail.note}</td></tr>{/if}
          </tbody>
        </table>
      {/if}
    </div>
  {/if}

  {#if contextBrowser}
    <Modal title={contextTitle} width="min(1080px, 95vw)" closeOnBackdrop onClose={() => contextBrowser = null}>
      {#key contextBrowser}
        <StreamPager browser={contextBrowser} actions={streamActions} {showId} {showMs} />
      {/key}
    </Modal>
  {/if}

  {#if entryDetail}
    {@const time = streamTime(entryDetail.id)}
    <Modal title="Stream 条目详情" width="min(820px, 94vw)" maxHeight="86vh" closeOnBackdrop onClose={() => (entryDetail = null)}>
      <div class="entry-detail">
        {#if time}
          <div class="entry-id-row">
            <span class="muted">本地时间</span>
            <span class="mono">{time}</span>
            <button class="link-btn" on:click={() => copyText(time, '已复制本地时间')}>复制时间</button>
          </div>
        {/if}
        <div class="entry-id-row">
          <span class="muted">条目 ID</span>
          <span class="mono">{entryDetail.id}</span>
          <button class="link-btn" on:click={() => entryDetail && copyText(entryDetail.id, '已复制条目 ID')}>复制</button>
        </div>
        {#each entryDetail.fields as f, i (i)}
          <div class="entry-field">
            <div class="entry-field-head">
              <b class="mono">{f.name}</b>
              <span class="muted">{f.raw.length.toLocaleString()} 字符</span>
              <span class="spacer"></span>
              {#if f.json !== null}
                <button class="btn" on:click={() => restoreEntryField(i)}>查看原文</button>
              {:else}
                <button class="btn" on:click={() => convertEntryField(i)}>转义为 JSON</button>
              {/if}
              <button class="btn" on:click={() => copyText(f.json ?? f.raw, f.json !== null ? '已复制 JSON' : '已复制值')}>复制</button>
            </div>
            {#if f.error}<div class="entry-field-err">{f.error}</div>{/if}
            <pre class="entry-val mono">{f.json ?? f.raw}</pre>
          </div>
        {/each}
      </div>
    </Modal>
  {/if}
</div>

<style>
  .detail { display: flex; flex-direction: column; height: 100%; min-height: 0; min-width: 0; background: var(--bg-panel); font-size: 12.5px; }
  .state { flex: 1; display: flex; align-items: center; justify-content: center; gap: 10px; color: var(--text-secondary); padding: 24px; }
  .state.err { color: var(--error); }
  .state.err p { color: var(--text-secondary); margin-top: 3px; max-width: 420px; word-break: break-word; }
  .spin { display: inline-flex; animation: spin 0.9s linear infinite; }
  @keyframes spin { to { transform: rotate(360deg); } }
  .btn { display: inline-flex; align-items: center; gap: 5px; height: 26px; padding: 0 9px; border: 1px solid var(--border); border-radius: var(--radius-sm); background: var(--bg-panel); color: var(--text-primary); font-size: 12px; cursor: pointer; white-space: nowrap; }
  .btn:hover:not(:disabled) { background: var(--bg-hover); border-color: var(--border-strong); }
  .btn.primary { background: var(--accent); border-color: var(--accent); color: #fff; }
  .btn.primary:hover:not(:disabled) { background: var(--accent-hover); }
  .btn.danger { color: var(--error); border-color: var(--border); }
  .btn.danger.solid { background: var(--error); border-color: var(--error); color: #fff; }
  .btn:disabled { opacity: 0.55; cursor: default; }
  .icon-btn { width: 26px; height: 26px; display: inline-flex; align-items: center; justify-content: center; border: 1px solid transparent; border-radius: var(--radius-sm); background: transparent; color: var(--text-secondary); cursor: pointer; flex-shrink: 0; }
  .icon-btn:hover { background: var(--bg-hover); color: var(--text-primary); }
  .dhead { padding: 10px 12px 8px; border-bottom: 1px solid var(--border); display: flex; flex-direction: column; gap: 7px; flex-shrink: 0; }
  .dhead-top { display: flex; align-items: center; gap: 7px; min-width: 0; }
  .keyname { font-size: 13.5px; font-weight: 600; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; color: var(--text-primary); }
  .spacer { flex: 1; }
  .mono { font-family: var(--font-mono); }
  .type-tag { font-size: 10px; line-height: 16px; padding: 0 5px; border: 1px solid; border-radius: 3px; flex-shrink: 0; font-family: var(--font-mono); }
  .chips { display: flex; align-items: center; flex-wrap: wrap; gap: 6px; font-size: 11.5px; color: var(--text-muted); }
  .chip { background: var(--bg-raised); border: 1px solid var(--border); padding: 1px 6px; border-radius: 3px; }
  .chip.warn { color: var(--warning); border-color: var(--warning); }
  .chip.ro { color: var(--warning); background: var(--warning-weak); }
  .link-btn { display: inline-flex; align-items: center; gap: 3px; border: none; background: transparent; color: var(--accent-text); font-size: 11.5px; cursor: pointer; padding: 2px 4px; border-radius: 3px; }
  .link-btn:hover:not(:disabled) { background: var(--accent-weak); }
  .link-btn.danger { color: var(--error); }
  .link-btn.danger:hover { background: var(--error-weak); }
  .link-btn:disabled { opacity: 0.45; cursor: default; }
  .inline-form { display: flex; align-items: center; gap: 6px; background: var(--bg-raised); border: 1px solid var(--border); border-radius: var(--radius-sm); padding: 5px 7px; font-size: 11.5px; color: var(--text-secondary); }
  .inline-form input { flex: 1; min-width: 0; height: 26px; border: 1px solid var(--border); background: var(--bg-input); color: var(--text-primary); border-radius: 3px; padding: 0 7px; font-size: 12px; outline: none; }
  .inline-form input:focus { border-color: var(--border-focus); }
  .inline-form.danger-row { color: var(--error); border-color: var(--error); background: var(--error-weak); }
  .note { display: flex; align-items: center; gap: 5px; padding: 5px 12px; font-size: 11.5px; color: var(--warning); background: var(--warning-weak); border-bottom: 1px solid var(--border); }
  .views { display: flex; align-items: center; gap: 2px; padding: 5px 10px 0; border-bottom: 1px solid var(--border); flex-shrink: 0; }
  .views > button { white-space: nowrap; flex-shrink: 0; border: none; background: transparent; color: var(--text-secondary); padding: 5px 10px 7px; font-size: 12px; cursor: pointer; border-bottom: 2px solid transparent; margin-bottom: -1px; display: inline-flex; align-items: center; gap: 4px; }
  .views > button:hover { color: var(--text-primary); }
  .views > button.on { color: var(--accent-text); border-bottom-color: var(--accent); font-weight: 600; }
  .group-count { padding: 1px 5px; border-radius: 8px; background: var(--bg-raised); font-size: 10.5px; font-variant-numeric: tabular-nums; }
  .views > button.on .group-count { background: var(--accent-weak); }
  .range-hint { white-space: nowrap; text-overflow: ellipsis; overflow: hidden; font-size: 10.5px; color: var(--text-faint); padding-right: 2px; }
  .dbody { flex: 1; min-height: 0; overflow: auto; display: flex; flex-direction: column; }
  .local-search { display: flex; align-items: center; gap: 5px; padding: 7px 10px; border-bottom: 1px solid var(--border); background: var(--bg-raised); flex-wrap: wrap; }
  .local-search select { height: 26px; border: 1px solid var(--border); background: var(--bg-input); color: var(--text-primary); border-radius: 3px; font-size: 12px; padding: 0 4px; outline: none; }
  .local-search input { flex: 1; min-width: 120px; height: 26px; border: 1px solid var(--border); background: var(--bg-input); color: var(--text-primary); border-radius: 3px; padding: 0 7px; font-size: 12px; outline: none; }
  .local-search input:focus { border-color: var(--border-focus); }
  .local-stat { font-size: 11.5px; color: var(--success); }
  .local-stat.err { color: var(--error); }
  .warn-inline { color: var(--warning); margin-left: 5px; }
  .trunc-note { display: flex; align-items: center; gap: 6px; flex-wrap: wrap; padding: 6px 10px; font-size: 11.5px; color: var(--warning); background: var(--warning-weak); border-bottom: 1px solid var(--border); }
  .string-editor { flex: 1; min-height: 160px; width: 100%; resize: none; border: none; outline: none; padding: 10px 12px; background: var(--bg-input); color: var(--text-primary); font-size: 12.5px; line-height: 1.6; white-space: pre; overflow: auto; }
  .editor-foot { display: flex; align-items: center; gap: 7px; padding: 6px 10px; border-top: 1px solid var(--border); background: var(--bg-raised); font-size: 11.5px; flex-shrink: 0; }
  .muted { color: var(--text-muted); }
  .err-text { color: var(--error); }
  .ro-note { font-size: 11px; color: var(--warning); padding: 4px 10px; border-top: 1px solid var(--border); }
  .code-view { margin: 0; padding: 10px 12px; font-family: var(--font-mono); font-size: 12px; line-height: 1.6; white-space: pre-wrap; word-break: break-word; color: var(--text-primary); background: var(--bg-code); flex: 1; overflow: auto; }
  .csearch { padding: 8px 10px 6px; border-bottom: 1px solid var(--border); display: flex; flex-direction: column; gap: 5px; background: var(--bg-raised); flex-shrink: 0; }
  .csearch-row { display: flex; flex-wrap: wrap; align-items: center; gap: 5px; }
  .mode-seg { display: inline-flex; border: 1px solid var(--border); border-radius: var(--radius-sm); overflow: hidden; flex-shrink: 0; height: 28px; }
  .mode-seg button { border: none; background: var(--bg-panel); color: var(--text-secondary); font-size: 11.5px; padding: 0 8px; cursor: pointer; display: inline-flex; align-items: center; gap: 3px; }
  .mode-seg button:hover { background: var(--bg-hover); }
  .mode-seg button.on { background: var(--accent-weak); color: var(--accent-text); font-weight: 600; }
  .csearch-input { flex: 1; min-width: 90px; height: 28px; border: 1px solid var(--border); border-radius: var(--radius-sm); background: var(--bg-input); color: var(--text-primary); padding: 0 8px; font-size: 12px; outline: none; }
  .csearch-input:focus { border-color: var(--border-focus); }
  .csearch-hint { font-size: 10.5px; color: var(--text-faint); }
  .csearch-status { display: flex; align-items: center; gap: 6px; flex-wrap: wrap; font-size: 11.5px; color: var(--text-secondary); }
  .badge { font-size: 10.5px; padding: 1px 5px; border-radius: 3px; background: var(--bg-active); color: var(--text-secondary); }
  .badge.warn { color: var(--warning); background: var(--warning-weak); }
  .hits { margin-top: 2px; display: flex; flex-direction: column; min-height: 0; }
  .hits-head { display: flex; align-items: center; gap: 6px; font-size: 11.5px; color: var(--text-muted); padding: 3px 2px; }
  .hits-table-wrap { max-height: 260px; overflow: auto; border: 1px solid var(--border); border-radius: var(--radius-sm); background: var(--bg-panel); }
  .hits-empty { padding: 14px 8px; font-size: 12px; color: var(--text-muted); text-align: center; }
  .data-wrap { flex: 1; min-height: 0; overflow: auto; padding: 6px 10px 10px; }
  .list-meta { font-size: 11.5px; color: var(--text-muted); padding: 3px 0 6px; }
  .data-table { width: 100%; border-collapse: collapse; font-size: 12px; table-layout: fixed; }
  .data-table th { text-align: left; font-weight: 600; color: var(--text-muted); background: var(--bg-raised); padding: 5px 7px; border-bottom: 1px solid var(--border); position: sticky; top: 0; z-index: 1; font-size: 11px; }
  .data-table td { padding: 5px 7px; border-bottom: 1px solid var(--border); vertical-align: top; }
  .data-table tr:hover td { background: var(--bg-hover); }
  .data-table .wrap { white-space: pre-wrap; word-break: break-word; }
  .w-f { width: 30%; }
  .w-idx { width: 92px; }
  .w-score { width: 76px; }
  .w-act { width: 104px; white-space: nowrap; }
  .idx-btn { border: none; background: transparent; color: var(--accent-text); cursor: pointer; font-family: var(--font-mono); font-size: 11.5px; padding: 0; }
  .idx-btn:hover { text-decoration: underline; }
  .search-options { display: flex; align-items: center; gap: 6px; flex-wrap: wrap; color: var(--text-secondary); font-size: 12px; }
  .search-options select, .search-options input { font: inherit; color: var(--text-primary); height: 26px; border: 1px solid var(--border); background: var(--bg-input); border-radius: var(--radius-sm); padding: 0 5px; max-width: 100%; }
  .range-id { width: 155px; }
  .quick-ranges { display: flex; flex-wrap: wrap; gap: 3px; align-items: center; font-size: 11.5px; color: var(--text-secondary); }
  .quick-ranges span { margin-right: 3px; }
  .quick-ranges button { border: 1px solid transparent; background: transparent; color: inherit; border-radius: var(--radius-sm); padding: 3px 6px; font-size: inherit; cursor: pointer; }
  .quick-ranges button:hover { background: var(--bg-hover); }
  .quick-ranges button.on { color: var(--accent-text); background: var(--accent-weak); border-color: var(--border-focus); }
  .search-options label { display: inline-flex; align-items: center; gap: 4px; cursor: pointer; }
  .search-options input[type="checkbox"] { height: 14px; accent-color: var(--accent); }
  .stream-results { display: flex; flex-direction: column; max-height: min(46vh, 540px); border: 1px solid var(--border); border-radius: var(--radius-sm); }
  .applied-range { font-size: 11px; color: var(--text-secondary); overflow-wrap: anywhere; }
  .entry-detail { display: flex; flex-direction: column; gap: 12px; }
  .entry-id-row { display: flex; flex-wrap: wrap; align-items: center; gap: 8px; font-size: 12px; color: var(--text-primary); }
  .entry-field { display: flex; flex-direction: column; gap: 6px; border: 1px solid var(--border); border-radius: var(--radius-sm); overflow: hidden; }
  .entry-field-head { display: flex; align-items: center; gap: 8px; padding: 6px 9px; background: var(--bg-raised); font-size: 12px; }
  .entry-field-err { color: var(--error); font-size: 11.5px; padding: 0 9px; }
  .entry-val { margin: 0; padding: 8px 9px; background: var(--bg-code); font-size: 12px; line-height: 1.6; white-space: pre-wrap; word-break: break-word; max-height: 360px; overflow: auto; }
  .cell-input { height: 25px; border: 1px solid var(--border); background: var(--bg-input); color: var(--text-primary); border-radius: 3px; padding: 0 6px; font-size: 12px; outline: none; width: 100%; }
  .cell-input:focus { border-color: var(--border-focus); }
  .cell-input.grow { flex: 1; }
  .score-input { width: 90px; flex-shrink: 0; }
  .add-row { display: flex; align-items: center; gap: 6px; padding: 8px 10px; border-top: 1px solid var(--border); background: var(--bg-raised); flex-shrink: 0; }
  .hex-wrap { padding: 10px 12px; font-family: var(--font-mono); font-size: 11.5px; line-height: 1.65; overflow: auto; }
  .hex-line { display: flex; gap: 14px; white-space: nowrap; }
  .hex-off { color: var(--text-faint); width: 72px; flex-shrink: 0; }
  .hex-bytes { color: var(--text-primary); min-width: 380px; }
  .hex-ascii { color: var(--text-muted); }
  .pad { padding: 10px 12px; font-size: 11.5px; }
  .meta-table { width: 100%; border-collapse: collapse; font-size: 12px; }
  .meta-table th { text-align: left; font-weight: 600; color: var(--text-muted); padding: 7px 12px; width: 190px; border-bottom: 1px solid var(--border); vertical-align: top; }
  .meta-table td { padding: 7px 12px; border-bottom: 1px solid var(--border); word-break: break-word; }
  .meta-table td.wrap { white-space: pre-wrap; }
</style>
