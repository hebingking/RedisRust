#!/usr/bin/env node
// RedisRust 确定性种子数据脚本（仅连接 127.0.0.1 指定端口的一次性 Redis）。
// 用法：node scripts/seed-demo.mjs --port 6399 --mode demo|perf --db 0 --scale 10000
import net from 'node:net';

const args = process.argv.slice(2);
function opt(name, def) {
  const i = args.indexOf('--' + name);
  return i >= 0 && args[i + 1] ? args[i + 1] : def;
}
const host = opt('host', '127.0.0.1');
const port = Number(opt('port', '6399'));
if (host !== '127.0.0.1') throw new Error('只允许连接本机 127.0.0.1 的一次性 Redis');
const mode = opt('mode', 'demo');
const db = Number(opt('db', '0'));
const scale = Number(opt('scale', '10000'));

class Resp {
  constructor(socket) {
    this.socket = socket;
    this.buf = Buffer.alloc(0);
    this.queue = [];
    this.names = [];
    socket.on('data', (d) => {
      this.buf = Buffer.concat([this.buf, d]);
      this.pump();
    });
    socket.on('close', () => {
      for (const q of this.queue.splice(0)) q.reject(new Error('连接已关闭'));
    });
  }
  pump() {
    while (this.queue.length) {
      const parsed = this.parse(this.buf, 0);
      if (!parsed) return;
      this.buf = this.buf.subarray(parsed.next);
      const q = this.queue.shift();
      if (this.names.length) this.names.shift();
      if (parsed.value instanceof Error) q.reject(parsed.value);
      else q.resolve(parsed.value);
    }
  }
  parse(b, off) {
    if (off >= b.length) return null;
    const crlf = b.indexOf(String.fromCharCode(13, 10), off);
    if (crlf < 0) return null;
    const type = String.fromCharCode(b[off]);
    if (type === '+' || type === '-') {
      const text = b.toString('utf8', off + 1, crlf);
      return { value: type === '-' ? new Error(text) : text, next: crlf + 2 };
    }
    if (type === ':') return { value: Number(b.toString('ascii', off + 1, crlf)), next: crlf + 2 };
    if (type === '$') {
      const len = Number(b.toString('ascii', off + 1, crlf));
      if (len < 0) return { value: null, next: crlf + 2 };
      if (b.length < crlf + 2 + len + 2) return null;
      const raw = b.subarray(crlf + 2, crlf + 2 + len);
      return { value: raw.toString('utf8'), next: crlf + 2 + len + 2 };
    }
    if (type === '*') {
      const n = Number(b.toString('ascii', off + 1, crlf));
      if (n < 0) return { value: null, next: crlf + 2 };
      let cur = crlf + 2;
      const arr = [];
      for (let i = 0; i < n; i += 1) {
        const item = this.parse(b, cur);
        if (!item) return null;
        arr.push(item.value);
        cur = item.next;
      }
      return { value: arr, next: cur };
    }
    throw new Error('无法解析响应类型: ' + JSON.stringify(type));
  }
  send(...parts) {
    const chunks = [Buffer.from(`*${parts.length}\r\n`)];
    for (const p of parts) {
      const b = Buffer.isBuffer(p) ? p : Buffer.from(String(p), 'utf8');
      chunks.push(Buffer.from(`$${b.length}\r\n`), b, Buffer.from('\r\n'));
    }
    const data = Buffer.concat(chunks);
    return new Promise((resolve, reject) => {
      this.names.push(String(parts[0]));
      this.queue.push({ resolve, reject });
      this.socket.write(data);
    });
  }
}

const socket = await new Promise((resolve, reject) => {
  const s = net.createConnection({ host, port }, () => resolve(s));
  s.once('error', reject);
});
const resp = new Resp(socket);
await resp.send('PING');
if (db !== 0) await resp.send('SELECT', db);

async function pipeAll(builders, batch = 1000) {
  for (let i = 0; i < builders.length; i += batch) {
    const part = builders.slice(i, i + batch);
    await Promise.all(part.map((parts) => resp.send(...parts)));
  }
}

function bigString(size) {
  return 'x'.repeat(size);
}

if (mode === 'demo') {
  if (db === 0) {
    await resp.send('FLUSHALL');
    const cmds = [];
    // 字符串 / JSON / TTL / 大值
    cmds.push(['SET', 'app:name', 'RedisRust Demo']);
    cmds.push(['SET', 'user:profile:42', JSON.stringify({ id: 42, user: 'Alice', status: 'ok', msg: 'hello world', paid: true, tag: null, meta: { order: 'A-1001' } })]);
    cmds.push(['SET', 'config:feature:flags', JSON.stringify({ darkMode: false, compact: true, limit: 1000 })]);
    cmds.push(['SET', 'session:7f2b6c8e9a1d4e3f', '{"uid":7,"role":"admin"}', 'EX', '3600']);
    cmds.push(['SET', 'cache:temp', 'expires soon', 'EX', '120']);
    cmds.push(['SET', 'big:payload', bigString(70000)]);
    cmds.push(['SET', 'user', 'exact key named user']);
    cmds.push(['SET', 'user:42', 'value for user:42']);
    cmds.push(['SET', 'a*b', 'literal star key']);
    cmds.push(['SET', 'aXb', 'glob sibling key']);
    cmds.push(['SET', '中文键:示例', '中文值']);
    cmds.push(['SET', Buffer.from([0xff, 0x41, 0xfe]), 'binary key value']);
    cmds.push(['SET', Buffer.from([0x6e, 0x75, 0x6c, 0x00, 0x6b]), 'nul key value']);
    cmds.push(['SET', '', 'empty key name']);
    // 目录 + 同名 Key 共存：user 与 user:42 已创建，补充更多层级
    for (let i = 1; i <= 12; i += 1) {
      cmds.push(['SET', `user:${String(i).padStart(2, '0')}:profile`, JSON.stringify({ id: i, name: `User ${i}` })]);
    }
    // Hash：内容搜索 S02 与 JSON 命中
    cmds.push(['HSET', 'user:hash:42', 'misc', 'order:42', 'order:1', 'xyz', 'profile', '{"status":"ok","id":7,"payload":"hello world"}', 'note', '支付成功 status=ok']);
    cmds.push(['HSET', 'user:hash:43', 'misc', 'nothing here', 'profile', '{"status":"failed","id":8}', 'note', '普通文本']);
    // List：2000 条不命中 + 205 条相同命中 + 尾部
    for (let i = 0; i < 2000; i += 1) cmds.push(['RPUSH', 'queue:tasks', `task-${i}:done`]);
    for (let i = 0; i < 205; i += 1) cmds.push(['RPUSH', 'queue:tasks', 'needle']);
    cmds.push(['RPUSH', 'queue:tasks', 'tail-a', 'tail-b']);
    // Set / ZSet
    cmds.push(['SADD', 'tags:pool', 'a*b', 'a12b', 'redis', 'rust', 'tauri', '中文标签']);
    cmds.push(['ZADD', 'leaderboard', '98765', 'abc', '120', 'alice', '88', 'bob', '1500', 'carol']);
    // Stream
    for (let i = 0; i < 405; i += 1) {
      const id = `${1700000000000 + i * 10}-0`;
      const payload = i % 50 === 0 ? JSON.stringify({ uid: 9, msg: '支付成功', nested: { id: 7 } }) : JSON.stringify({ msg: `event-${i}` });
      cmds.push(['XADD', 'events:stream', id, 'payload', payload, 'seq', String(i)]);
    }
    // Array（Redis 8.8+）：稀疏索引 0, 8, 1000, 1001
    cmds.push(['ARMSET', 'sparse:array', '0', 'hit-zero', '8', 'hit-eight', '1000', 'hit-thousand', '1001', 'tail']);
    await pipeAll(cmds, 400);
    // db2：同名 Key 不同大小
    await resp.send('SELECT', 2);
    await resp.send('FLUSHDB');
    await pipeAll([
      ['SET', 'same', bigString(4096)],
      ['SET', 'db2:marker', 'db2 only'],
      ['HSET', 'db2:hash', 'field', 'value'],
    ]);
    // 制造一些慢日志（阈值临时为 0）
    await resp.send('CONFIG', 'SET', 'slowlog-log-slower-than', '0');
    await resp.send('SLOWLOG', 'RESET');
    await resp.send('SCAN', '0', 'COUNT', '10');
    await resp.send('HGETALL', 'db2:hash');
    await resp.send('SET', 'db2:marker', 'db2 only');
    await resp.send('CONFIG', 'SET', 'slowlog-log-slower-than', '10000');
  } else {
    await resp.send('FLUSHDB');
    await pipeAll([
      ['SET', 'same', bigString(4096)],
      ['HSET', 'sample:hash', 'a', '1', 'b', '2'],
      ['RPUSH', 'sample:list', 'x', 'y', 'z'],
    ]);
  }
  console.log(`demo 种子写入完成（db=${db}, scale=${scale}）`);
} else if (mode === 'perf') {
  await resp.send('SELECT', db);
  await resp.send('FLUSHDB');
  const prefix = opt('prefix', 'perf');
  const total = scale;
  const batch = 1000;
  let n = 0;
  let hs = 0;
  while (n < total) {
    const cmds = [];
    for (let i = 0; i < batch && n < total; i += 1, n += 1) {
      const bucket = n % 10;
      if (bucket === 9 && hs < total / 10) {
        hs += 1;
        cmds.push(['HSET', `${prefix}:hot:hash:${n}`, 'f1', 'v1', 'f2', 'v2', 'f3', 'v3']);
      } else if (bucket === 8) {
        const longKey = `${prefix}:long:` + 'segment:'.repeat(6) + n;
        cmds.push(['SET', longKey, bigString(512)]);
      } else if (bucket === 7) {
        cmds.push(['SET', `${prefix}:big:${n}`, bigString(4096)]);
      } else {
        cmds.push(['SET', `${prefix}:k:${n}`, `value-${n % 97}`]);
      }
    }
    await pipeAll(cmds, batch);
  }
  console.log(`perf 种子写入完成（db=${db}, keys=${total}, prefix=${prefix}）`);
} else if (mode === 'flush') {
  await resp.send('FLUSHALL');
  console.log('FLUSHALL 完成');
} else {
  throw new Error('未知 --mode: ' + mode);
}
socket.end();
