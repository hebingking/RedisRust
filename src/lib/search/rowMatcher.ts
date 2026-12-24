// 按容器类型把一批候选行交给 matcher 判定；与 Worker 解耦，可被单元测试直接调用。
import type { ValueMatcher } from './valueMatcher';

export interface ContentRow {
  index?: number;
  id?: string;
  field?: string;
  value?: string;
  member?: string;
  score?: string;
  fields?: [string, string][];
}

/**
 * 文本模式原始 UTF-8 字节子串匹配（区分大小写）。
 * 与 JS 字符串 indexOf 不同：对多字节字符按字节序列比较。
 */
export function byteIncludes(haystack: string, needle: string): boolean {
  if (!needle) return true;
  const enc = new TextEncoder();
  const h = enc.encode(haystack);
  const n = enc.encode(needle);
  if (n.length > h.length) return false;
  outer: for (let i = 0; i <= h.length - n.length; i += 1) {
    for (let j = 0; j < n.length; j += 1) {
      if (h[i + j] !== n[j]) continue outer;
    }
    return true;
  }
  return false;
}

export function streamEntryJson(row: ContentRow): string {
  const obj: Record<string, string> = {};
  for (const [f, v] of row.fields || []) {
    obj[f] = v;
  }
  return JSON.stringify(obj);
}

export function buildRowTester(kind: string, matcher: ValueMatcher): (row: ContentRow) => boolean {
  if (!matcher.active) {
    return () => true;
  }
  const text = matcher.mode === 'text';
  switch (kind) {
    case 'hash':
      if (text) {
        // 文本模式只匹配 field，且由 Redis HSCAN MATCH 完成预筛
        return () => true;
      }
      return (row) => {
        const f = row.field ?? '';
        const v = row.value ?? '';
        if (matcher.testPair) {
          return matcher.testPair(f, v);
        }
        return matcher.test(f) || matcher.test(v);
      };
    case 'set':
    case 'zset':
      if (text) {
        // 文本模式交由 SSCAN/ZSCAN MATCH 判定
        return () => true;
      }
      return (row) => matcher.test(row.member ?? '');
    case 'list':
      if (text) {
        return (row) => byteIncludes(row.value ?? '', matcher.query);
      }
      return (row) => matcher.test(row.value ?? '');
    case 'stream':
      if (text) {
        return (row) => byteIncludes(streamEntryJson(row), matcher.query);
      }
      return (row) => matcher.test(streamEntryJson(row));
    case 'array':
      if (text) {
        // 文本模式交由 ARGREP MATCH 预筛
        return () => true;
      }
      return (row) => matcher.test(row.value ?? '');
    default:
      return () => false;
  }
}

/** 返回命中行在本批中的下标。 */
export function matchRows(kind: string, matcher: ValueMatcher, rows: ContentRow[]): number[] {
  const test = buildRowTester(kind, matcher);
  const out: number[] = [];
  for (let i = 0; i < rows.length; i += 1) {
    if (test(rows[i])) out.push(i);
  }
  return out;
}
