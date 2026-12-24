/// <reference lib="webworker" />
// 匹配 Worker：主线程把后端读到的候选批发送进来，这里只做纯匹配，不触碰网络与 DOM。
import { buildMatcher } from './valueMatcher';
import { matchRows, type ContentRow } from './rowMatcher';

let matcher = buildMatcher('text', '');

interface InitMsg {
  type: 'init';
  generation: number;
  mode: string;
  query: string;
}

interface BatchMsg {
  type: 'batch';
  generation: number;
  seq: number;
  kind: string;
  rows: ContentRow[];
}

self.onmessage = (event: MessageEvent<InitMsg | BatchMsg>) => {
  const msg = event.data;
  if (msg.type === 'init') {
    matcher = buildMatcher(msg.mode, msg.query);
    self.postMessage({
      type: 'ready',
      generation: msg.generation,
      error: matcher.error,
      risky: matcher.risky,
      scanPrefix: matcher.scanPrefix,
      globPattern: matcher.globPattern,
    });
    return;
  }
  if (msg.type === 'batch') {
    try {
      const matched = matchRows(msg.kind, matcher, msg.rows);
      self.postMessage({ type: 'result', generation: msg.generation, seq: msg.seq, matched });
    } catch (err) {
      self.postMessage({
        type: 'error',
        generation: msg.generation,
        seq: msg.seq,
        message: err instanceof Error ? err.message : String(err),
      });
    }
  }
};
