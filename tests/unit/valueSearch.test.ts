import { describe, expect, it } from 'vitest';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { dirname, resolve } from 'node:path';
import { buildMatcher } from '../../src/lib/search/valueMatcher';
import { buildRowTester, byteIncludes, streamEntryJson, type ContentRow } from '../../src/lib/search/rowMatcher';

const here = dirname(fileURLToPath(import.meta.url));
const fixturePath = resolve(here, '../fixtures/value-search.json');
type Case = [string, string, unknown, boolean];
const cases: Case[] = JSON.parse(readFileSync(fixturePath, 'utf8'));

/**
 * 附录 A + 附录 B：纯匹配器 35 组样例与边界断言。
 * 每组连续运行两次并复用同一个匹配器，确保无跨调用状态泄漏。
 */
describe('valueMatcher 附录 A/B 回归', () => {
  it('附录 A：35 组样例各运行两次结果一致', () => {
    expect(cases.length).toBe(35);
    for (const [mode, query, input, expected] of cases) {
      const matcher = buildMatcher((mode === 'pair' ? 'json' : mode) as 'text' | 'regex' | 'json', query);
      const check = () => {
        if (mode === 'pair') {
          const [f, v] = input as [string, string];
          return matcher.testPair!(f, v);
        }
        return matcher.test(input);
      };
      expect(matcher.active, JSON.stringify([mode, query, input])).toBe(true);
      expect(check(), JSON.stringify([mode, query, input])).toBe(expected);
      expect(check(), '复用同一个匹配器时结果变化').toBe(expected);
    }
  });

  it('附录 B：边界断言 11 项', () => {
    expect(buildMatcher('regex', '[').error).toBe('invalid');
    expect(buildMatcher('regex', 'a'.repeat(501)).error).toBe('invalid');
    expect(buildMatcher('regex', 'a'.repeat(500)).active).toBe(true);
    expect(buildMatcher('regex', '(a+)+$').risky).toBe(true);
    expect(buildMatcher('json', '').active).toBe(false);
    const prefixes: [string, string][] = [
      ['/^ab|c/', ''],
      ['/^ab?d/', 'a'],
      ['/^foo/i', ''],
      ['/^foo/m', ''],
      ['/^order:.+/', 'order:'],
      ['^foo', ''],
    ];
    for (const [query, prefix] of prefixes) {
      expect(buildMatcher('regex', query).scanPrefix, query).toBe(prefix);
    }
  });

  it('无效正则不进入 active，空查询不激活', () => {
    const bad = buildMatcher('regex', '(');
    expect(bad.error).toBe('invalid');
    expect(bad.active).toBe(false);
    expect(buildMatcher('text', '').active).toBe(false);
    expect(buildMatcher('text', 'a*b').active).toBe(true);
  });

  it('文本模式查询含通配符时提供服务端 Glob 预筛（Hash/Set/ZSet/Array）', () => {
    expect(buildMatcher('text', 'a*b').globPattern).toBe('*a*b*');
    expect(buildMatcher('regex', '/^order:.+/').globPattern).toBe('order:*');
  });
});

describe('rowMatcher 容器行匹配', () => {
  const rows: ContentRow[] = [
    { index: 2000, value: 'needle' },
    { index: 2001, value: 'needle' },
    { index: 0, value: 'other' },
  ];

  it('List 文本按原始字节子串匹配并保留真实下标', () => {
    const m = buildMatcher('text', 'needle');
    const test = buildRowTester('list', m);
    const hits = rows.filter(test);
    expect(hits.map((r) => r.index)).toEqual([2000, 2001]);
    expect(byteIncludes('中文abc', '文a')).toBe(true);
    expect(byteIncludes('abc', 'abd')).toBe(false);
  });

  it('List 文本区分大小写，输入 * 只匹配字面星号', () => {
    const test = buildRowTester('list', buildMatcher('text', 'a*b'));
    const data: ContentRow[] = [{ value: 'xa*by' }, { value: 'xa12by' }];
    expect(data.filter(test).map((r) => r.value)).toEqual(['xa*by']);
  });

  it('Hash 文本依赖服务端 Glob 预筛；正则与 JSON 匹配 field 或 value', () => {
    const textTest = buildRowTester('hash', buildMatcher('text', 'order:'));
    expect(textTest({ field: 'misc', value: 'order:42' })).toBe(true);
    const regexTest = buildRowTester('hash', buildMatcher('regex', '/^order:/'));
    expect(regexTest({ field: 'misc', value: 'order:42' })).toBe(true);
    expect(regexTest({ field: 'order:1', value: 'xyz' })).toBe(true);
    const jsonTest = buildRowTester('hash', buildMatcher('json', 'id=7'));
    expect(jsonTest({ field: 'payload', value: '{"id":7}' })).toBe(false);
    expect(jsonTest({ field: 'payload', value: 'see id=7' })).toBe(true);
  });

  it('Stream 消息以紧凑 JSON 作为匹配对象，ID 不参与正文', () => {
    const row: ContentRow = {
      id: '1700000000000-0',
      fields: [
        ['msg', 'hello'],
        ['meta', '{"uid":9}'],
      ],
    };
    expect(streamEntryJson(row)).toBe('{"msg":"hello","meta":"{\\"uid\\":9}"}');
    const test = buildRowTester('stream', buildMatcher('json', 'uid=9'));
    expect(test(row)).toBe(true);
    const idTest = buildRowTester('stream', buildMatcher('text', '1700000000000'));
    expect(idTest(row)).toBe(false);
  });

  it('Set/ZSet 文本交由 SSCAN/ZSCAN MATCH，正则验证 member', () => {
    const setText = buildRowTester('set', buildMatcher('text', 'a*b'));
    expect(setText({ member: 'a12b' })).toBe(true);
    const zregex = buildRowTester('zset', buildMatcher('regex', '/^abc$/'));
    expect(zregex({ member: 'abc', score: '98765' })).toBe(true);
    expect(zregex({ member: '98765', score: '1' })).toBe(false);
  });
});
