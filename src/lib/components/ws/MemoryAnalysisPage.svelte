<script lang="ts">
  import { onMount } from 'svelte';
  import { get } from 'svelte/store';
  import Icons from '$lib/components/Icons.svelte';
  import PrefixTree from './PrefixTree.svelte';
  import MemoryOverview from './MemoryOverview.svelte';
  import {
    analysisJobs, emptyState, manualOptions, configureAnalysis, readMemoryCache, optionsFor,
    startAnalysis,
    controlAnalysis,
    refreshSnapshot,
    fetchAnalysisPage,
    exportAnalysisCsv,
    releaseAnalysis,
    type AnalysisUiOptions,
  } from '$lib/stores/analysis';
  import {
    connRuntime,
    ensureConnected,
    refreshConnectionInfo,
    openTab,
    ensureDbTab,
    selectKey,
    type ConnRuntime,
  } from '$lib/stores/workspace';
  import { savedConnections } from '$lib/stores/redis';
  import { notify, notifyError } from '$lib/stores/toast';
  import type { AnalysisProgress, AnalysisSnapshot, DbReport, DetailPage, DetailRow, ExportResult, TreeNode } from '$lib/types';

  import { speeds, intervals, liveCounts, type Cache, type Policy } from '$lib/stores/memoryPolicy';

  export let connectionId: string;

  $: rt = $connRuntime[connectionId];
  $: conn = $savedConnections.find((c) => c.id === connectionId);
  $: readOnly = !!conn?.readOnly;
  $: ui = $analysisJobs[connectionId] ?? emptyState(conn);
  $: jobId = ui.jobId;
  $: snapshot = ui.snapshot;
  $: progress = ui.progress;
  let lastSpeed = get(analysisJobs)[connectionId]?.policy.speed ?? 'smart';
  let options: AnalysisUiOptions = manualOptions(connectionId, lastSpeed);
  $: if (ui.policy.speed !== lastSpeed) {
    lastSpeed = ui.policy.speed;
    options.commandsPerSecond = speeds[ui.policy.speed].rate;
  }
  let offlineCache: Cache | null = null;
  let readSeq = 0;
  $: if (!rt?.epoch && conn) loadOffline(conn);
  function loadOffline(target: Parameters<typeof readMemoryCache>[0]) {
    const seq = ++readSeq;
    void readMemoryCache(target).then(({ cache }) => {
      if (seq === readSeq) offlineCache = cache;
    });
  }
  $: counts = liveCounts(rt?.dbs, rt?.overview);
  $: protectedProd = conn?.envTag === 'prod' && ui.policy.protect;
  $: pinned = jobId && !ui.automatic && (snapshot?.mode === 'full' || ui.pattern !== '*');
  $: jobState = computeJobState(snapshot, progress);
  $: running = ui.starting || (!!jobId && !snapshot?.finishedAt);
  $: dbUniverse = buildUniverse(rt, options.dbs);
  $: selectedDbs = effectiveSelected(options.dbs, dbUniverse, rt);
  $: displayDbs = computeDisplayDbs(selectedDbs, snapshot, progress);

  let resultDb = 0;
  let lastDetailDb = -1;
  let lastJobId: number | null = null;
  let connecting = false;

  // 完整明细分页状态
  let sort = 'mem_desc';
  let filterType = 'all';
  let minBytesInput = '';
  let minBytesValue: number | undefined = undefined;
  let page: DetailPage | null = null;
  let pageTokens: (string | null)[] = [null];
  let pageIndex = 0;
  let pageLoading = false;
  let pageError = '';
  let exporting = false;
  let exportResult: ExportResult | null = null;
  let exportError = '';
  let locating = false;

  onMount(() => {
    const refresh = () => {
      void refreshSnapshot(connectionId);
      void refreshConnectionInfo(connectionId);
    };
    window.addEventListener('ws-refresh', refresh);
    return () => window.removeEventListener('ws-refresh', refresh);
  });

  function changePolicy(patch: Partial<Policy>) {
    if (patch.keepHistory === false && Object.values(ui.cache.history).some(rows => rows.length > 1) &&
        !confirm('关闭后将仅保留每个 DB 的最新汇总，清除更早的趋势记录。是否继续？')) return;
    void configureAnalysis(connectionId, { ...ui.policy, ...patch });
  }

  function computeJobState(snap: AnalysisSnapshot | null, prog: Record<number, AnalysisProgress>): string {
    if (snap) return snap.state;
    const list = Object.values(prog);
    if (list.some((p) => p.state === 'running')) return 'running';
    if (list.some((p) => p.state === 'paused')) return 'paused';
    return 'idle';
  }

  function buildUniverse(r: ConnRuntime | undefined, chosen: number[]): number[] {
    const set = new Set<number>();
    if (r?.dbs) {
      if (r.dbs.cluster) set.add(0);
      else {
        set.add(0);
        for (const d of r.dbs.discovered) set.add(d.db);
        if (r.dbs.configured) {
          const max = Math.min(r.dbs.configured, 64);
          for (let i = 0; i < max; i += 1) set.add(i);
        }
      }
    } else {
      set.add(0);
    }
    for (const d of chosen) set.add(d);
    return [...set].sort((a, b) => a - b);
  }

  function effectiveSelected(chosen: number[], universe: number[], r: ConnRuntime | undefined): number[] {
    if (chosen.length > 0) return chosen.filter((d) => universe.includes(d));
    if (r?.dbs && !r.dbs.cluster) {
      const withKeys = r.dbs.discovered.map((d) => d.db);
      if (withKeys.length > 0) return withKeys.sort((a, b) => a - b);
    }
    return [universe[0] ?? 0];
  }

  function computeDisplayDbs(sel: number[], snap: AnalysisSnapshot | null, prog: Record<number, AnalysisProgress>): number[] {
    const set = new Set<number>(snap ? snap.queue : sel);
    if (snap?.currentDb != null) set.add(snap.currentDb);
    if (snap) for (const r of snap.dbs) set.add(r.db);
    for (const k of Object.keys(prog)) set.add(Number(k));
    return [...set].sort((a, b) => a - b);
  }

  function toggleDb(db: number) {
    if (running) return;
    const cur = new Set(selectedDbs);
    if (cur.has(db)) cur.delete(db);
    else cur.add(db);
    if (cur.size === 0) {
      notify('至少选择一个 DB', 'info');
      return;
    }
    options.dbs = [...cur].sort((a, b) => a - b);
  }

  async function connectNow() {
    if (!conn) return;
    connecting = true;
    try {
      await ensureConnected(conn);
    } catch (e) {
      notifyError(e);
    } finally {
      connecting = false;
    }
  }

  async function quickScan(dbs: number[]) {
    if (!rt?.epoch || running || ui.sampling || !dbs.length) return;
    if (pinned && !confirm('新的扫描会释放当前手动报告和临时索引，是否继续？')) return;
    resultDb = dbs[0];
    await startAnalysis(connectionId, rt.epoch, dbs, optionsFor(ui.policy.speed));
  }

  async function start() {
    if (!rt?.epoch || !conn) return;
    const opts: AnalysisUiOptions = { ...options, dbs: selectedDbs };
    if (!Number.isInteger(opts.commandsPerSecond) || opts.commandsPerSecond < 1 || opts.commandsPerSecond > 1000000) {
      notify('每秒命令数必须是 1 至 1,000,000 的整数', 'error');
      return;
    }
    page = null;
    pageError = '';
    pageTokens = [null];
    pageIndex = 0;
    exportResult = null;
    exportError = '';
    await startAnalysis(connectionId, rt.epoch, selectedDbs, opts);
    const st = get(analysisJobs)[connectionId];
    if (!st) return;
    if (st.error) notify(st.error, 'error');
    else if (st.jobId) notify('分析任务已启动');
  }

  async function control(action: 'pause' | 'resume' | 'cancel') {
    await controlAnalysis(connectionId, action);
    if (action === 'cancel') notify('已请求取消，当前批次完成后停止并保留结果', 'info');
  }

  async function release() {
    if (!jobId) return;
    await releaseAnalysis(connectionId);
    page = null;
    pageError = '';
    pageTokens = [null];
    pageIndex = 0;
    exportResult = null;
    exportError = '';
    notify('已释放任务与本地临时索引');
  }

  function stateLabel(s: string): string {
    switch (s) {
      case 'running':
        return '运行中';
      case 'queued':
        return '排队中';
      case 'paused':
        return '已暂停';
      case 'completed':
        return '已完成';
      case 'partial':
        return '部分完成';
      case 'cancelled':
        return '已取消';
      case 'failed':
        return '失败';
      case 'idle':
        return '未开始';
      default:
        return s;
    }
  }

  function reportFor(db: number): { report: DbReport | null; prog: AnalysisProgress | null } {
    const report = snapshot?.dbs.find((r) => r.db === db) || null;
    const prog = progress[db] || null;
    return { report, prog };
  }

  // 模板调用这些函数时必须把响应式依赖作为参数传入，Svelte 才会在快照/进度更新时重新求值
  function liveState(db: number, snap: AnalysisSnapshot | null, progMap: Record<number, AnalysisProgress>, js: string, selected: number[]): string {
    const report = snap?.dbs.find((r) => r.db === db) || null;
    const prog = progMap[db] || null;
    const isRunning = js === 'running' || js === 'queued' || js === 'paused';
    if (prog && isRunning) return prog.state;
    if (report) return report.state;
    if (prog) return prog.state;
    if (isRunning && snap?.currentDb === db) return 'running';
    if (selected.includes(db) && isRunning && snap?.currentDb !== db && snap?.currentDb !== undefined && snap?.currentDb !== null) return 'queued';
    return isRunning && !report ? 'queued' : 'idle';
  }

  function liveCounters(db: number, snap: AnalysisSnapshot | null, progMap: Record<number, AnalysisProgress>) {
    const report = snap?.dbs.find((r) => r.db === db) || null;
    const prog = progMap[db] || null;
    return {
      scanned: prog?.scanned ?? report?.scanned ?? 0,
      unique: prog?.unique ?? report?.unique ?? 0,
      measured: prog?.measured ?? report?.measured ?? 0,
      vanished: prog?.vanished ?? report?.vanished ?? 0,
      failed: prog?.failed ?? report?.failed ?? 0,
      bytes: prog?.bytes ?? report?.bytes ?? 0,
      rate: prog?.rate ?? report?.rate ?? 0,
      elapsedMs: prog?.elapsedMs ?? report?.elapsedMs ?? 0,
      totalAtStart: prog?.totalAtStart ?? report?.totalAtStart ?? null,
      note: prog?.note ?? report?.note ?? null,
      error: prog?.error ?? null,
      errors: report?.errors ?? [],
      memoryComplete: report?.memoryComplete ?? true,
      countComplete: report?.countComplete ?? true,
      detailComplete: report?.detailComplete ?? true,
      indexAvailable: report?.indexAvailable ?? false,
    };
  }

  function fmtBytes(n: number): string {
    if (!Number.isFinite(n) || n <= 0) return '0 B';
    const u = ['B', 'KB', 'MB', 'GB', 'TB'];
    let v = n;
    let i = 0;
    while (v >= 1024 && i < u.length - 1) {
      v /= 1024;
      i += 1;
    }
    return `${v >= 100 || i === 0 ? v.toFixed(0) : v.toFixed(2)} ${u[i]}`;
  }

  function fmtDuration(ms: number): string {
    if (!ms) return '—';
    if (ms < 1000) return `${ms} ms`;
    const s = ms / 1000;
    if (s < 60) return `${s.toFixed(1)} s`;
    const m = Math.floor(s / 60);
    return `${m} 分 ${Math.floor(s % 60)} 秒`;
  }

  function statOf(report: DbReport | null): { keys: number; bytes: number } {
    if (!report) return { keys: 0, bytes: 0 };
    return { keys: report.measured || report.unique, bytes: report.bytes };
  }

  function resetDetail(loadNow = true) {
    page = null;
    pageError = '';
    pageTokens = [null];
    pageIndex = 0;
    minBytesValue = undefined;
    minBytesInput = '';
    filterType = 'all';
    sort = 'mem_desc';
    exportResult = null;
    exportError = '';
    if (loadNow) void loadPage(true);
  }

  let pageRequest = 0;
  async function loadPage(reset: boolean, target = 0) {
    if (!jobId || !resultDbReady) return;
    const request = ++pageRequest;
    if (reset) {
      page = null;
      pageTokens = [null];
      pageIndex = 0;
    }
    const reqDb = resultDb;
    const reqJob = jobId;
    pageLoading = true;
    pageError = '';
    try {
      const token = pageTokens[target] || null;
      const res = await fetchAnalysisPage(reqJob, reqDb, {
        sort,
        keyType: filterType,
        minBytes: minBytesValue,
        pageSize: 200,
        pageToken: reset ? null : token,
      });
      // 切库/新任务后丢弃过期响应
      if (request !== pageRequest || reqDb !== resultDb || reqJob !== jobId) return;
      page = res;
      pageIndex = target;
      pageTokens.length = target + 1;
      if (res.nextToken) pageTokens.push(res.nextToken);
    } catch (e) {
      if (request === pageRequest && reqDb === resultDb && reqJob === jobId) pageError = e instanceof Error ? e.message : String(e);
    } finally {
      if (request === pageRequest && reqDb === resultDb && reqJob === jobId) pageLoading = false;
    }
  }

  // 新任务（jobId 变化）时清空上一任务的错误、分页与导出状态，避免旧错误横幅残留
  $: if (jobId !== lastJobId) {
    pageRequest++;
    lastJobId = jobId;
    pageLoading = false;
    page = null;
    pageError = '';
    pageTokens = [null];
    pageIndex = 0;
    exportResult = null;
    exportError = '';
  }

  $: resultDbReady = displayDbs.includes(resultDb);

  $: if (displayDbs.length > 0 && !displayDbs.includes(resultDb)) {
    resultDb = displayDbs[0];
  }

  $: if (resultDb !== lastDetailDb) {
    pageRequest++;
    lastDetailDb = resultDb;
    pageLoading = false;
    page = null;
    pageError = '';
    const { report } = reportFor(resultDb);
    const available = !!report?.finishedAt && !!report.indexAvailable && snapshot?.mode === 'full';
    if (available) {
      sort = 'mem_desc';
      filterType = 'all';
      minBytesInput = '';
      minBytesValue = undefined;
      exportResult = null;
      exportError = '';
      void loadPage(true);
    } else {
      page = null;
    }
  }

  // 分析完成 / 快照更新后，若当前 DB 有索引且尚未加载，则自动加载第一页
  $: if (snapshot && resultDbReady && !pageLoading && !page && !pageError) {
    const { report } = reportFor(resultDb);
    if (report?.finishedAt && report.indexAvailable && snapshot.mode === 'full') {
      void loadPage(true);
    }
  }

  function applyFilters() {
    const raw = minBytesInput.trim();
    if (raw && (!/^\d+$/.test(raw) || Number(raw) < 0)) {
      notify('最小大小必须是非负整数（字节）', 'error');
      return;
    }
    minBytesValue = raw ? Number(raw) : undefined;
    pageIndex = 0;
    pageTokens = [null];
    void loadPage(true);
  }

  function changeSort(v: string) {
    sort = v;
    pageIndex = 0;
    pageTokens = [null];
    void loadPage(true);
  }

  function changeType(v: string) {
    filterType = v;
    pageIndex = 0;
    pageTokens = [null];
    void loadPage(true);
  }

  function nextPage() {
    if (!page?.nextToken) return;
    void loadPage(false, pageIndex + 1);
  }

  function prevPage() {
    if (pageIndex <= 0) return;
    void loadPage(false, pageIndex - 1);
  }

  async function doExport() {
    if (!jobId) return;
    exporting = true;
    exportError = '';
    try {
      const res = await exportAnalysisCsv(jobId, resultDb, { keyType: filterType, minBytes: minBytesValue });
      exportResult = res;
      notify(`已导出 ${res.rows.toLocaleString()} 行 CSV`);
    } catch (e) {
      exportError = e instanceof Error ? e.message : String(e);
    } finally {
      exporting = false;
    }
  }

  async function copyPath(p: string) {
    try {
      await navigator.clipboard.writeText(p);
      notify('已复制路径');
    } catch {
      notify('复制失败', 'error');
    }
  }

  async function locateKey(db: number, keyB64: string) {
    locating = true;
    try {
      const tabId = openTab('db', connectionId, db);
      await ensureDbTab(tabId);
      await selectKey(tabId, keyB64);
    } catch (e) {
      notifyError(e);
    } finally {
      locating = false;
    }
  }

  function pctOf(n: number, total: number): number {
    if (!total || total <= 0) return 0;
    return Math.max(0, Math.min(100, (n / total) * 100));
  }

  function chosenDbsLabel(selected: number[]): string {
    return selected.map((d) => `DB${d}`).join('、');
  }

  function modeLabel(m: string): string {
    return m === 'full' ? '完整明细' : '仅统计内存';
  }
</script>

<div class="mem-page">
  <div class="page-head">
    <div>
      <h1><Icons name="bars" size={17} /> 多 DB 内存分析</h1>
      <p class="sub">{conn?.name || connectionId} · {rt?.overview ? `v${rt.overview.version} · ${rt.overview.mode === 'cluster' ? 'Cluster' : rt.overview.mode === 'sentinel' ? 'Sentinel' : '单机'}` : '未连接'}{rt?.epoch ? ` · 连接代次 #${rt.epoch}` : ''}</p>
    </div>
    <div class="head-right">
      {#if rt?.epoch}
        <span class="state-pill {jobState}"><i class="dot"></i>{ui.sampling ? '抽样中' : !jobId && Object.keys(ui.cache.history).length ? '已加载汇总' : stateLabel(jobState)}{jobId ? ` · 任务 #${jobId}` : ''}</span>
      {:else}
        <span class="state-pill idle"><i class="dot"></i>未连接</span>
      {/if}
    </div>
  </div>

  {#if rt?.epoch}
    <MemoryOverview {counts} cache={ui.cache} policy={ui.policy} used={rt.overview?.usedMemory ?? 0}
      cluster={!!rt.dbs?.cluster} disabled={running || ui.sampling || !ui.ready || !!rt.error} scan={quickScan} />
    {#if rt.error}<div class="banner warn">连接信息刷新失败，显示上次记录 · {rt.error}</div>{/if}
  {:else if offlineCache && Object.keys(offlineCache.history).length}
    <MemoryOverview offline cache={offlineCache} policy={ui.policy} used={offlineCache.used}
      counts={Object.fromEntries(Object.entries(offlineCache.history).map(([db, history]) => [db, history[0]?.keys ?? 0]))}
      scan={quickScan} />
  {/if}

  {#if !rt?.epoch}
    <div class="gate">
      <div class="gate-icon"><Icons name="database" size={22} /></div>
      <b>需要先连接 {conn?.name || connectionId}</b>
      <p class="gate-url">{conn?.url || '连接不存在'}</p>
      {#if rt?.error}<div class="gate-err"><Icons name="alert" size={13} /> {rt.error}</div>{/if}
      <div class="gate-actions">
        {#if conn}<button class="btn primary" disabled={connecting} on:click={connectNow}>{connecting ? '连接中…' : '连接并加载 DB 列表'}</button>{/if}
      </div>
      <p class="muted">内存分析始终使用独立作用域连接（连接 + 代次 + DB），不会影响其他标签页。</p>
    </div>
  {:else}
    <section class="panel">
      <div class="panel-title">
        <b>分析策略</b>
        {#if ui.sampling}<span class="state-pill running">首次抽样中</span>
        {:else if running && ui.automatic}<span class="state-pill running">{jobState === 'paused' ? '后台已暂停' : '后台扫描中'}</span>
        {:else if protectedProd && ui.policy.auto !== 'off'}<span class="muted">生产保护已启用，仅对无缓存的 DB 抽样</span>
        {:else if ui.policy.auto === 'off'}<span class="muted">只更新实例信息，不自动抽样或扫描</span>
        {:else if pinned && (ui.policy.auto !== 'cache' || ui.policy.onChange)}<span class="muted">保留手动报告，释放任务后恢复自动扫描</span>
        {:else if ui.policy.auto === 'connect'}<span class="muted">下次连接时，全扫所有非空 DB 一次</span>
        {:else if ui.policy.auto === 'timed' && ui.nextScan}<span class="muted">下次全扫约在 {new Date(ui.nextScan).toLocaleString()}</span>
        {:else}<span class="muted">优先读本地汇总，仅对无缓存的 DB 抽样</span>{/if}
      </div>
      <div class="opt-grid">
        <label class="opt">当前连接
          <select value={ui.policy.auto} disabled={!ui.ready || ui.starting} on:change={(e) => changePolicy({ auto: e.currentTarget.value as Policy['auto'], onChange: false })}>
            <option value="cache">智能缓存（推荐）</option>
            <option value="off">仅手动分析</option>
            <option value="timed">定时全量分析</option>
            <option value="connect">每次连接全量分析</option>
          </select>
        </label>
        {#if ui.policy.auto === 'timed'}
          <label class="opt">全扫间隔
            <select value={ui.policy.minutes} disabled={protectedProd} on:change={(e) => changePolicy({ minutes: Number(e.currentTarget.value) })}>
              {#each intervals as minutes}<option value={minutes}>{minutes === 30 ? '30 分钟' : minutes / 60 + ' 小时'}</option>{/each}
            </select>
          </label>
        {/if}
        <label class="opt">性能档
          <select value={ui.policy.speed} disabled={!ui.ready || running || ui.sampling} on:change={(e) => changePolicy({ speed: e.currentTarget.value as Policy['speed'] })}>
            {#each Object.entries(speeds) as [key, speed]}
              <option value={key}>{speed.name} · {speed.rate.toLocaleString()} 命令/秒</option>
            {/each}
          </select>
        </label>
      </div>
      <div class="policy-flags">
        <label class="chk"><input type="checkbox" checked={ui.policy.keepHistory} on:change={e => { changePolicy({ keepHistory: e.currentTarget.checked }); e.currentTarget.checked = get(analysisJobs)[connectionId].policy.keepHistory; }} />保留历史汇总</label>
        <label class="chk"><input type="checkbox" disabled={!ui.policy.keepHistory} checked={ui.policy.keepHistory && ui.policy.trend} on:change={e => changePolicy({ trend: e.currentTarget.checked })} />全扫趋势</label>
        <label class="chk"><input type="checkbox" checked={ui.policy.alerts} on:change={e => changePolicy({ alerts: e.currentTarget.checked })} />变化提醒</label>
        {#if conn?.envTag === 'prod'}
          <label class="chk"><input type="checkbox" checked={ui.policy.protect} on:change={e => changePolicy({ protect: e.currentTarget.checked })} />生产保护</label>
        {/if}
        {#if ui.policy.auto !== 'off'}
          <label class="chk" title="任一 DB 的 Key 数量或实例内存变化达到 10%，至少间隔 60 秒"><input type="checkbox" disabled={protectedProd} checked={!protectedProd && ui.policy.onChange} on:change={e => changePolicy({ onChange: e.currentTarget.checked })} />变化 ≥ 10% 时自动全扫</label>
        {/if}
      </div>
      {#if ui.storageWarning}<span class="warn-inline">本地存储不可用，设置或汇总可能无法跨会话保存。</span>{/if}
    </section>
    <!-- 选项区 -->
    <section class="panel">
      <div class="panel-title"><b>手动分析</b><span class="muted">所选 DB 依次执行，以下设置只用于手动任务</span></div>
      <div class="opt-grid">
        <label class="opt">
          <span>匹配模式（SCAN MATCH）</span>
          <input class="mono" bind:value={options.pattern} disabled={running} placeholder="* 或 user:*" />
        </label>
        <label class="opt">
          <span>分析模式</span>
          <select bind:value={options.mode} on:change={(e) => options.persistIndex = e.currentTarget.value === 'full'} disabled={running}>
            <option value="memory">仅统计内存（前缀树 + Top N）</option>
            <option value="full">完整明细（额外建立本地可分页索引）</option>
          </select>
        </label>
        <label class="opt">
          <span>每秒命令上限</span>
          <input type="number" min="1" max="1000000" bind:value={options.commandsPerSecond} disabled={running} />
        </label>
        <label class="opt">
          <span>Top N（大 Key）</span>
          <input type="number" min="1" max="1000" bind:value={options.topN} disabled={running} />
        </label>
        <label class="opt">
          <span>MEMORY USAGE SAMPLES</span>
          <input type="number" min="1" max="100" bind:value={options.samples} disabled={running} />
        </label>
        <label class="opt">
          <span>前缀分隔符</span>
          <input class="mono" maxlength="3" bind:value={options.delimiter} disabled={running} />
        </label>
        <label class="opt">
          <span>最大目录深度</span>
          <input type="number" min="1" max="8" bind:value={options.maxDepth} disabled={running} />
        </label>
        <div class="opt checks">
          <label class="chk"><input type="checkbox" bind:checked={options.groupIds} disabled={running} /> 数字 / UUID / 长十六进制段归并</label>
          <label class="chk"><input type="checkbox" bind:checked={options.persistIndex} disabled={running} /> 使用磁盘临时索引（适合超大库）</label>
        </div>
      </div>

      <div class="db-pick">
        <div class="db-pick-head">
          <b>选择 DB</b>
          {#if rt.dbs}
            <span class="muted">
              {rt.dbs.databasesKnown ? `已配置 ${rt.dbs.configured} 个 DB` : 'DB 上限未知（无 CONFIG 权限）'}
              {#if rt.dbs.discovered.length > 0} · 已发现 {rt.dbs.discovered.length} 个非空 DB{/if}
              {#if rt.dbs.cluster} · Cluster 仅支持 DB0{/if}
            </span>
          {/if}
          <span class="spacer"></span>
          <span class="picked">已选：{chosenDbsLabel(selectedDbs)}</span>
        </div>
        <div class="db-chips">
          {#each dbUniverse as db (db)}
            {@const sel = selectedDbs.includes(db)}
            {@const count = rt.dbs?.discovered.find((d) => d.db === db)?.keys ?? 0}
            <button class="db-chip" class:on={sel} disabled={running} on:click={() => toggleDb(db)} title={sel ? '取消选择' : '选择该 DB'}>
              <span class="box" class:on={sel}>{sel ? '✓' : ''}</span>
              DB{db}
              {#if count > 0}<span class="cnt">{count.toLocaleString()}</span>{/if}
            </button>
          {/each}
        </div>
        {#if readOnly}<div class="ro-inline"><Icons name="lock" size={11} /> 只读连接：分析本身不写入数据，可正常使用。</div>{/if}
      </div>

      <div class="actions">
        {#if !running || ui.starting}
          <button class="btn primary" on:click={start} disabled={!ui.ready || selectedDbs.length === 0 || ui.starting || ui.sampling}>
            <Icons name="play" size={12} /> {ui.starting ? '启动中…' : '开始分析'}
          </button>
        {:else}
          {#if jobState === 'paused'}
            <button class="btn primary" on:click={() => control('resume')}><Icons name="play" size={12} /> 继续</button>
          {:else}
            <button class="btn" on:click={() => control('pause')}><Icons name="pause" size={12} /> 暂停</button>
          {/if}
          <button class="btn danger" on:click={() => control('cancel')}><Icons name="stop" size={12} /> 取消</button>
        {/if}
        {#if jobId}
          <button class="btn" on:click={() => refreshSnapshot(connectionId)}><Icons name="refresh" size={12} /> 刷新快照</button>
          <button class="btn" on:click={release}>释放任务与临时索引</button>
        {/if}
        {#if !running && options.mode === 'full' && !options.persistIndex}
          <span class="warn-inline">明细仅保存在内存，去重超过 128 MiB 后需开启磁盘索引重跑。</span>
        {/if}
      </div>
      {#if ui.error}<div class="banner err"><Icons name="alert" size={13} /> {ui.error}</div>{/if}
    </section>

    <!-- 进度区 -->
    {#if jobId}
      <section class="panel">
        <div class="panel-title">
          <b>进度</b>
          {#if snapshot}
            <span class="muted">开始 {snapshot.startedAt ? new Date(Number(snapshot.startedAt)).toLocaleTimeString() : '—'}{snapshot.currentDb !== null ? ` · 当前 DB${snapshot.currentDb}` : ''}{snapshot.queue.length > 0 ? ` · 队列 ${snapshot.queue.map((d) => 'DB' + d).join(' ')}` : ''}</span>
            <span class="spacer"></span>
            <span class="badge mode">{modeLabel(snapshot.mode)}</span>
          {/if}
        </div>
        {#if snapshot?.error}
          <div class="banner warn"><Icons name="alert" size={13} /> {snapshot.error}</div>
        {/if}
        <div class="prog-grid">
          {#each displayDbs as db (db)}
            {@const cs = liveCounters(db, snapshot, progress)}
            {@const rs = liveState(db, snapshot, progress, jobState, selectedDbs)}
            <div class="prog-card" class:active={rs === 'running'}>
              <div class="prog-head">
                <b>DB{db}</b>
                <span class="state-pill {rs}"><i class="dot"></i>{stateLabel(rs)}</span>
                <span class="spacer"></span>
                {#if cs.totalAtStart !== null}<span class="muted">起始 {cs.totalAtStart.toLocaleString()} keys</span>{/if}
              </div>
              <div class="prog-nums">
                <div><span>已扫描</span><b>{cs.scanned.toLocaleString()}</b></div>
                <div><span>去重</span><b>{cs.unique.toLocaleString()}</b></div>
                <div><span>已测内存</span><b>{cs.measured.toLocaleString()}</b></div>
                <div><span>已消失</span><b>{cs.vanished.toLocaleString()}</b></div>
                <div><span>失败</span><b>{cs.failed.toLocaleString()}</b></div>
                <div><span>合计内存</span><b title={`${cs.bytes.toLocaleString()} 字节`}>{cs.measured || cs.memoryComplete && rs === 'completed' ? fmtBytes(cs.bytes) : '—'}</b></div>
                <div><span>速率</span><b>{cs.rate > 0 ? `${cs.rate.toFixed(0)}/s` : '—'}</b></div>
                <div><span>耗时</span><b>{fmtDuration(cs.elapsedMs)}</b></div>
              </div>
              <div class="prog-bar" title={cs.totalAtStart ? `已扫描 ${cs.scanned} / 起始 ${cs.totalAtStart}` : ''}>
                <i style={`width:${cs.totalAtStart ? Math.min(100, pctOf(cs.scanned, cs.totalAtStart)).toFixed(1) : '0'}%`}></i>
              </div>
              {#if snapshot?.dbs.find(r => r.db === db)?.finishedAt}
              <div class="completeness">
                <span class="cflag" class:ok={cs.countComplete} class:bad={!cs.countComplete}>{cs.countComplete ? '数量完整' : '数量不全'}</span>
                <span class="cflag" class:ok={cs.memoryComplete} class:bad={!cs.memoryComplete}>{cs.memoryComplete ? '内存完整' : '内存不全'}</span>
                {#if snapshot.mode === 'full'}<span class="cflag" class:ok={cs.detailComplete} class:bad={!cs.detailComplete}>{cs.detailComplete ? '明细完整' : '明细不全'}</span>{/if}
              </div>
              {/if}
              {#if cs.note}<div class="prog-note"><Icons name="info" size={11} /> {cs.note}</div>{/if}
              {#if cs.error && !cs.note}<div class="prog-note err">{cs.error}</div>{/if}
              {#each cs.errors as err}<div class="prog-note err">{err}</div>{/each}
            </div>
          {/each}
        </div>
      </section>
    {/if}

    <!-- 结果区 -->
    {#if snapshot && snapshot.finishedAt && snapshot.dbs.length > 0}
      <section class="panel results">
        <div class="panel-title">
          <b>结果</b>
          <span class="muted">任务 #{snapshot.jobId} · {modeLabel(snapshot.mode)} · {stateLabel(snapshot.state)}</span>
          <span class="spacer"></span>
          <div class="db-tabs">
            {#each snapshot.dbs as r (r.db)}
              <button class:on={resultDb === r.db} on:click={() => (resultDb = r.db)}>DB{r.db}<span class="tab-state">{stateLabel(r.state)}</span></button>
            {/each}
          </div>
        </div>

        {#if snapshot.dbs.some((r) => r.state !== 'completed')}
          <div class="banner warn">
            <Icons name="alert" size={13} />
            <span>部分 DB 未完整完成：{snapshot.dbs.filter((r) => r.state !== 'completed').map((r) => `DB${r.db}（${stateLabel(r.state)}）`).join('、')}。以下结果包含已采集的数据，完整性标记见各 DB 卡片。</span>
          </div>
        {/if}

        {#each snapshot.dbs.filter((r) => r.db === resultDb) as report (report.db)}
          {@const counts = liveCounters(report.db, snapshot, progress)}
          <div class="summary">
            <div class="sum-card"><span>Key 数量（已测内存）</span><b>{counts.measured.toLocaleString()}</b></div>
            <div class="sum-card"><span>合计内存</span><b>{#if counts.measured || counts.memoryComplete}{fmtBytes(counts.bytes)} <small>{counts.bytes.toLocaleString()} B</small>{:else}—{/if}</b></div>
            <div class="sum-card"><span>去重 Key 数</span><b>{counts.unique.toLocaleString()}</b></div>
            <div class="sum-card"><span>已扫描候选</span><b>{counts.scanned.toLocaleString()}</b></div>
            <div class="sum-card"><span>已消失 / 失败</span><b>{counts.vanished.toLocaleString()} / {counts.failed.toLocaleString()}</b></div>
            <div class="sum-card"><span>耗时 / 速率</span><b>{fmtDuration(counts.elapsedMs)} · {counts.rate > 0 ? `${counts.rate.toFixed(0)}/s` : '—'}</b></div>
          </div>
          {#if !counts.memoryComplete}
            <div class="banner warn"><Icons name="warning" size={13} /> 内存测量不完整（服务器可能不支持或无权限执行 MEMORY USAGE），以下合计仅代表已测量部分。</div>
          {/if}

          <!-- 前缀树（前缀维度合计 + 大 Key 预览 + 数量维度） -->
          <h3>前缀树{snapshot.mode === 'full' ? '与类型分布' : ''} <small>按内存降序；点击前缀模式可复制，用于 Key 浏览的 Glob 搜索</small></h3>
          {#if report.tree}
            <div class="tree-table">
              <div class="pt-head">
                <div class="cell-name">前缀</div>
                <div class="cell num">Keys</div>
                <div class="cell num">内存</div>
                <div class="cell bar-cell">占比</div>
                <div class="cell num">无 TTL</div>
                <div class="cell types">类型分布</div>
              </div>
              <PrefixTree showDetails={snapshot.mode === 'full'} node={report.tree} totalBytes={report.tree.bytes} depth={0} maxDepth={options.maxDepth} showRoot={true} />
            </div>
          {:else}
            <div class="empty-hint">该 DB 暂无前缀树结果。</div>
          {/if}

          <!-- 大 Key Top N -->
          <h3>大 Key Top {report.topKeys.length} <small>按内存降序；平局按原始 Key 字节升序；点击“定位”在 DB 标签页打开</small></h3>
          {#if report.topKeys.length === 0}
            <div class="empty-hint">没有可展示的大 Key（无匹配 Key 或内存不可用）。</div>
          {:else}
            <div class="scroll-box">
              <table class="tbl top-tbl">
                <thead><tr><th class="w-rank">#</th><th>Key</th><th class="w-70">类型</th><th class="w-100">内存</th><th class="w-70">TTL</th><th class="w-80">操作</th></tr></thead>
                <tbody>
                  {#each report.topKeys as k, i (k.keyB64 + '-' + i)}
                    <tr>
                      <td class="w-rank">{i + 1}</td>
                      <td class="mono break" title={k.key}>{k.key}</td>
                      <td class="mono">{snapshot.mode === 'full' ? k.keyType : '—'}</td>
                      <td class="num" title={`${k.bytes.toLocaleString()} 字节`}>{fmtBytes(k.bytes)}</td>
                      <td>{snapshot.mode !== 'full' ? '—' : k.noTtl ? '永久' : '有 TTL'}</td>
                      <td><button class="link-btn" disabled={locating || !rt?.epoch} on:click={() => locateKey(report.db, k.keyB64)}>定位</button></td>
                    </tr>
                  {/each}
                </tbody>
              </table>
            </div>
          {/if}

          <!-- 完整明细 -->
          <h3>完整明细 <small>本地临时索引分页，每页 200 行；筛选不改变上方原始合计</small></h3>
          {#if snapshot.mode !== 'full'}
            <div class="empty-hint">当前任务是“仅统计内存”模式，不建立全量明细索引。切换到“完整明细”并重新分析后可按内存排序、按类型/最小大小筛选、定位原 Key 并导出 CSV。</div>
          {:else if !report.indexAvailable}
            <div class="empty-hint">该 DB 没有可用的明细索引{report.errors.some((e) => e.includes('本地临时索引')) ? '（创建本地临时索引失败，可能磁盘空间不足）' : ''}。可检查磁盘后重新分析。</div>
          {:else}
            <div class="detail-tools">
              <label>排序
                <select value={sort} on:change={(e) => changeSort((e.currentTarget as HTMLSelectElement).value)}>
                  <option value="mem_desc">内存 降序</option>
                  <option value="mem_asc">内存 升序</option>
                  <option value="key_asc">Key 升序</option>
                </select>
              </label>
              <label>类型
                <select value={filterType} on:change={(e) => changeType((e.currentTarget as HTMLSelectElement).value)}>
                  <option value="all">全部</option>
                  <option value="string">string</option>
                  <option value="hash">hash</option>
                  <option value="list">list</option>
                  <option value="set">set</option>
                  <option value="zset">zset</option>
                  <option value="stream">stream</option>
                  <option value="array">array</option>
                  <option value="other">other</option>
                </select>
              </label>
              <label>最小内存（字节）
                <input class="mono size-input" bind:value={minBytesInput} placeholder="例如 1024" on:keydown={(e) => { if (e.key === 'Enter') applyFilters(); }} />
              </label>
              <button class="btn" on:click={applyFilters}>应用筛选</button>
              <span class="spacer"></span>
              <button class="btn primary" disabled={exporting || pageLoading} on:click={doExport}>{exporting ? '导出中…' : '导出 CSV'}</button>
            </div>
            {#if exportError}<div class="banner err"><Icons name="alert" size={13} /> 导出失败：{exportError}</div>{/if}
            {#if exportResult}
              {@const exp = exportResult}
              <div class="banner ok">
                <Icons name="check" size={13} /> 已导出 {exp.rows.toLocaleString()} 行 CSV（防公式注入；包含 key_b64 可逆原始 Key）：
                <span class="mono path">{exp.path}</span>
                <button class="link-btn" on:click={() => copyPath(exp.path)}>复制路径</button>
              </div>
            {/if}
            {#if pageError}
              <div class="banner err"><Icons name="alert" size={13} /> {pageError} <button class="link-btn" on:click={() => loadPage(true)}>重试</button></div>
            {/if}
            {#if page}
              <div class="page-info">
                筛选匹配 <b>{page.totalMatched.toLocaleString()}</b> 条 · 筛选合计内存 <b>{fmtBytes(page.totalBytes)}</b>
                <span class="muted">（原始合计：{counts.unique.toLocaleString()} keys / {fmtBytes(counts.bytes)}，筛选不改变原始合计）</span>
                <span class="spacer"></span>
                <button class="btn" disabled={pageIndex <= 0 || pageLoading} on:click={prevPage}>上一页</button>
                <span class="muted">第 {pageIndex + 1} 页</span>
                <button class="btn" disabled={!page.nextToken || pageLoading} on:click={nextPage}>{pageLoading ? '加载中…' : '下一页'}</button>
              </div>
              {#if page.rows.length === 0 && !pageLoading}
                <div class="empty-hint">当前筛选条件下没有记录。</div>
              {:else}
                <div class="scroll-box">
                  <table class="tbl detail-tbl">
                    <thead><tr><th>Key</th><th class="w-70">类型</th><th class="w-100">TTL</th><th class="w-90">逻辑大小</th><th class="w-110">内存</th><th class="w-70">操作</th></tr></thead>
                    <tbody>
                      {#each page.rows as row (row.keyB64)}
                        <tr class:loading={pageLoading}>
                          <td class="mono break" title={row.displayName}>{row.displayName}</td>
                          <td class="mono">{row.keyType}</td>
                          <td>{row.pttlMs === '永久' ? '永久' : row.pttlMs === '—' ? '—' : `< ${row.pttlMs} ms`}</td>
                          <td class="num">{row.logical === '—' ? '—' : `${row.logical} ${row.unit === 'bytes' ? 'B' : row.unit}`}</td>
                          <td class="num" title={`${row.memoryBytes} 字节`}>{!report.memoryComplete && row.memoryBytes === '0' ? '—' : fmtBytes(Number(row.memoryBytes))}</td>
                          <td><button class="link-btn" disabled={locating || !rt?.epoch} on:click={() => locateKey(report.db, row.keyB64)}>定位</button></td>
                        </tr>
                      {/each}
                    </tbody>
                  </table>
                </div>
              {/if}
            {:else if pageLoading}
              <div class="empty-hint"><span class="spin"><Icons name="refresh" size={12} /></span> 正在读取明细索引…</div>
            {:else}
              <div class="empty-hint">点击“应用筛选”或等待索引加载。</div>
            {/if}
          {/if}
        {/each}
      </section>
    {/if}
  {/if}
</div>

<style>
  .mem-page { flex: 1; overflow: auto; padding: 16px 20px 40px; background: var(--bg-panel); display: flex; flex-direction: column; gap: 12px; }
  .page-head { display: flex; align-items: flex-start; gap: 12px; }
  h1 { font-size: 17px; font-weight: 700; display: flex; align-items: center; gap: 7px; }
  .sub { font-size: 12px; color: var(--text-muted); margin-top: 3px; }
  .head-right { margin-left: auto; }
  .state-pill { display: inline-flex; align-items: center; gap: 5px; font-size: 11.5px; padding: 3px 8px; border-radius: 999px; background: var(--bg-active); color: var(--text-secondary); white-space: nowrap; }
  .state-pill .dot { width: 6px; height: 6px; border-radius: 50%; background: var(--text-faint); display: inline-block; }
  .state-pill.running { color: var(--accent-text); background: var(--accent-weak); }
  .state-pill.running .dot { background: var(--accent); animation: pulse 1.2s infinite; }
  .state-pill.completed { color: var(--success); background: var(--success-weak); }
  .state-pill.completed .dot { background: var(--success); }
  .state-pill.paused, .state-pill.partial, .state-pill.queued { color: var(--warning); background: var(--warning-weak); }
  .state-pill.paused .dot, .state-pill.partial .dot, .state-pill.queued .dot { background: var(--warning); }
  .state-pill.failed, .state-pill.cancelled { color: var(--error); background: var(--error-weak); }
  .state-pill.failed .dot, .state-pill.cancelled .dot { background: var(--error); }
  @keyframes pulse { 50% { opacity: 0.35; } }
  .panel { flex: none; border: 1px solid var(--border); border-radius: var(--radius-lg); background: var(--bg-raised); padding: 12px 14px; display: flex; flex-direction: column; gap: 10px; }
  .panel-title { display: flex; align-items: center; gap: 8px; font-size: 13px; flex-wrap: wrap; }
  .panel-title .spacer, .spacer { flex: 1; }
  .muted { color: var(--text-muted); font-size: 11.5px; }
  .policy-flags { display: flex; align-items: center; gap: 8px 18px; flex-wrap: wrap; }
  .opt-grid { display: grid; grid-template-columns: repeat(auto-fill, minmax(210px, 1fr)); gap: 8px 12px; }
  .opt { display: flex; flex-direction: column; gap: 4px; font-size: 11.5px; color: var(--text-secondary); }
  .opt input, .opt select { height: 28px; border: 1px solid var(--border); border-radius: var(--radius-sm); background: var(--bg-input); color: var(--text-primary); padding: 0 7px; font-size: 12px; outline: none; }
  .opt input:focus, .opt select:focus { border-color: var(--border-focus); }
  .opt input:disabled, .opt select:disabled { opacity: 0.65; }
  .opt.checks { justify-content: center; gap: 7px; }
  .chk { display: flex; align-items: center; gap: 5px; font-size: 12px; color: var(--text-secondary); cursor: pointer; }
  .db-pick { border-top: 1px dashed var(--border); padding-top: 9px; display: flex; flex-direction: column; gap: 7px; }
  .db-pick-head { display: flex; align-items: center; gap: 8px; font-size: 12px; flex-wrap: wrap; }
  .picked { font-family: var(--font-mono); font-size: 11.5px; color: var(--accent-text); }
  .db-chips { display: flex; flex-wrap: wrap; gap: 5px; max-height: 120px; overflow: auto; }
  .db-chip { display: inline-flex; align-items: center; gap: 4px; border: 1px solid var(--border); background: var(--bg-panel); color: var(--text-secondary); border-radius: 4px; font-size: 11.5px; padding: 2px 7px; cursor: pointer; font-family: var(--font-mono); }
  .db-chip:hover:not(:disabled) { border-color: var(--border-strong); }
  .db-chip.on { color: var(--accent-text); border-color: var(--border-accent); background: var(--accent-weak); }
  .db-chip:disabled { cursor: default; opacity: 0.7; }
  .box { width: 12px; height: 12px; border: 1px solid var(--border-strong); border-radius: 2px; display: inline-flex; align-items: center; justify-content: center; font-size: 9px; line-height: 1; }
  .box.on { background: var(--accent); border-color: var(--accent); color: #fff; }
  .cnt { color: var(--text-muted); font-size: 10px; }
  .ro-inline { font-size: 11px; color: var(--warning); display: flex; align-items: center; gap: 4px; }
  .actions { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
  .btn { display: inline-flex; align-items: center; gap: 4px; height: 28px; padding: 0 10px; border: 1px solid var(--border); border-radius: var(--radius-sm); background: var(--bg-panel); color: var(--text-primary); font-size: 12px; cursor: pointer; white-space: nowrap; }
  .btn:hover:not(:disabled) { background: var(--bg-hover); border-color: var(--border-strong); }
  .btn.primary { background: var(--accent); border-color: var(--accent); color: #fff; }
  .btn.primary:hover:not(:disabled) { background: var(--accent-hover); }
  .btn.danger { color: var(--error); }
  .btn:disabled { opacity: 0.55; cursor: default; }
  .warn-inline { font-size: 11.5px; color: var(--warning); }
  .banner { display: flex; align-items: center; gap: 6px; padding: 6px 9px; border-radius: var(--radius-sm); font-size: 12px; line-height: 1.5; flex-wrap: wrap; }
  .banner.err { color: var(--error); background: var(--error-weak); }
  .banner.warn { color: var(--warning); background: var(--warning-weak); }
  .banner.ok { color: var(--success); background: var(--success-weak); }
  .banner .path { color: var(--text-primary); word-break: break-all; }
  .gate { display: flex; flex-direction: column; align-items: center; gap: 8px; padding: 30px 20px; border: 1px solid var(--border); border-radius: var(--radius-xl); background: var(--bg-raised); max-width: 560px; align-self: center; margin-top: 24px; text-align: center; }
  .gate-icon { width: 44px; height: 44px; border-radius: 12px; background: var(--accent-weak); color: var(--accent); display: flex; align-items: center; justify-content: center; }
  .gate-url { font-family: var(--font-mono); font-size: 11.5px; color: var(--text-muted); word-break: break-all; }
  .gate-err { color: var(--error); background: var(--error-weak); padding: 5px 9px; border-radius: var(--radius-sm); font-size: 12px; display: flex; gap: 5px; align-items: center; }
  .prog-grid { display: grid; grid-template-columns: repeat(auto-fill, minmax(330px, 1fr)); gap: 10px; }
  .prog-card { border: 1px solid var(--border); border-radius: var(--radius-md); background: var(--bg-panel); padding: 9px 11px; display: flex; flex-direction: column; gap: 6px; }
  .prog-card.active { border-color: var(--border-accent); box-shadow: var(--shadow-sm); }
  .prog-head { display: flex; align-items: center; gap: 7px; font-size: 12.5px; }
  .prog-nums { display: grid; grid-template-columns: repeat(4, 1fr); gap: 5px 8px; font-size: 11px; }
  .prog-nums div { display: flex; flex-direction: column; gap: 1px; }
  .prog-nums span { color: var(--text-muted); }
  .prog-nums b { font-weight: 600; font-variant-numeric: tabular-nums; font-size: 12px; }
  .prog-bar { height: 5px; border-radius: 3px; background: var(--bg-active); overflow: hidden; }
  .prog-bar i { display: block; height: 100%; background: var(--accent); border-radius: 3px; transition: width 0.2s; }
  .completeness { display: flex; gap: 5px; flex-wrap: wrap; }
  .cflag { font-size: 10.5px; padding: 1px 5px; border-radius: 3px; }
  .cflag.ok { color: var(--success); background: var(--success-weak); }
  .cflag.bad { color: var(--warning); background: var(--warning-weak); }
  .prog-note { font-size: 11px; color: var(--text-secondary); display: flex; align-items: flex-start; gap: 4px; line-height: 1.45; }
  .prog-note.err { color: var(--error); }
  .empty-hint { font-size: 12px; color: var(--text-muted); padding: 8px 4px; line-height: 1.6; display: flex; align-items: center; gap: 6px; }
  .spin { display: inline-flex; animation: spin 0.9s linear infinite; }
  @keyframes spin { to { transform: rotate(360deg); } }
  .results .db-tabs { display: inline-flex; gap: 3px; flex-wrap: wrap; }
  .db-tabs button { border: 1px solid var(--border); background: var(--bg-panel); color: var(--text-secondary); border-radius: 4px; font-size: 11.5px; padding: 3px 8px; cursor: pointer; font-family: var(--font-mono); display: inline-flex; gap: 5px; align-items: center; }
  .db-tabs button.on { color: var(--accent-text); border-color: var(--border-accent); background: var(--accent-weak); }
  .tab-state { font-family: var(--font-sans); font-size: 10px; color: var(--text-muted); }
  .summary { display: grid; grid-template-columns: repeat(auto-fill, minmax(160px, 1fr)); gap: 8px; }
  .sum-card { border: 1px solid var(--border); border-radius: var(--radius-md); background: var(--bg-panel); padding: 8px 10px; display: flex; flex-direction: column; gap: 3px; }
  .sum-card span { font-size: 11px; color: var(--text-muted); }
  .sum-card b { font-size: 13px; font-weight: 650; font-variant-numeric: tabular-nums; }
  .sum-card small { font-weight: 400; color: var(--text-muted); font-size: 10.5px; }
  h3 { font-size: 12.5px; font-weight: 650; margin: 6px 0 0; display: flex; align-items: baseline; gap: 8px; flex-wrap: wrap; }
  h3 small { font-weight: 400; font-size: 11px; color: var(--text-muted); }
  .tree-table { border: 1px solid var(--border); border-radius: var(--radius-md); overflow: auto; max-height: 420px; background: var(--bg-panel); }
  .pt-head { display: grid; grid-template-columns: minmax(200px, 1fr) 70px 86px 130px 66px minmax(140px, 1.1fr); align-items: center; min-height: 26px; background: var(--bg-raised); border-bottom: 1px solid var(--border); font-size: 11px; color: var(--text-muted); font-weight: 600; position: sticky; top: 0; z-index: 2; }
  .pt-head .cell { padding: 3px 6px; }
  .cell-name { padding-left: 10px; }
  .cell.num { text-align: right; }
  .cell.bar-cell { text-align: center; }
  .scroll-box { border: 1px solid var(--border); border-radius: var(--radius-md); overflow: auto; max-height: 380px; background: var(--bg-panel); }
  .tbl { width: 100%; border-collapse: collapse; font-size: 12px; table-layout: fixed; }
  .tbl th { text-align: left; position: sticky; top: 0; background: var(--bg-raised); color: var(--text-muted); font-weight: 600; font-size: 11px; padding: 5px 7px; border-bottom: 1px solid var(--border); z-index: 1; }
  .tbl td { padding: 5px 7px; border-bottom: 1px solid var(--border); vertical-align: top; }
  .tbl tbody tr:hover td { background: var(--bg-hover); }
  .tbl tr.loading td { opacity: 0.55; }
  .tbl .mono { font-family: var(--font-mono); font-size: 11.5px; }
  .tbl .num { text-align: right; font-variant-numeric: tabular-nums; }
  .tbl .break { word-break: break-all; white-space: normal; }
  .w-rank { width: 44px; }
  .w-70 { width: 76px; }
  .w-80 { width: 86px; }
  .w-90 { width: 96px; }
  .w-100 { width: 104px; }
  .w-110 { width: 112px; }
  .link-btn { border: none; background: transparent; color: var(--accent-text); font-size: 11.5px; cursor: pointer; padding: 1px 4px; border-radius: 3px; }
  .link-btn:hover:not(:disabled) { background: var(--accent-weak); }
  .link-btn:disabled { opacity: 0.45; cursor: default; }
  .detail-tools { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; font-size: 11.5px; color: var(--text-secondary); }
  .detail-tools label { display: inline-flex; align-items: center; gap: 4px; }
  .detail-tools select, .detail-tools input { height: 27px; border: 1px solid var(--border); border-radius: var(--radius-sm); background: var(--bg-input); color: var(--text-primary); padding: 0 6px; font-size: 12px; outline: none; }
  .size-input { width: 110px; }
  .page-info { display: flex; align-items: center; gap: 8px; font-size: 12px; flex-wrap: wrap; }
  .page-info b { font-variant-numeric: tabular-nums; }
</style>
