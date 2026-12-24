<script lang="ts">
  import { onMount, onDestroy, tick } from 'svelte';
  import Icons from '$lib/components/Icons.svelte';
  import { savedConnections, tauriInvoke } from '$lib/stores/redis';
  import { connRuntime, ensureConnected, type WsTab } from '$lib/stores/workspace';
  import { notifyError } from '$lib/stores/toast';
  import type { Scope } from '$lib/types';

  export let tab: WsTab;

  let connId = tab.connectionId || '';
  let db = tab.db ?? 0;
  $: conn = $savedConnections.find((c) => c.id === connId);
  $: rt = $connRuntime[connId];
  $: readOnly = !!conn?.readOnly;
  $: dbOptions = buildDbOptions($connRuntime[connId]);

  interface OutLine {
    id: number;
    cmd?: string;
    text: string;
    error?: boolean;
    durationMs?: number;
  }

  let scope: Scope | null = null;
  let currentDb = db;
  let lines: OutLine[] = [];
  let input = '';
  let history: string[] = [];
  let histIdx = -1;
  let running = false;
  let connecting = false;
  let connectError = '';
  let lineSeq = 0;
  let connectingNow = false;
  let outputEl: HTMLDivElement;
  let inputEl: HTMLInputElement;

  function buildDbOptions(r: typeof rt): number[] {
    const set = new Set<number>([0, currentDb]);
    if (r?.dbs && !r.dbs.cluster) {
      for (const d of r.dbs.discovered) set.add(d.db);
      if (r.dbs.configured) for (let i = 0; i < Math.min(r.dbs.configured, 64); i += 1) set.add(i);
    }
    return [...set].sort((a, b) => a - b);
  }

  onMount(async () => {
    window.addEventListener('ws-focus-content-search', focusInput);
    window.addEventListener('ws-refresh', () => void connectIfNeeded(true));
    await connectIfNeeded(false);
  });
  onDestroy(() => {
    window.removeEventListener('ws-focus-content-search', focusInput);
    window.removeEventListener('ws-refresh', onRefresh);
  });
  function onRefresh() {
    void connectIfNeeded(true);
  }

  function focusInput() {
    void tick().then(() => inputEl?.focus());
  }

  async function connectIfNeeded(force: boolean) {
    if (!conn || connectingNow) return;
    const existing = $connRuntime[connId]?.epoch;
    if (existing && scope && !force) return;
    connectingNow = true;
    connecting = true;
    connectError = '';
    try {
      const epoch = await ensureConnected(conn);
      scope = { connectionId: connId, connectionEpoch: epoch, db: currentDb };
    } catch (e) {
      connectError = e instanceof Error ? e.message : String(e);
    } finally {
      connectingNow = false;
      connecting = false;
    }
  }

  async function switchDb() {
    if (!conn) return;
    try {
      const epoch = await ensureConnected(conn);
      scope = { connectionId: connId, connectionEpoch: epoch, db: currentDb };
      lines = [
        ...lines,
        { id: ++lineSeq, text: `— 已切换到 DB${currentDb}（只影响本终端标签页） —` },
      ];
    } catch (e) {
      notifyError(e);
    }
  }

  function push(l: Omit<OutLine, 'id'>) {
    lines = [...lines, { ...l, id: ++lineSeq }];
    void tick().then(() => {
      if (outputEl) outputEl.scrollTop = outputEl.scrollHeight;
    });
  }

  async function execute() {
    const cmd = input.trim();
    if (!cmd || running) return;
    if (!scope) {
      await connectIfNeeded(true);
      if (!scope) return;
    }
    input = '';
    histIdx = -1;
    if (history[history.length - 1] !== cmd) history = [...history, cmd];
    running = true;
    push({ cmd, text: '' });
    const started = performance.now();
    try {
      const out = await tauriInvoke<string>('execute_command_scoped', { scope, command: cmd });
      const ms = Math.round(performance.now() - started);
      // 更新上一条空输出
      lines = lines.map((l, i) => (i === lines.length - 1 ? { ...l, text: out, durationMs: ms } : l));
      void tick().then(() => {
        if (outputEl) outputEl.scrollTop = outputEl.scrollHeight;
      });
    } catch (e) {
      const msg = e instanceof Error ? e.message : String(e);
      lines = lines.map((l, i) => (i === lines.length - 1 ? { ...l, text: msg, error: true, durationMs: Math.round(performance.now() - started) } : l));
    } finally {
      running = false;
      void tick().then(() => inputEl?.focus());
    }
  }

  function onKeydown(e: KeyboardEvent) {
    if (e.key === 'Enter') {
      if (e.isComposing || e.keyCode === 229) return;
      e.preventDefault();
      void execute();
    } else if (e.key === 'ArrowUp') {
      if (history.length === 0) return;
      e.preventDefault();
      histIdx = histIdx < 0 ? history.length - 1 : Math.max(0, histIdx - 1);
      input = history[histIdx] || '';
    } else if (e.key === 'ArrowDown') {
      if (histIdx < 0) return;
      e.preventDefault();
      histIdx += 1;
      if (histIdx >= history.length) {
        histIdx = -1;
        input = '';
      } else input = history[histIdx] || '';
    }
  }

  function clear() {
    lines = [];
  }

  function copyAll() {
    const text = lines
      .map((l) => (l.cmd ? `DB${currentDb}> ${l.cmd}\n${l.text}` : l.text))
      .join('\n');
    void navigator.clipboard.writeText(text).then(
      () => push({ text: '— 已复制全部终端输出 —' }),
      () => push({ text: '— 复制失败 —', error: true })
    );
  }
</script>

<div class="console-page">
  <div class="head">
    <b><Icons name="terminal" size={14} /> 命令终端</b>
    <span class="conn-name">{conn?.name || connId}</span>
    <label class="db-sel">DB
      <select bind:value={currentDb} on:change={switchDb} disabled={!scope}>
        {#each dbOptions as d (d)}<option value={d}>DB{d}</option>{/each}
      </select>
    </label>
    {#if readOnly}<span class="ro"><Icons name="lock" size={11} /> 只读（写命令会被后端拒绝）</span>{/if}
    <span class="scope mono">代次 #{scope?.connectionEpoch || '—'}</span>
    <span class="spacer"></span>
    <button class="btn" on:click={copyAll} disabled={lines.length === 0}><Icons name="copy" size={12} /> 复制输出</button>
    <button class="btn" on:click={clear} disabled={lines.length === 0}><Icons name="eraser" size={12} /> 清空</button>
  </div>

  {#if !scope}
    <div class="gate">
      {#if connecting}
        <span class="spin"><Icons name="refresh" size={16} /></span> 正在连接 {conn?.name || connId}…
      {:else}
        <Icons name="terminal" size={20} />
        <b>终端尚未连接</b>
        {#if connectError}<div class="err">{connectError}</div>{/if}
        {#if conn}<button class="btn primary" on:click={() => connectIfNeeded(true)}>连接</button>{/if}
      {/if}
    </div>
  {:else}
    <div class="output mono" bind:this={outputEl}>
      {#if lines.length === 0}
        <div class="welcome">
          <p>当前终端绑定作用域：<b>{conn?.name || connId} · DB{currentDb}</b> · 代次 #{scope.connectionEpoch}</p>
          <p>输入 Redis 命令后回车执行（支持引号与 \n \t \" \xHH 转义）；↑ ↓ 浏览历史；切换 DB 仅影响本终端标签页。</p>
          <div class="examples">
            {#each ['PING', 'DBSIZE', 'INFO server', 'SCAN 0 COUNT 10', 'TYPE user:1'] as ex}
              <button on:click={() => { input = ex; void tick().then(() => inputEl?.focus()); }}>{ex}</button>
            {/each}
          </div>
        </div>
      {/if}
      {#each lines as l (l.id)}
        <div class="entry">
          {#if l.cmd}
            <div class="cmdline"><span class="prompt">DB{currentDb}&gt;</span> <span class="cmd">{l.cmd}</span>{#if l.durationMs !== undefined}<span class="dur">{l.durationMs} ms</span>{/if}</div>
          {/if}
          {#if l.text}<pre class="out" class:error={l.error}>{l.text}</pre>{:else if l.cmd && running}<div class="pending">执行中…</div>{/if}
        </div>
      {/each}
    </div>
    <div class="input-row">
      <span class="prompt mono">DB{currentDb}&gt;</span>
      <input
        bind:this={inputEl}
        class="mono"
        bind:value={input}
        placeholder="输入 Redis 命令，回车执行（Ctrl+F 聚焦）"
        disabled={running}
        on:keydown={onKeydown}
      />
      <button class="btn primary" disabled={running || !input.trim()} on:click={execute}>{running ? '执行中…' : '执行'}</button>
    </div>
  {/if}
</div>

<style>
  .console-page { flex: 1; display: flex; flex-direction: column; min-height: 0; background: var(--bg-panel); }
  .head { display: flex; align-items: center; gap: 9px; padding: 7px 12px; border-bottom: 1px solid var(--border); font-size: 12.5px; flex-wrap: wrap; }
  .head b { display: inline-flex; align-items: center; gap: 5px; }
  .conn-name { color: var(--text-secondary); }
  .db-sel { display: inline-flex; align-items: center; gap: 4px; color: var(--text-muted); font-size: 11.5px; }
  .db-sel select { height: 26px; border: 1px solid var(--border); border-radius: var(--radius-sm); background: var(--bg-input); color: var(--text-primary); font-size: 12px; padding: 0 4px; outline: none; }
  .ro { display: inline-flex; align-items: center; gap: 3px; color: var(--warning); font-size: 11px; background: var(--warning-weak); padding: 1px 6px; border-radius: 3px; }
  .scope { font-size: 11px; color: var(--text-muted); }
  .spacer { flex: 1; }
  .mono { font-family: var(--font-mono); }
  .btn { display: inline-flex; align-items: center; gap: 4px; height: 27px; padding: 0 9px; border: 1px solid var(--border); border-radius: var(--radius-sm); background: var(--bg-panel); color: var(--text-primary); font-size: 12px; cursor: pointer; }
  .btn:hover:not(:disabled) { background: var(--bg-hover); }
  .btn.primary { background: var(--accent); border-color: var(--accent); color: #fff; }
  .btn:disabled { opacity: 0.55; cursor: default; }
  .gate { flex: 1; display: flex; flex-direction: column; align-items: center; justify-content: center; gap: 9px; color: var(--text-secondary); font-size: 12.5px; }
  .gate .err { color: var(--error); }
  .spin { display: inline-flex; animation: spin 1s linear infinite; }
  @keyframes spin { to { transform: rotate(360deg); } }
  .output { flex: 1; overflow: auto; padding: 10px 12px; font-size: 12px; line-height: 1.55; min-height: 0; }
  .welcome { color: var(--text-secondary); font-family: var(--font-sans); font-size: 12.5px; line-height: 1.8; border: 1px dashed var(--border); border-radius: var(--radius-md); padding: 12px 14px; background: var(--bg-raised); margin-bottom: 8px; }
  .welcome b { color: var(--text-primary); }
  .examples { display: flex; flex-wrap: wrap; gap: 5px; margin-top: 6px; }
  .examples button { font-family: var(--font-mono); font-size: 11px; border: 1px solid var(--border); background: var(--bg-panel); color: var(--accent-text); border-radius: 3px; padding: 2px 7px; cursor: pointer; }
  .examples button:hover { background: var(--accent-weak); }
  .entry { margin-bottom: 6px; }
  .cmdline { display: flex; align-items: baseline; gap: 6px; }
  .prompt { color: var(--accent); font-weight: 700; }
  .cmd { color: var(--text-primary); word-break: break-all; }
  .dur { color: var(--text-faint); font-size: 10.5px; margin-left: 6px; }
  .out { margin: 2px 0 0 0; padding: 0; white-space: pre-wrap; word-break: break-all; color: var(--text-secondary); font-family: var(--font-mono); font-size: 12px; }
  .out.error { color: var(--error); }
  .pending { color: var(--text-muted); font-size: 11.5px; }
  .input-row { display: flex; align-items: center; gap: 7px; padding: 7px 12px; border-top: 1px solid var(--border); background: var(--bg-raised); flex-shrink: 0; }
  .input-row input { flex: 1; height: 30px; border: 1px solid var(--border); border-radius: var(--radius-sm); background: var(--bg-input); color: var(--text-primary); padding: 0 9px; font-size: 12.5px; outline: none; }
  .input-row input:focus { border-color: var(--border-focus); }
</style>
