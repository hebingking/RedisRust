#!/usr/bin/env node
// RedisRust 性能基准：通过 CDP 驱动真实发布版界面/前端存储调用后端命令，仅连接本机临时 Redis。
// 用法：REDISRUST_PERF_PORT=6399 node scripts/perf-bench.mjs <scale> [pattern] [mode]
// 先生成数据：node scripts/seed-demo.mjs --port 6399 --mode perf --db 0 --scale <scale>
// 依赖正在运行并开启 --remote-debugging-port=9333 的 RedisRust 窗口（不依赖本脚本注入测试桥）。
import { chromium } from 'playwright-core';
import { execFileSync } from 'node:child_process';
import { existsSync } from 'node:fs';

const scale = Number(process.argv[2] || '10000');
const mode = process.argv[4] || 'full';
const port = Number(process.env.REDISRUST_PERF_PORT || '6399');
const cli = 'D:/pojo/redisRust/tools/redis/Redis-8.12.2-Windows-x64-msys2/redis-cli.exe';
if (!existsSync(cli)) throw new Error('找不到 redis-cli');
const redis = (...args) => execFileSync(cli, ['-h', '127.0.0.1', '-p', String(port), ...args], { encoding: 'utf8' }).trim();

// 生成数据（直接调用本机种子脚本，仅作用于隔离实例）
execFileSync(process.execPath, ['scripts/seed-demo.mjs', '--port', String(port), '--mode', 'perf', '--db', '0', '--scale', String(scale), '--prefix', 'perf'], { stdio: ['ignore', 'ignore', 'inherit'] });

const browser = await chromium.connectOverCDP('http://127.0.0.1:9333');
const context = browser.contexts()[0];
const page = context.pages().find((p) => p.url().includes('tauri.localhost')) || context.pages()[0];
const errors = [];
page.on('pageerror', (e) => errors.push(e.message));

// 通过真实应用前端 bundle 的 Tauri API 调用后端（与界面完全同一 IPC 路径）
const result = await page.evaluate(async ({ port, mode, scale }) => {
  const inv = window.__TAURI_INTERNALS__?.invoke;
  if (!inv) return { error: 'no __TAURI_INTERNALS__.invoke' };
  const call = (cmd, args) => inv(cmd, args);
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const id = 'perf-' + Date.now();
  const tConnect = performance.now();
  await call('connect_redis', { id, name: id, url: `redis://127.0.0.1:${port}`, options: {} });
  const epoch = await call('connection_epoch', { connectionId: id });
  const connectMs = performance.now() - tConnect;
  const scope = { connectionId: id, connectionEpoch: epoch, db: 0 };
  const out = { id, epoch, scale, mode, connectMs };

  // 1) 浏览首屏 & 元数据批查（200 keys）
  let t = performance.now();
  const first = await call('browse_keys', { scope, pattern: 'perf:*', exact: false, cursor: '0', count: 200 });
  out.browseFirst200Ms = performance.now() - t;
  out.browseReturned = first.keys.length;
  out.dbsize = await call('execute_command_scoped', { scope, command: 'DBSIZE' }).then((s) => Number((String(s).match(/\d+/) || ['0'])[0]));
  const b64keys = first.keys.map((k) => k.keyB64);
  t = performance.now();
  const metas = await call('get_key_meta_batch', { scope, keysB64: b64keys, samples: 5 });
  out.meta200Ms = performance.now() - t;
  out.metaStates = [...new Set(metas.map((m) => `${m.memoryBytes.state}/${m.logical.state}`))];

  // 2) 业务请求延迟采样（分析前基线，GET 简单命令）
  const readStats = async () => {
    const info = await call('execute_command_scoped', { scope, command: 'INFO stats' });
    const cpu = await call('execute_command_scoped', { scope, command: 'INFO cpu' });
    const pick = (txt, k) => Number((String(txt).match(new RegExp(`^${k}:([0-9.]+)`, 'm')) || [])[1] || 0);
    return {
      commands: pick(info, 'total_commands_processed'),
      hits: pick(info, 'keyspace_hits'),
      misses: pick(info, 'keyspace_misses'),
      cpuSys: pick(cpu, 'used_cpu_sys'),
      cpuUser: pick(cpu, 'used_cpu_user'),
    };
  };
  const statsBefore = await readStats();
  const latency = async (n) => {
    const xs = [];
    for (let i = 0; i < n; i += 1) {
      const s = performance.now();
      await call('execute_command_scoped', { scope, command: `GET perf:k:${(i * 97) % scale}` });
      xs.push(performance.now() - s);
    }
    xs.sort((a, b) => a - b);
    return { p50: xs[Math.floor(n * 0.5)], p99: xs[Math.floor(n * 0.99)] };
  };
  out.getLatencyBefore = await latency(30);

  // 3) 内存分析（完整模式，redb 索引）：事件耗时、首批进度、完成吞吐、取消响应
  let firstProgressAt = null;
  const t0 = performance.now();
  const unlisten = await window.__TAURI_INTERNALS__.invoke('plugin:event|listen', {
    event: 'analysis-progress', target: { kind: 'Any' }, handler: window.__TAURI_INTERNALS__.transformCallback((ev) => {
      if (firstProgressAt === null && ev.payload && ev.payload.scanned > 0) firstProgressAt = performance.now() - t0;
      window.__lastProgress = ev.payload;
    }),
  });
  const jobId = await call('start_analysis', {
    request: {
      connectionId: id, connectionEpoch: epoch, dbs: [0], mode, pattern: 'perf:*',
      commandsPerSecond: 100000, topN: 100, samples: 5, delimiter: ':', maxDepth: 3,
      groupIds: true, persistIndex: true,
    },
  });
  // 强制限速为 100000 仅用于基准吞吐（默认 2000 下耗时会按比例放大）
  let snap;
  for (;;) {
    await sleep(120);
    snap = await call('get_analysis', { jobId });
    if (['completed', 'partial', 'failed', 'cancelled', 'paused'].includes(snap.state)) break;
    if (performance.now() - t0 > 900000) break;
  }
  out.analysisMs = performance.now() - t0;
  const statsAfter = await readStats();
  out.analysisCommands = statsAfter.commands - statsBefore.commands;
  out.analysisCommandsPerKey = out.analysisCommands / scale;
  out.analysisRedisCpuSeconds = (statsAfter.cpuSys - statsBefore.cpuSys) + (statsAfter.cpuUser - statsBefore.cpuUser);
  out.analysisRedisCpuMsPerKey = (out.analysisRedisCpuSeconds * 1000) / scale;
  out.firstProgressMs = firstProgressAt;
  out.jobState = snap.state;
  out.jobError = snap.error;
  const rep = snap.dbs?.[0];
  out.report = rep ? {
    state: rep.state, scanned: rep.scanned, unique: rep.unique, measured: rep.measured,
    failed: rep.failed, vanished: rep.vanished, bytes: rep.bytes, elapsedMs: rep.elapsedMs,
    rate: rep.rate, memoryComplete: rep.memoryComplete, countComplete: rep.countComplete,
    detailComplete: rep.detailComplete, indexAvailable: rep.indexAvailable, errors: rep.errors?.slice(0, 3),
  } : null;
  out.jobEvents = window.__lastProgress ? { scanned: window.__lastProgress.scanned, done: window.__lastProgress.done } : null;

  // 4) 完整明细分页查询耗时（200 行）
  t = performance.now();
  const page1 = await call('analysis_page', { jobId, db: 0, sort: 'mem_desc', pageSize: 200 });
  out.page200Ms = performance.now() - t;
  out.pageRows = page1.rows?.length;
  out.pageTotalMatched = page1.totalMatched;
  t = performance.now();
  const page2 = await call('analysis_page', { jobId, db: 0, sort: 'mem_desc', pageSize: 200, pageToken: page1.nextToken });
  out.pageNext200Ms = performance.now() - t;
  out.page2Rows = page2.rows?.length;

  // 5) 分析后业务延迟与 Redis CPU/内存采样
  out.getLatencyAfter = await latency(30);
  out.redisInfo = await call('execute_command_scoped', { scope, command: 'INFO memory' }).then((s) => {
    const pick = (k) => Number((s.match(new RegExp(`^${k}:(\\d+)`, 'm')) || [])[1] || 0);
    return { usedMemory: pick('used_memory'), usedMemoryRss: pick('used_memory_rss'), peak: pick('used_memory_peak') };
  });
  out.redisStats = await call('execute_command_scoped', { scope, command: 'INFO stats' }).then((s) => {
    const pick = (k) => Number((s.match(new RegExp(`^${k}:(\\d+)`, 'm')) || [])[1] || 0);
    return { totalCommands: pick('total_commands_processed'), keyspaceHits: pick('keyspace_hits'), keyspaceMisses: pick('keyspace_misses') };
  });

  // 6) 取消响应测试（重新启动小规模慢速任务，测 cancel -> done 事件延迟）
  t = performance.now();
  const job2 = await call('start_analysis', {
    request: {
      connectionId: id, connectionEpoch: epoch, dbs: [0], mode: 'memory', pattern: 'perf:*',
      commandsPerSecond: 400, topN: 10, samples: 1, delimiter: ':', maxDepth: 3, groupIds: true, persistIndex: false,
    },
  });
  await sleep(400);
  const tc = performance.now();
  await call('control_analysis', { jobId: job2, action: 'cancel' });
  let s2;
  for (;;) {
    await sleep(40);
    s2 = await call('get_analysis', { jobId: job2 });
    if (['cancelled', 'completed', 'failed', 'paused'].includes(s2.state)) break;
    if (performance.now() - tc > 30000) break;
  }
  out.cancelMs = performance.now() - tc;
  out.cancelState = s2.state;
  out.cancelPreservedScanned = s2.dbs?.[0]?.scanned ?? null;
  await call('release_analysis', { jobId: job2 });
  await call('release_analysis', { jobId });
  await call('disconnect_redis', { id });
  return out;
}, { port, mode, scale });

console.log(JSON.stringify({ ...result, pageErrors: errors.slice(0, 3) }, null, 2));
await browser.close();
