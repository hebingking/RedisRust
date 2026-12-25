// 仅依赖 Node.js 内置模块，首次打包时可在 npm ci 之前执行。
import { readFileSync, writeFileSync } from 'node:fs';

const path = file => new URL('../' + file, import.meta.url);
const read = file => readFileSync(path(file), 'utf8');
const { version } = JSON.parse(read('src-tauri/tauri.conf.json'));
const semver = /^(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)(?:-([\da-zA-Z-]+(?:\.[\da-zA-Z-]+)*))?(?:\+[\da-zA-Z-]+(?:\.[\da-zA-Z-]+)*)?$/;
const match = typeof version === 'string' && version.match(semver);
if (!match || match[1]?.split('.').some(part => /^0\d+$/.test(part))) {
  throw new Error('src-tauri/tauri.conf.json 的 version 必须是有效的版本号，例如 0.3.2');
}

// 先检查全部清单，避免后面的文件格式异常时，前面的文件已被修改。
const changes = new Map();
for (const file of ['package.json', 'package-lock.json']) {
  const source = read(file);
  const json = JSON.parse(source);
  const entries = file === 'package.json' ? [json] : [json, json.packages?.['']];
  if (entries.some(entry => entry?.name !== 'redisrust' || typeof entry.version !== 'string')) {
    throw new Error(file + ' 中找不到 RedisRust 应用版本');
  }
  if (entries.every(entry => entry.version === version)) continue;
  for (const entry of entries) entry.version = version;
  const eol = source.includes('\r\n') ? '\r\n' : '\n';
  changes.set(file, JSON.stringify(json, null, 2).replaceAll('\n', eol) + eol);
}

for (const file of ['src-tauri/Cargo.toml', 'src-tauri/Cargo.lock']) {
  const source = read(file);
  const header = file.endsWith('.lock') ? '[[package]]' : '[package]';
  // 只处理应用自己的段落，保留 Cargo.lock 文件格式版本和所有依赖的版本。
  const sections = source.split(/(?=^\[)/m);
  const targets = sections.filter(s => s.startsWith(header) && /^name\s*=\s*"redisrust"\s*$/m.test(s));
  const field = /^(version[ \t]*=[ \t]*)"[^"]+"/m;
  if (targets.length !== 1 || !field.test(targets[0])) {
    throw new Error(file + ' 中找不到唯一的 RedisRust 应用版本');
  }
  const updated = targets[0].replace(field, (_, prefix) => prefix + JSON.stringify(version));
  if (updated !== targets[0]) changes.set(file, source.replace(targets[0], () => updated));
}

for (const [file, content] of changes) writeFileSync(path(file), content);
console.log('RedisRust ' + version + (changes.size ? ' 已同步 ' + [...changes.keys()].join('、') : ' 版本一致'));
