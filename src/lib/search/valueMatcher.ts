// 移植自 AnotherRedisDesktopManager src/mixins/valueSearch.js（MIT）的纯匹配逻辑，
// 供 Web Worker 与单元测试共用；不包含 Vue 组件状态。
export const SEARCH_MODE_TEXT = 'text';
export const SEARCH_MODE_REGEX = 'regex';
export const SEARCH_MODE_JSON = 'json';

export type SearchModeValue = 'text' | 'regex' | 'json';
export type MatcherError = '' | 'invalid';

export interface ValueMatcher {
  mode: string;
  query: string;
  active: boolean;
  error: MatcherError;
  risky: boolean;
  scanPrefix: string;
  globPattern: string;
  test: (text: unknown) => boolean;
  testPair?: (fieldText: unknown, valueText: unknown) => boolean;
}

// reject absurd patterns to protect the ui thread
const MAX_REGEX_LENGTH = 500;
const MAX_JSON_DEPTH = 6;
// anything outside printable ascii, only such text can be folded safely
const NON_ASCII_RE = /[^\x20-\x7E]/;
// regex metacharacters, note that they cover the glob metacharacters too
const REGEX_META = '\\^$.*+?()[]{}|';
// nested quantifiers are the classic catastrophic backtracking shape
const RISKY_REGEX_RE = /\([^()]*[+*][^()]*\)\s*[+*{]/;

function parseRegexLiteral(query: string): { pattern: string; flags: string } | null {
  if (query.charAt(0) !== '/') {
    return null;
  }

  let end = -1;
  for (let i = query.length - 1; i > 0; i -= 1) {
    if (query.charAt(i) === '/') {
      let backslashes = 0;
      for (let j = i - 1; j >= 0 && query.charAt(j) === '\\'; j -= 1) {
        backslashes += 1;
      }

      if (backslashes % 2 === 0) {
        end = i;
        break;
      }
    }
  }

  if (end <= 0) {
    return null;
  }

  const pattern = query.slice(1, end);
  const flags = query.slice(end + 1);
  if (!pattern || !/^[dgimsuvy]*$/.test(flags)) {
    return null;
  }

  return { pattern, flags };
}

function hasTopLevelAlternation(source: string): boolean {
  let depth = 0;
  let inClass = false;

  for (let i = 0; i < source.length; i += 1) {
    const ch = source.charAt(i);

    if (ch === '\\') {
      i += 1;
    } else if (inClass) {
      if (ch === ']') {
        inClass = false;
      }
    } else if (ch === '[') {
      inClass = true;
    } else if (ch === '(') {
      depth += 1;
    } else if (ch === ')') {
      depth = Math.max(0, depth - 1);
    } else if (ch === '|' && depth === 0) {
      return true;
    }
  }

  return false;
}

function extractLeadingLiteral(source: string): string {
  if (hasTopLevelAlternation(source)) {
    return '';
  }

  let start = 0;
  if (source.charAt(0) === '^') {
    start = 1;
  }

  let literal = '';
  for (let i = start; i < source.length; i += 1) {
    const ch = source.charAt(i);
    if (REGEX_META.indexOf(ch) >= 0) {
      break;
    }
    literal += ch;
  }

  const stopper = source.charAt(literal.length + start);
  if (stopper === '*' || stopper === '?' || stopper === '{') {
    literal = literal.slice(0, -1);
  }

  return literal;
}

function extractScanPrefix(source: string, flags: string): string {
  if (source.charAt(0) !== '^' || flags.indexOf('i') >= 0 || flags.indexOf('m') >= 0) {
    return '';
  }

  return extractLeadingLiteral(source);
}

function tryParseJsonObject(text: string): unknown {
  const str = text.trim();
  const first = str.charAt(0);
  if (first !== '{' && first !== '[') {
    return undefined;
  }

  try {
    const parsed = JSON.parse(str);
    return parsed && typeof parsed === 'object' ? parsed : undefined;
  } catch {
    return undefined;
  }
}

function pushJsonText(value: unknown, parts: string[], depth: number): void {
  if (value === null || value === undefined || depth > MAX_JSON_DEPTH) {
    return;
  }

  const type = typeof value;
  if (type === 'string') {
    parts.push(value as string);

    const nested = tryParseJsonObject(value as string);
    if (nested !== undefined) {
      parts.push(JSON.stringify(nested));
      pushJsonText(nested, parts, depth + 1);
    }
  } else if (type !== 'object') {
    parts.push(String(value));
  } else if (Array.isArray(value)) {
    for (let i = 0; i < value.length; i += 1) {
      pushJsonText(value[i], parts, depth + 1);
    }
  } else {
    const obj = value as Record<string, unknown>;
    const keys = Object.keys(obj);
    for (let i = 0; i < keys.length; i += 1) {
      parts.push(keys[i]);
      pushJsonText(obj[keys[i]], parts, depth + 1);
    }
  }
}

function collectJsonObjects(value: unknown, out: Record<string, unknown>[], depth: number): void {
  if (value === null || value === undefined || depth > MAX_JSON_DEPTH) {
    return;
  }

  if (Array.isArray(value)) {
    for (let i = 0; i < value.length; i += 1) {
      collectJsonObjects(value[i], out, depth + 1);
    }
    return;
  }

  if (typeof value !== 'object') {
    return;
  }

  out.push(value as Record<string, unknown>);

  const obj = value as Record<string, unknown>;
  const keys = Object.keys(obj);
  for (let i = 0; i < keys.length; i += 1) {
    const child = obj[keys[i]];
    if (typeof child === 'string') {
      const nested = tryParseJsonObject(child);
      if (nested !== undefined) {
        collectJsonObjects(nested, out, depth + 1);
      }
    } else {
      collectJsonObjects(child, out, depth + 1);
    }
  }
}

function analyzeJsonValue(text: unknown, withObjects: boolean): { haystack: string; objects: Record<string, unknown>[] } {
  const raw = text === null || text === undefined ? '' : String(text);
  const first = raw.trim().charAt(0);
  if (first !== '{' && first !== '[' && first !== '"') {
    return { haystack: raw, objects: [] };
  }

  let parsed: unknown;
  try {
    parsed = JSON.parse(raw.trim());
  } catch {
    return { haystack: raw, objects: [] };
  }

  if (parsed === null || parsed === undefined) {
    return { haystack: raw, objects: [] };
  }

  const parts = [raw];
  const objects: Record<string, unknown>[] = [];

  if (typeof parsed === 'string') {
    const nested = tryParseJsonObject(parsed);
    if (nested !== undefined && withObjects) {
      collectJsonObjects(nested, objects, 0);
    }
    pushJsonText(parsed, parts, 0);
  } else {
    if (withObjects) {
      collectJsonObjects(parsed, objects, 0);
    }
    pushJsonText(parsed, parts, 0);
  }

  return { haystack: parts.join('\n'), objects };
}

export function decodeJsonText(text: unknown): string {
  return analyzeJsonValue(text, false).haystack;
}

interface TermChunk {
  text: string;
  quoted: boolean;
}

interface SearchTerm {
  isField: boolean;
  field: string;
  value: string;
  text: string;
}

function splitSearchTerms(query: string): TermChunk[][] {
  const terms: TermChunk[][] = [];
  let chunks: TermChunk[] = [];
  let text = '';
  let quoted = false;
  let inQuotes = false;

  const flushChunk = () => {
    if (text) {
      chunks.push({ text, quoted });
      text = '';
    }
  };
  const flushTerm = () => {
    flushChunk();
    if (chunks.length) {
      terms.push(chunks);
      chunks = [];
    }
  };

  for (let i = 0; i < query.length; i += 1) {
    const ch = query.charAt(i);

    if (ch === '"') {
      flushChunk();
      inQuotes = !inQuotes;
      quoted = inQuotes;
    } else if (!inQuotes && (ch === ' ' || ch === '\t' || ch === '\n')) {
      flushTerm();
      quoted = false;
    } else {
      if (!text) {
        quoted = inQuotes;
      }
      text += ch;
    }
  }

  flushTerm();
  return terms;
}

function parseSearchTerms(query: string): SearchTerm[] {
  return splitSearchTerms(query).map((chunks) => {
    const term: SearchTerm = {
      isField: false,
      field: '',
      value: '',
      text: chunks.map((chunk) => chunk.text).join(''),
    };

    let at = -1;
    for (let i = 0; i < chunks.length && at < 0; i += 1) {
      if (!chunks[i].quoted) {
        at = chunks[i].text.indexOf('=');
        if (at >= 0) {
          const field = chunks.slice(0, i).map((chunk) => chunk.text).join('') + chunks[i].text.slice(0, at);
          const value = chunks[i].text.slice(at + 1) + chunks.slice(i + 1).map((chunk) => chunk.text).join('');

          if (field && value) {
            term.isField = true;
            term.field = field;
            term.value = value;
          }
        }
      }
    }

    return term;
  });
}

function objectFieldValue(object: Record<string, unknown>, field: string): unknown {
  if (!Object.prototype.hasOwnProperty.call(object, field)) {
    return undefined;
  }
  return object[field];
}

function matchFieldTerm(term: SearchTerm, objects: Record<string, unknown>[]): { hit: boolean; known: boolean } {
  const wanted = term.value.toLowerCase();
  let known = false;
  let hit = false;

  for (let i = 0; i < objects.length && !hit; i += 1) {
    const actual = objectFieldValue(objects[i], term.field);
    if (actual !== undefined) {
      known = true;

      if (actual === null) {
        hit = wanted === 'null';
      } else if (typeof actual !== 'object') {
        hit = String(actual).toLowerCase() === wanted;
      }
    }
  }

  return { hit, known };
}

/**
 * Build the matcher for one search mode. The returned object is reused for a
 * whole scan: the regex is compiled once, `test` is called per row.
 */
export function buildMatcher(mode: string, rawQuery: unknown): ValueMatcher {
  const query = rawQuery === null || rawQuery === undefined ? '' : String(rawQuery);
  const matcher: ValueMatcher = {
    mode,
    query,
    active: false,
    error: '',
    risky: false,
    scanPrefix: '',
    globPattern: '*',
    test: () => true,
  };

  if (!query) {
    return matcher;
  }

  if (mode === SEARCH_MODE_TEXT) {
    matcher.active = true;
    matcher.globPattern = `*${query}*`;
    matcher.test = (text) => String(text).indexOf(query) >= 0;
    return matcher;
  }

  if (mode === SEARCH_MODE_JSON) {
    matcher.active = true;

    const terms = parseSearchTerms(query);
    const fieldTerms = terms.filter((term) => term.isField);
    const keywords = terms.filter((term) => !term.isField).map((term) => term.text.toLowerCase());

    if (!fieldTerms.length) {
      const needle = query.toLowerCase();
      matcher.test = (text) => {
        const haystack = decodeJsonText(text);
        return haystack.toLowerCase().indexOf(needle) >= 0;
      };
      return matcher;
    }

    matcher.test = (text) => {
      const { haystack, objects } = analyzeJsonValue(text, true);
      const lower = haystack.toLowerCase();

      if (!keywords.every((keyword) => lower.indexOf(keyword) >= 0)) {
        return false;
      }

      return fieldTerms.every((term) => {
        const { hit, known } = matchFieldTerm(term, objects);
        if (hit) {
          return true;
        }
        return !known && lower.indexOf(term.text.toLowerCase()) >= 0;
      });
    };

    matcher.testPair = (fieldText, valueText) => {
      const fieldLower = fieldText === null || fieldText === undefined ? '' : String(fieldText).toLowerCase();
      const valueLower = valueText === null || valueText === undefined ? '' : String(valueText).toLowerCase();

      const keywordsHit = keywords.every((keyword) => fieldLower.indexOf(keyword) >= 0 || valueLower.indexOf(keyword) >= 0);
      if (!keywordsHit) {
        return false;
      }

      return fieldTerms.every((term) => {
        if (fieldLower === term.field.toLowerCase() && valueLower === term.value.toLowerCase()) {
          return true;
        }
        return fieldLower.indexOf(term.text.toLowerCase()) >= 0 || valueLower.indexOf(term.text.toLowerCase()) >= 0;
      });
    };

    return matcher;
  }

  const literalForm = parseRegexLiteral(query);
  const source = literalForm ? literalForm.pattern : query;
  const flags = (literalForm ? literalForm.flags : 'i').replace(/[gy]/g, '');

  if (source.length > MAX_REGEX_LENGTH) {
    matcher.error = 'invalid';
    return matcher;
  }

  let regex: RegExp;
  try {
    regex = new RegExp(source, flags);
  } catch {
    matcher.error = 'invalid';
    return matcher;
  }

  matcher.active = true;
  matcher.risky = RISKY_REGEX_RE.test(source);
  matcher.scanPrefix = extractScanPrefix(source, flags);
  matcher.globPattern = matcher.scanPrefix ? `${matcher.scanPrefix}*` : '*';

  const caseInsensitive = flags.indexOf('i') >= 0;
  const hint = extractLeadingLiteral(source);
  const hintLower = hint.toLowerCase();
  const hintIsAscii = hint.length > 0 && !NON_ASCII_RE.test(hint);

  matcher.test = (text) => {
    const value = text === null || text === undefined ? '' : String(text);

    if (hint.length) {
      if (caseInsensitive) {
        if (hintIsAscii && !NON_ASCII_RE.test(value) && value.toLowerCase().indexOf(hintLower) < 0) {
          return false;
        }
      } else if (value.indexOf(hint) < 0) {
        return false;
      }
    }

    return regex.test(value);
  };

  return matcher;
}
