<script lang="ts">
  import Icons from '$lib/components/Icons.svelte';
  import { savedConnections } from '$lib/stores/redis';
  import { connRuntime, ensureConnected, openTab } from '$lib/stores/workspace';
  import { notifyError } from '$lib/stores/toast';
  import type { SavedConnection } from '$lib/types';

  export let onNewConnection: () => void = () => {};

  let connectingId: string | null = null;

  $: recent = [...$savedConnections].sort((a, b) => (b.lastUsedAt || 0) - (a.lastUsedAt || 0)).slice(0, 6);
  $: connected = Object.values($connRuntime).filter((r) => r.epoch);

  async function connectAndOpen(conn: SavedConnection, target: 'db' | 'memory' | 'slowlog' | 'console' = 'db') {
    connectingId = conn.id;
    try {
      await ensureConnected(conn);
      if (target === 'db') openTab('db', conn.id, conn.db ?? 0, `${conn.name} · DB${conn.db ?? 0}`);
      else openTab(target, conn.id, conn.db ?? 0);
    } catch (e) {
      notifyError(e);
    } finally {
      connectingId = null;
    }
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

  function fmtUptime(s: number): string {
    if (!s) return '—';
    const d = Math.floor(s / 86400);
    const h = Math.floor((s % 86400) / 3600);
    const m = Math.floor((s % 3600) / 60);
    return d > 0 ? `${d}天 ${h}小时` : h > 0 ? `${h}小时 ${m}分` : `${m}分`;
  }
</script>

<div class="home">
  <div class="hero">
    <div class="hero-mark"><Icons name="database" size={26} /></div>
    <div>
      <h1>Redis<span>Rust</span></h1>
      <p>多 DB 工作区 · 二进制安全浏览 · 三模式内容搜索 · 可控内存分析</p>
    </div>
    <div class="hero-actions">
      <button class="btn primary" on:click={onNewConnection}><Icons name="plus" size={13} /> 新建连接</button>
    </div>
  </div>

  {#if connected.length > 0}
    <section>
      <h2>已连接实例</h2>
      <div class="cards">
        {#each connected as rt (rt.connectionId)}
          {@const conn = $savedConnections.find((c) => c.id === rt.connectionId)}
          {#if rt.overview}
            <div class="card inst">
              <div class="inst-head">
                <b>{conn?.name || rt.connectionId}</b>
                {#if conn?.readOnly}<span class="tag ro">只读</span>{/if}
                <span class="tag">{rt.overview.mode === 'cluster' ? 'Cluster' : rt.overview.mode === 'sentinel' ? 'Sentinel' : '单机'}</span>
              </div>
              <div class="ov-grid">
                <div><span>版本</span><b>{rt.overview.version}</b></div>
                <div><span>角色</span><b>{rt.overview.role}</b></div>
                <div><span>Key 总数</span><b>{rt.overview.dbSize.toLocaleString()}</b></div>
                <div><span>已用内存</span><b>{fmtBytes(rt.overview.usedMemory)}</b></div>
                <div><span>RSS 内存</span><b>{fmtBytes(rt.overview.usedMemoryRss)}</b></div>
                <div><span>连接客户端</span><b>{rt.overview.connectedClients}</b></div>
                <div><span>运行时长</span><b>{fmtUptime(rt.overview.uptimeSeconds)}</b></div>
                <div><span>节点数</span><b>{rt.overview.nodes}</b></div>
              </div>
              {#if rt.dbs}
                <div class="inst-dbs">
                  {#if rt.dbs.cluster}
                    <span class="dbchip">DB0 · Cluster</span>
                  {:else if rt.dbs.discovered.length === 0}
                    <span class="dbchip muted">所有 DB 为空</span>
                  {:else}
                    {#each rt.dbs.discovered.slice(0, 16) as d (d.db)}
                      <span class="dbchip">DB{d.db} · {d.keys.toLocaleString()}</span>
                    {/each}
                  {/if}
                  <span class="dbmeta">{rt.dbs.databasesKnown ? `已配置 ${rt.dbs.configured} 个 DB` : 'DB 上限未知（无 CONFIG 权限）'}</span>
                </div>
              {/if}
              <div class="inst-actions">
                {#if conn}
                  <button class="btn" on:click={() => connectAndOpen(conn, 'db')}><Icons name="database" size={12} /> 打开 DB{conn.db ?? 0}</button>
                {/if}
                {#if conn}
                  <button class="btn" on:click={() => connectAndOpen(conn, 'memory')}><Icons name="bars" size={12} /> 内存分析</button>
                  <button class="btn" on:click={() => connectAndOpen(conn, 'slowlog')}><Icons name="clock" size={12} /> 慢日志</button>
                  <button class="btn" on:click={() => connectAndOpen(conn, 'console')}><Icons name="terminal" size={12} /> 终端</button>
                {/if}
              </div>
            </div>
          {/if}
        {/each}
      </div>
    </section>
  {/if}

  <section>
    <h2>最近连接</h2>
    {#if recent.length === 0}
      <div class="blank">
        <Icons name="plug" size={20} />
        <p>还没有保存的连接。点击“新建连接”添加第一个 Redis 实例（支持单机、Sentinel、Cluster、TLS 与 SSH 隧道）。</p>
        <button class="btn primary" on:click={onNewConnection}><Icons name="plus" size={13} /> 新建连接</button>
      </div>
    {:else}
      <div class="cards">
        {#each recent as conn (conn.id)}
          {@const rt = $connRuntime[conn.id]}
          <div class="card conn-card">
            <div class="cc-head">
              <span class="dot" style={conn.color && conn.color !== 'none' ? `background: var(--tag-${conn.color})` : ''}></span>
              <b>{conn.name}</b>
              {#if conn.envTag && conn.envTag !== 'none'}<span class="tag env-{conn.envTag}">{conn.envTag === 'prod' ? '生产' : conn.envTag === 'test' ? '测试' : '开发'}</span>{/if}
              {#if conn.readOnly}<span class="tag ro">只读</span>{/if}
              {#if rt?.epoch}<span class="tag ok">已连接</span>{/if}
            </div>
            <div class="cc-url">{conn.url}</div>
            <div class="cc-foot">
              <span class="muted">{conn.group || '默认分组'} · DB{conn.db ?? 0}</span>
              <button class="btn primary" disabled={connectingId === conn.id} on:click={() => connectAndOpen(conn, 'db')}>
                {connectingId === conn.id ? '连接中…' : rt?.epoch ? '打开工作区' : '连接'}
              </button>
            </div>
          </div>
        {/each}
      </div>
    {/if}
  </section>

  <section class="tips">
    <h2>快速开始</h2>
    <ul>
      <li>左侧连接树展开实例后点击 <b>DB 标签</b> 即可浏览该 DB；每次请求都绑定 <b>连接 + 代次 + DB</b>，切换连接不会串库。</li>
      <li>Key 支持包含 / 前缀 / 精确 / Glob 搜索与类型筛选；同一个目录下允许目录与同名 Key 共存。</li>
      <li>打开容器类型（Hash / List / Set / ZSet / Stream / Array）详情后，可按文本、正则或 JSON 三种模式搜索内容，可随时停止。</li>
      <li>内存分析支持一次选择多个 DB、限速、暂停 / 继续 / 取消；完整明细可排序、筛选并导出 CSV。</li>
    </ul>
  </section>
</div>

<style>
  .home { flex: 1; overflow: auto; padding: 28px 32px 40px; background: var(--bg-panel); }
  .hero { display: flex; align-items: center; gap: 16px; padding-bottom: 22px; border-bottom: 1px solid var(--border); margin-bottom: 22px; }
  .hero-mark { width: 54px; height: 54px; border-radius: 14px; display: flex; align-items: center; justify-content: center; background: var(--accent-weak); color: var(--accent); }
  h1 { font-size: 24px; font-weight: 750; letter-spacing: -0.2px; }
  h1 span { color: var(--accent); }
  .hero p { color: var(--text-secondary); font-size: 13px; margin-top: 3px; }
  .hero-actions { margin-left: auto; }
  h2 { font-size: 13px; color: var(--text-secondary); font-weight: 600; margin-bottom: 10px; }
  section { margin-bottom: 24px; }
  .cards { display: grid; grid-template-columns: repeat(auto-fill, minmax(300px, 1fr)); gap: 12px; }
  .card { background: var(--bg-raised); border: 1px solid var(--border); border-radius: var(--radius-lg); padding: 14px; }
  .inst-head { display: flex; align-items: center; gap: 7px; margin-bottom: 10px; font-size: 13px; }
  .tag { font-size: 10.5px; padding: 1px 6px; border-radius: 3px; background: var(--bg-active); color: var(--text-secondary); }
  .tag.ro { color: var(--warning); background: var(--warning-weak); }
  .tag.ok { color: var(--success); background: var(--success-weak); }
  .tag.env-prod { color: var(--error); background: var(--error-weak); }
  .tag.env-test { color: var(--warning); background: var(--warning-weak); }
  .tag.env-dev { color: var(--accent-text); background: var(--accent-weak); }
  .ov-grid { display: grid; grid-template-columns: 1fr 1fr; gap: 6px 14px; font-size: 12px; }
  .ov-grid div { display: flex; justify-content: space-between; gap: 8px; border-bottom: 1px dashed var(--border); padding-bottom: 4px; }
  .ov-grid span { color: var(--text-muted); }
  .ov-grid b { font-weight: 600; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .inst-dbs { display: flex; flex-wrap: wrap; gap: 5px; align-items: center; margin-top: 10px; }
  .dbchip { font-size: 11px; padding: 2px 6px; border-radius: 3px; background: var(--bg-panel); border: 1px solid var(--border); color: var(--text-secondary); font-family: var(--font-mono); }
  .dbchip.muted { font-family: inherit; color: var(--text-faint); }
  .dbmeta { font-size: 11px; color: var(--text-muted); margin-left: 4px; }
  .inst-actions { display: flex; flex-wrap: wrap; gap: 6px; margin-top: 12px; }
  .blank { display: flex; flex-direction: column; align-items: center; gap: 10px; text-align: center; color: var(--text-muted); padding: 28px 16px; border: 1px dashed var(--border-strong); border-radius: var(--radius-lg); font-size: 12.5px; }
  .blank p { max-width: 460px; line-height: 1.6; }
  .conn-card { display: flex; flex-direction: column; gap: 7px; }
  .cc-head { display: flex; align-items: center; gap: 6px; font-size: 13px; }
  .dot { width: 8px; height: 8px; border-radius: 50%; background: var(--text-faint); display: inline-block; flex-shrink: 0; }
  .cc-url { font-family: var(--font-mono); font-size: 11.5px; color: var(--text-secondary); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .cc-foot { display: flex; align-items: center; justify-content: space-between; margin-top: 4px; }
  .muted { color: var(--text-muted); font-size: 11.5px; }
  .btn { display: inline-flex; align-items: center; gap: 5px; height: 28px; padding: 0 11px; border: 1px solid var(--border); border-radius: var(--radius-sm); background: var(--bg-panel); color: var(--text-primary); font-size: 12px; cursor: pointer; }
  .btn:hover { background: var(--bg-hover); }
  .btn.primary { background: var(--accent); border-color: var(--accent); color: #fff; }
  .btn.primary:hover { background: var(--accent-hover); }
  .btn:disabled { opacity: 0.6; cursor: default; }
  .tips ul { margin: 0; padding-left: 18px; color: var(--text-secondary); font-size: 12.5px; line-height: 1.9; }
  .tips b { color: var(--text-primary); font-weight: 600; }
</style>
