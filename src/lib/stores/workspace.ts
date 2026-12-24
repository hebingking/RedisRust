import { get, writable } from 'svelte/store';
import { tauriInvoke, savedConnections, openSavedBackend, closeConnectionBackend, refreshConnectionTabs, connectionTabs, isTauriEnvironment } from './redis';
import { notifyError, notifySuccess, errorText } from './toast';
import { buildMatcher } from '$lib/search/valueMatcher';
import type { ContentRow } from '$lib/search/rowMatcher';
import type {
  ContentBatch,
  ContentRequest,
  DatabasesInfo,
  InstanceOverview,
  SavedConnection,
  SavedWorkspaceTab,
  Scope,
  ScopedKeyDetail,
  SlowLogEntry,
} from '$lib/types';

import { detachAnalysis, scheduleAnalysis } from './analysis';
import type { Summary } from './memoryPolicy';

export type ConnEnvTag = 'dev' | 'test' | 'prod' | 'none';

export interface ConnRuntime {
  connectionId: string;
  epoch: string | null;
  opening: boolean;
  error: string | null;
  dbs: DatabasesInfo | null;
  overview: InstanceOverview | null;
  lastAnalysis: Record<number, Summary>;
}

export const connRuntime = writable<Record<string, ConnRuntime>>({});

export function patchRuntime(id: string, patch: Partial<ConnRuntime>) {
  connRuntime.update((m) => ({
    ...m,
    [id]: {
      ...(m[id] || { connectionId: id, epoch: null, opening: false, error: null, dbs: null, overview: null, lastAnalysis: {} }),
      ...patch,
    },
  }));
}

const openingConnections = new Map<string, Promise<string>>();
export function ensureConnected(conn: SavedConnection): Promise<string> {
  const pending = openingConnections.get(conn.id);
  if (pending) return pending;
  const task = connectOnce(conn).finally(() => {
    if (openingConnections.get(conn.id) === task) openingConnections.delete(conn.id);
  });
  openingConnections.set(conn.id, task);
  return task;
}

async function connectOnce(conn: SavedConnection): Promise<string> {
  const rt = get(connRuntime)[conn.id];
  if (rt?.epoch && get(connectionTabs).some((t) => t.id === conn.id)) return rt.epoch;
  patchRuntime(conn.id, { opening: true, error: null });
  try {
    await openSavedBackend(conn);
    const epoch = await tauriInvoke<string>('connection_epoch', { connectionId: conn.id });
    patchRuntime(conn.id, { opening: false, epoch, error: null });
    await refreshConnectionInfo(conn.id, epoch);
    return epoch;
  } catch (e) {
    patchRuntime(conn.id, { opening: false, error: errorText(e), epoch: null });
    throw e;
  }
}

export async function refreshConnectionInfo(connectionId: string, epochOverride?: string) {
  const epoch = epochOverride || get(connRuntime)[connectionId]?.epoch;
  if (!epoch) return;
  try {
    const dbs = await tauriInvoke<DatabasesInfo>('list_databases', {
      scope: { connectionId, connectionEpoch: epoch, db: 0 },
    });
    const overview = await tauriInvoke<InstanceOverview>('get_instance_overview', {
      scope: { connectionId, connectionEpoch: epoch, db: 0 },
    });
    if (get(connRuntime)[connectionId]?.epoch !== epoch) return;
    patchRuntime(connectionId, { dbs, overview, error: null });
    void scheduleAnalysis(connectionId);
  } catch (e) {
    if (get(connRuntime)[connectionId]?.epoch !== epoch) return;
    patchRuntime(connectionId, { error: errorText(e) });
    if (!get(connRuntime)[connectionId]?.dbs) void scheduleAnalysis(connectionId);
  }
}

export async function disconnectScoped(connectionId: string) {
  const pending = openingConnections.get(connectionId);
  if (pending) await pending.catch(() => {});
  // 停掉该连接上所有内容搜索，再关闭后端连接
  for (const tab of get(tabs)) {
    if (tab.kind === 'db' && tab.connectionId === connectionId) {
      await stopContentSearch(tab.id, true);
      const state = get(dbTabs)[tab.id];
      if (state) {
        releaseSession(state.scope, state.sessionId);
        pendingTabs.delete(tab.id);
        updateDbTab(tab.id, { ...emptyDbTab(tab), browseToken: ++sequence, detailToken: ++sequence });
      }
    }
  }
  detachAnalysis(connectionId);
  await closeConnectionBackend(connectionId);
  patchRuntime(connectionId, { epoch: null, dbs: null, overview: null, lastAnalysis: {} });
}

// ─── 工作区标签页 ─────────────────────────────────────────────────────────────

export type TabKind = 'home' | 'db' | 'memory' | 'console' | 'slowlog' | 'queues';

export interface WsTab {
  id: string;
  kind: TabKind;
  connectionId?: string;
  db?: number;
  title: string;
  pinned: boolean;
}

const LS_WORKSPACE = 'redisrust-workspace-tabs';

function loadWorkspace(): { tabs: WsTab[]; active: string } {
  try {
    const raw = JSON.parse(localStorage.getItem(LS_WORKSPACE) || 'null');
    if (raw?.tabs?.length) {
      const tabs: WsTab[] = raw.tabs.filter((t: SavedWorkspaceTab) => t && t.id && t.kind);
      const active = tabs.some((t) => t.id === raw.active) ? raw.active : tabs[0].id;
      return { tabs, active };
    }
  } catch {}
  return { tabs: [{ id: 'home', kind: 'home', title: '首页', pinned: true }], active: 'home' };
}

const initialWs = typeof localStorage !== 'undefined' ? loadWorkspace() : { tabs: [{ id: 'home', kind: 'home', title: '首页', pinned: true } as WsTab], active: 'home' };

export const tabs = writable<WsTab[]>(initialWs.tabs);
export const activeTabId = writable<string>(initialWs.active);

function persistWorkspace() {
  try {
    const list: SavedWorkspaceTab[] = get(tabs).map((t) => ({
      id: t.id,
      kind: t.kind,
      connectionId: t.connectionId,
      db: t.db,
      title: t.title,
      pinned: t.pinned,
    }));
    localStorage.setItem(LS_WORKSPACE, JSON.stringify({ tabs: list, active: get(activeTabId) }));
  } catch {}
}

export function activateTab(id: string) {
  if (!get(tabs).some((t) => t.id === id)) return;
  activeTabId.set(id);
  persistWorkspace();
  const tab = get(tabs).find((t) => t.id === id);
  if (tab?.kind === 'db') void ensureDbTab(tab.id);
  if (tab?.kind === 'queues' && tab.connectionId) void ensureLegacyActive(tab.connectionId, tab.db ?? 0);
}

function tabIdFor(kind: TabKind, connectionId?: string, db?: number) {
  if (kind === 'db') return `db:${connectionId}:${db ?? 0}`;
  if (kind === 'home') return 'home';
  return `${kind}:${connectionId ?? 'global'}`;
}

export function openTab(kind: TabKind, connectionId?: string, db = 0, title?: string): string {
  const id = tabIdFor(kind, connectionId, db);
  const existing = get(tabs).find((t) => t.id === id);
  if (existing) {
    activateTab(id);
    return id;
  }
  const conn = get(savedConnections).find((c) => c.id === connectionId);
  const connName = conn?.name || connectionId || '';
  const defaultTitle =
    kind === 'db'
      ? `${connName} · DB${db}`
      : kind === 'memory'
        ? `内存分析 · ${connName}`
        : kind === 'console'
          ? `终端 · ${connName} · DB${db}`
          : kind === 'slowlog'
            ? `慢日志 · ${connName}`
            : kind === 'queues'
              ? `队列 · ${connName}`
              : '首页';
  const tab: WsTab = { id, kind, connectionId, db, title: title || defaultTitle, pinned: kind === 'home' };
  tabs.update((list) => [...list, tab]);
  activateTab(id);
  persistWorkspace();
  return id;
}

export function closeTab(id: string) {
  const list = get(tabs);
  const t = list.find((x) => x.id === id);
  if (!t) return;
  if (t.kind === 'db') {
    const st = get(dbTabs)[id];
    if (st) releaseSession(st.scope, st.sessionId);
    pendingTabs.delete(id);
    void stopContentSearch(id, true);
  }
  const idx = list.findIndex((x) => x.id === id);
  const next = list.filter((x) => x.id !== id);
  if (next.length === 0) next.push({ id: 'home', kind: 'home', title: '首页', pinned: true });
  tabs.set(next);
  dbTabs.update((m) => {
    const c = { ...m };
    delete c[id];
    return c;
  });
  if (get(activeTabId) === id) {
    const fallback = next[Math.min(idx, next.length - 1)];
    activeTabId.set(fallback.id);
    if (fallback.kind === 'db') void ensureDbTab(fallback.id);
  }
  persistWorkspace();
}

export function togglePinTab(id: string) {
  tabs.update((list) => list.map((t) => (t.id === id ? { ...t, pinned: !t.pinned } : t)));
  persistWorkspace();
}

export function renameTab(id: string, title: string) {
  tabs.update((list) => list.map((t) => (t.id === id ? { ...t, title: title.trim() || t.title } : t)));
  persistWorkspace();
}

/** 旧版队列面板依赖 active 连接：打开队列标签时切换后端 active（不影响作用域化浏览）。 */
export async function ensureLegacyActive(connectionId: string, db: number) {
  try {
    const tab = get(tabs).find((t) => t.kind === 'queues' && t.connectionId === connectionId);
    if (!tab) return;
    await ensureConnected(get(savedConnections).find((c) => c.id === connectionId)!);
    // 旧队列面板只需切换活动连接，不让浏览和分析会话的代次失效。
    await tauriInvoke('set_legacy_context', { id: connectionId, db });
  } catch (e) {
    notifyError(e);
  }
}

// ─── DB 标签页状态 ────────────────────────────────────────────────────────────

export type BrowseMode = 'contains' | 'prefix' | 'exact' | 'glob';

export interface SearchHit extends ContentRow {
  hitSeq: number;
}

export interface ContentSearchUi {
  generation: number;
  sessionId: string | null;
  mode: 'text' | 'regex' | 'json';
  query: string;
  scanning: boolean;
  stopping: boolean;
  startedAt: number;
  scanned: number;
  hits: SearchHit[];
  shown: number;
  unchecked: number;
  error: string | null;
  risky: boolean;
  exhausted: boolean;
  note: string | null;
  serverPrefilter: boolean;
}

export interface DbTabState {
  tabId: string;
  connectionId: string;
  db: number;
  scope: Scope | null;
  connecting: boolean;
  connectError: string | null;

  pattern: string;
  mode: BrowseMode;
  typeFilter: string;
  delimiter: string;
  treeMode: 'tree' | 'flat';
  folderPath: string;

  crumbs: { path: string; name: string }[];
  sessionId: number | null;
  loaded: number;
  metaRevision: number;
  loadAll: boolean;
  exhausted: boolean;
  loading: boolean;
  loadingMore: boolean;
  scanned: number;
  error: string | null;
  browseToken: number;

  selectedKeyB64: string | null;
  detailOpen: boolean;
  detail: ScopedKeyDetail | null;
  detailLoading: boolean;
  detailError: string | null;
  viewMode: 'content' | 'json' | 'hex' | 'meta';
  detailToken: number;

  search: ContentSearchUi | null;
}

export const dbTabs = writable<Record<string, DbTabState>>({});

function emptyDbTab(tab: WsTab): DbTabState {
  const prefs = loadPrefs();
  return {
    tabId: tab.id,
    connectionId: tab.connectionId || '',
    db: tab.db ?? 0,
    scope: null,
    connecting: false,
    connectError: null,
    pattern: '',
    mode: 'contains',
    typeFilter: 'all',
    delimiter: prefs.delimiter,
    treeMode: 'tree',
    folderPath: '',
    crumbs: [],
    sessionId: null,
    loaded: 0,
    metaRevision: 0,
    loadAll: false,
    exhausted: false,
    loading: false,
    loadingMore: false,
    scanned: 0,
    error: null,
    browseToken: 0,
    selectedKeyB64: null,
    detailOpen: false,
    detail: null,
    detailLoading: false,
    detailError: null,
    viewMode: 'content',
    detailToken: 0,
    search: null,
  };
}

export interface WorkspacePrefs {
  delimiter: string;
  theme: 'light' | 'dark';
  detailDock: 'right' | 'bottom';
  sidebarWidth: number;
  sidebarCollapsed: boolean;
}

const LS_PREFS = 'redisrust-prefs';

export function loadPrefs(): WorkspacePrefs {
  const defaults: WorkspacePrefs = { delimiter: ':', theme: 'light', detailDock: 'right', sidebarWidth: 252, sidebarCollapsed: false };
  try {
    return { ...defaults, ...(JSON.parse(localStorage.getItem(LS_PREFS) || 'null') || {}) };
  } catch {
    return defaults;
  }
}

export function savePrefs(patch: Partial<WorkspacePrefs>) {
  const next = { ...loadPrefs(), ...patch };
  try {
    localStorage.setItem(LS_PREFS, JSON.stringify(next));
  } catch {}
  applyTheme(next.theme);
  prefs.set(next);
}

export const prefs = writable<WorkspacePrefs>(typeof localStorage !== 'undefined' ? loadPrefs() : { delimiter: ':', theme: 'light', detailDock: 'right', sidebarWidth: 252, sidebarCollapsed: false });

export function applyTheme(theme: 'light' | 'dark') {
  if (typeof document !== 'undefined') {
    document.documentElement.setAttribute('data-theme', theme);
    document.documentElement.style.colorScheme = theme;
  }
}

export function updateDbTab(tabId: string, patch: Partial<DbTabState>) {
  dbTabs.update((m) => {
    const cur = m[tabId];
    if (!cur) return m;
    return { ...m, [tabId]: { ...cur, ...patch } };
  });
}

function patchSearch(tabId: string, generation: number, patch: Partial<ContentSearchUi>) {
  dbTabs.update((m) => {
    const cur = m[tabId];
    if (!cur || !cur.search || cur.search.generation !== generation) return m;
    return { ...m, [tabId]: { ...cur, search: { ...cur.search, ...patch } } };
  });
}

/** 建立 DB 标签页状态并连接（幂等）。 */
const pendingTabs = new Map<string, Promise<void>>();
export function prepareDbTab(tabId: string) {
  if (get(dbTabs)[tabId]) return;
  const tab = get(tabs).find(t => t.id === tabId && t.kind === 'db');
  if (tab) dbTabs.update(m => ({ ...m, [tabId]: emptyDbTab(tab) }));
}

export function ensureDbTab(tabId: string): Promise<void> {
  const pending = pendingTabs.get(tabId);
  if (pending) return pending;
  const task = initializeTab(tabId).finally(() => {
    if (pendingTabs.get(tabId) === task) pendingTabs.delete(tabId);
  });
  pendingTabs.set(tabId, task);
  return task;
}

async function initializeTab(tabId: string) {
  const tab = get(tabs).find((t) => t.id === tabId);
  if (!tab || tab.kind !== 'db') return;
  prepareDbTab(tabId);
  const st = get(dbTabs)[tabId];
  if (st.scope && st.scope.connectionEpoch === get(connRuntime)[st.connectionId]?.epoch) return;
  if (st.scope) releaseSession(st.scope, st.sessionId);
  const attempt = ++sequence;
  updateDbTab(tabId, { connecting: true, connectError: null, scope: null, sessionId: null, browseToken: attempt });
  try {
    const conn = get(savedConnections).find((c) => c.id === st.connectionId);
    if (!conn) throw new Error('连接配置不存在，请重新创建连接');
    const epoch = await ensureConnected(conn);
    if (get(dbTabs)[tabId]?.browseToken !== attempt) return;
    const scope: Scope = { connectionId: st.connectionId, connectionEpoch: epoch, db: st.db };
    updateDbTab(tabId, { scope, connecting: false, connectError: null });
    await browseTab(tabId, { reset: true });
  } catch (e) {
    if (get(dbTabs)[tabId]?.browseToken === attempt) updateDbTab(tabId, { connecting: false, connectError: errorText(e) });
  }
}

/** 重连当前标签页绑定的连接（epoch 变化后刷新作用域）。 */
export async function reconnectTab(tabId: string) {
  const st = get(dbTabs)[tabId];
  const tab = get(tabs).find((t) => t.id === tabId);
  if (!st || !tab) return;
  const conn = get(savedConnections).find((c) => c.id === st.connectionId);
  if (!conn) return;
  try {
    if (get(connectionTabs).some((t) => t.id === conn.id)) await disconnectScoped(conn.id);
    else updateDbTab(tabId, { scope: null });
    await ensureDbTab(tabId);
  } catch (e) {
    updateDbTab(tabId, { connecting: false, connectError: errorText(e) });
  }
}

export function escapeGlob(s: string): string {
  return s.replace(/([*?[\]\\])/g, '\\$1');
}

function buildGlobalPattern(query: string, mode: BrowseMode): { pattern: string; exact: boolean } {
  const q = query;
  if (mode === 'glob') return { pattern: q.trim() ? q : '*', exact: false };
  if (mode === 'exact') return { pattern: q, exact: true };
  if (!q) return { pattern: '*', exact: false };
  if (mode === 'prefix') return { pattern: `${escapeGlob(q)}*`, exact: false };
  return { pattern: `*${escapeGlob(q)}*`, exact: false };
}

let sequence = 0;

function releaseSession(scope: Scope | null, sessionId: number | null) {
  if (scope && sessionId != null) {
    void tauriInvoke('release_browse', { scope, sessionId }).catch(() => {});
  }
}

interface BrowseProgress {
  loaded: number;
  scanned: number;
  exhausted: boolean;
}

/** 只有主动加载全部才会连续取页。继续扫描始终沿用创建会话时提交的查询。 */
export async function browseTab(tabId: string, opts: { reset?: boolean; all?: boolean; pattern?: string; mode?: BrowseMode; type?: string; delimiter?: string } = {}) {
  const cur = get(dbTabs)[tabId];
  if (!cur?.scope) return;
  const scope = cur.scope;
  const reset = opts.reset ?? true;
  if (!reset && (cur.loading || cur.loadingMore || cur.exhausted || cur.sessionId == null)) return;
  const token = ++sequence;
  const current = () => get(dbTabs)[tabId]?.browseToken === token;
  let sessionId = cur.sessionId;
  const pattern = opts.pattern ?? cur.pattern;
  const mode = opts.mode ?? cur.mode;
  const typeFilter = opts.type ?? cur.typeFilter;
  if (reset) {
    releaseSession(scope, sessionId);
    void stopContentSearch(tabId, true);
  }
  updateDbTab(tabId, {
    browseToken: token, loading: reset, loadingMore: !reset, loadAll: !!opts.all, error: null,
    ...(reset ? {
      pattern, mode, typeFilter, delimiter: opts.delimiter ?? cur.delimiter,
      loaded: 0, sessionId: null, exhausted: false, scanned: 0, folderPath: '', crumbs: [],
      selectedKeyB64: null, detail: null, detailError: null, detailOpen: false, detailToken: ++sequence,
      detailLoading: false, search: null,
    } : {}),
  });
  try {
    if (reset) {
      sessionId = await tauriInvoke<number>('start_browse', {
        scope, ...buildGlobalPattern(pattern, mode), keyType: typeFilter === 'all' ? null : typeFilter,
      });
      if (!current()) return releaseSession(scope, sessionId);
      updateDbTab(tabId, { sessionId });
    }
    do {
      const progress = await tauriInvoke<BrowseProgress>('append_browse', {
        scope, sessionId, count: reset ? 300 : opts.all ? 4000 : 1000,
      });
      if (!current()) return;
      updateDbTab(tabId, progress);
      if (progress.exhausted) break;
    } while (get(dbTabs)[tabId]?.loadAll);
  } catch (e) {
    if (!current()) return;
    const error = errorText(e);
    updateDbTab(tabId, { error });
    if (error.includes('代次') || error.includes('连接已关闭')) {
      releaseSession(scope, sessionId);
      updateDbTab(tabId, { scope: null, sessionId: null, connectError: error });
    }
  } finally {
    if (current()) updateDbTab(tabId, { loading: false, loadingMore: false, loadAll: false });
  }
}

export function loadMoreKeys(tabId: string, all = false) {
  return browseTab(tabId, { reset: false, all });
}

// ─── 详情 ────────────────────────────────────────────────────────────────────

export async function selectKey(tabId: string, keyB64: string) {
  const st = get(dbTabs)[tabId];
  if (!st?.scope) return;
  const token = ++sequence;
  stopSearchLocal(tabId);
  updateDbTab(tabId, {
    selectedKeyB64: keyB64,
    detailOpen: true,
    detail: null,
    detailLoading: true,
    detailError: null,
    viewMode: 'content',
    detailToken: token,
    search: null,
  });
  try {
    const detail = await tauriInvoke<ScopedKeyDetail>('get_key_detail_scoped', {
      scope: st.scope,
      keyB64,
      limit: 500,
    });
    if (get(dbTabs)[tabId]?.detailToken !== token) return;
    updateDbTab(tabId, { detail, detailLoading: false, detailError: null });
  } catch (e) {
    if (get(dbTabs)[tabId]?.detailToken !== token) return;
    updateDbTab(tabId, { detailLoading: false, detailError: errorText(e) });
  }
}

export async function reloadDetail(tabId: string) {
  const st = get(dbTabs)[tabId];
  if (st?.selectedKeyB64 == null) return;
  await selectKey(tabId, st.selectedKeyB64);
}

export function closeDetail(tabId: string) {
  const st = get(dbTabs)[tabId];
  if (st) stopSearchLocal(tabId);
  updateDbTab(tabId, { detailToken: ++sequence, detailOpen: false, selectedKeyB64: null, detail: null, detailError: null, search: null });
}

// ─── 写操作（全部携带作用域） ─────────────────────────────────────────────────

function requireScope(tabId: string): Scope {
  const st = get(dbTabs)[tabId];
  if (!st?.scope) throw new Error('当前标签页未连接');
  return st.scope;
}

async function afterWrite(tabId: string, refreshList = false, deleted = false) {
  if (deleted) {
    closeDetail(tabId);
    await browseTab(tabId, { reset: true });
    return;
  }
  updateDbTab(tabId, { metaRevision: ++sequence });
  await reloadDetail(tabId);
  if (refreshList) void browseTab(tabId, { reset: true });
}

export async function saveStringValue(tabId: string, keyB64: string, value: string, ttl?: number) {
  try {
    await tauriInvoke('set_key_value_scoped', { scope: requireScope(tabId), keyB64, value, ttl: ttl ?? null });
    notifySuccess('已保存');
    await afterWrite(tabId, false);
  } catch (e) {
    notifyError(e);
  }
}

export async function createKeyScoped(tabId: string, key: string, keyType: string, value: string, ttl?: number) {
  try {
    const keyB64 = b64EncodeUtf8(key);
    await tauriInvoke('create_key_scoped', { scope: requireScope(tabId), keyB64, keyType, value, ttl: ttl ?? null });
    notifySuccess(`已创建 Key：${key}`);
    await browseTab(tabId, { reset: true });
    await selectKey(tabId, keyB64);
  } catch (e) {
    notifyError(e);
  }
}

export async function deleteKeyScoped(tabId: string, keyB64: string) {
  try {
    const n = await tauriInvoke<number>('delete_keys_scoped', { scope: requireScope(tabId), keysB64: [keyB64] });
    notifySuccess(n > 0 ? '已删除 Key' : 'Key 不存在或已过期');
    await afterWrite(tabId, false, true);
  } catch (e) {
    notifyError(e);
  }
}

export async function renameKeyScoped(tabId: string, oldKeyB64: string, newKey: string) {
  try {
    await tauriInvoke('rename_key_scoped', { scope: requireScope(tabId), oldKeyB64, newKey });
    notifySuccess('已重命名');
    await browseTab(tabId, { reset: true });
    await selectKey(tabId, b64EncodeUtf8(newKey));
  } catch (e) {
    notifyError(e);
  }
}

export async function setTtlScoped(tabId: string, keyB64: string, ttlSeconds: number) {
  try {
    await tauriInvoke('set_key_ttl_scoped', { scope: requireScope(tabId), keyB64, ttlSeconds });
    notifySuccess(ttlSeconds < 0 ? '已移除过期时间' : `已设置 TTL：${ttlSeconds}s`);
    await afterWrite(tabId);
  } catch (e) {
    notifyError(e);
  }
}

export async function hashSet(tabId: string, keyB64: string, field: string, value: string) {
  try {
    await tauriInvoke('set_hash_field_scoped', { scope: requireScope(tabId), keyB64, field, value });
    notifySuccess('已保存字段');
    await afterWrite(tabId);
  } catch (e) {
    notifyError(e);
  }
}

export async function hashRename(tabId: string, keyB64: string, oldField: string, newField: string, value: string) {
  try {
    await tauriInvoke('rename_hash_field_scoped', { scope: requireScope(tabId), keyB64, oldField, newField, value });
    notifySuccess('已更新字段');
    await afterWrite(tabId);
  } catch (e) {
    notifyError(e);
  }
}

export async function hashDelete(tabId: string, keyB64: string, field: string) {
  try {
    await tauriInvoke('delete_hash_field_scoped', { scope: requireScope(tabId), keyB64, field });
    notifySuccess('已删除字段');
    await afterWrite(tabId);
  } catch (e) {
    notifyError(e);
  }
}

export async function listAdd(tabId: string, keyB64: string, value: string) {
  try {
    await tauriInvoke('add_list_item_scoped', { scope: requireScope(tabId), keyB64, value });
    notifySuccess('已追加元素');
    await afterWrite(tabId);
  } catch (e) {
    notifyError(e);
  }
}

export async function listSet(tabId: string, keyB64: string, index: number, value: string) {
  try {
    await tauriInvoke('set_list_item_scoped', { scope: requireScope(tabId), keyB64, index, value });
    notifySuccess('已更新元素');
    await afterWrite(tabId);
  } catch (e) {
    notifyError(e);
  }
}

export async function listDelete(tabId: string, keyB64: string, value: string) {
  try {
    const n = await tauriInvoke<number>('delete_list_item_scoped', { scope: requireScope(tabId), keyB64, value, count: 1 });
    notifySuccess(n > 0 ? '已删除元素' : '未找到要删除的元素');
    await afterWrite(tabId);
  } catch (e) {
    notifyError(e);
  }
}

export async function setAdd(tabId: string, keyB64: string, value: string) {
  try {
    await tauriInvoke('add_set_member_scoped', { scope: requireScope(tabId), keyB64, value });
    notifySuccess('已添加成员');
    await afterWrite(tabId);
  } catch (e) {
    notifyError(e);
  }
}

export async function setDelete(tabId: string, keyB64: string, member: string) {
  try {
    const n = await tauriInvoke<number>('delete_set_member_scoped', { scope: requireScope(tabId), keyB64, member });
    notifySuccess(n > 0 ? '已删除成员' : '成员不存在');
    await afterWrite(tabId);
  } catch (e) {
    notifyError(e);
  }
}

export async function zsetAdd(tabId: string, keyB64: string, score: number, member: string) {
  try {
    await tauriInvoke('add_zset_member_scoped', { scope: requireScope(tabId), keyB64, score, member });
    notifySuccess('已添加成员');
    await afterWrite(tabId);
  } catch (e) {
    notifyError(e);
  }
}

export async function zsetDelete(tabId: string, keyB64: string, member: string) {
  try {
    const n = await tauriInvoke<number>('delete_zset_member_scoped', { scope: requireScope(tabId), keyB64, member });
    notifySuccess(n > 0 ? '已删除成员' : '成员不存在');
    await afterWrite(tabId);
  } catch (e) {
    notifyError(e);
  }
}

export async function runScopedCommand(tabId: string, command: string): Promise<string> {
  return await tauriInvoke<string>('execute_command_scoped', { scope: requireScope(tabId), command });
}

export async function loadSlowlog(tabId: string, includeArgs: boolean): Promise<SlowLogEntry[]> {
  return await tauriInvoke<SlowLogEntry[]>('slowlog_get', { scope: requireScope(tabId), count: 100, includeArgs });
}

// ─── Base64 工具（与后端原始字节互转） ─────────────────────────────────────────

export function b64EncodeUtf8(text: string): string {
  const bytes = new TextEncoder().encode(text);
  let bin = '';
  for (let i = 0; i < bytes.length; i += 1) bin += String.fromCharCode(bytes[i]);
  return btoa(bin);
}

export function b64DecodeUtf8(b64: string): Uint8Array {
  const bin = atob(b64);
  const out = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i += 1) out[i] = bin.charCodeAt(i);
  return out;
}

// ─── 内容搜索（Rust 取批 + Worker 匹配） ───────────────────────────────────────

let worker: Worker | null = null;
let workerReady = false;
let workerGen = 0;
let workerMode = 'text';
let workerQuery = '';
let workerPending: Map<number, { resolve: (v: number[]) => void; reject: (e: Error) => void; timer: number }> = new Map();
let batchSeq = 0;

function createWorker() {
  if (typeof Worker === 'undefined') return null;
  const w = new Worker(new URL('$lib/search/matcher.worker.ts', import.meta.url), { type: 'module' });
  w.onmessage = (ev: MessageEvent) => {
    const msg = ev.data;
    if (msg.type === 'result') {
      const p = workerPending.get(msg.seq);
      if (p) {
        workerPending.delete(msg.seq);
        clearTimeout(p.timer);
        if (msg.generation === workerGen) p.resolve(msg.matched as number[]);
        else p.resolve([]);
      }
    } else if (msg.type === 'error') {
      const p = workerPending.get(msg.seq);
      if (p) {
        workerPending.delete(msg.seq);
        clearTimeout(p.timer);
        p.reject(new Error(msg.message || 'Worker 匹配失败'));
      }
    }
  };
  w.onerror = () => {
    workerReady = false;
  };
  worker = w;
  workerReady = false;
  return w;
}

function terminateWorker() {
  for (const p of workerPending.values()) {
    clearTimeout(p.timer);
    p.reject(new Error('匹配 Worker 已重建'));
  }
  workerPending.clear();
  if (worker) {
    worker.terminate();
    worker = null;
  }
  workerReady = false;
}

function initWorker(generation: number, mode: string, query: string): Promise<void> {
  workerMode = mode;
  workerQuery = query;
  return new Promise((resolve, reject) => {
    if (!worker) createWorker();
    if (!worker) {
      reject(new Error('当前环境不支持 Web Worker'));
      return;
    }
    workerGen = generation;
    let settled = false;
    const timer = setTimeout(() => {
      if (!settled) {
        settled = true;
        reject(new Error('匹配 Worker 初始化超时'));
      }
    }, 2000);
    const w = worker;
    const onReady = (ev: MessageEvent) => {
      if (ev.data?.type === 'ready' && ev.data.generation === generation) {
        w.removeEventListener('message', onReady);
        if (!settled) {
          settled = true;
          clearTimeout(timer);
          workerReady = true;
          resolve();
        }
      }
    };
    w.addEventListener('message', onReady);
    w.postMessage({ type: 'init', generation, mode, query });
  });
}

async function workerMatch(generation: number, kind: string, rows: ContentRow[]): Promise<number[]> {
  const attempt = (): Promise<number[]> =>
    new Promise((resolve, reject) => {
      if (!worker || !workerReady) {
        reject(new Error('Worker 未就绪'));
        return;
      }
      const seq = ++batchSeq;
      const timer = window.setTimeout(() => {
        const p = workerPending.get(seq);
        if (p) {
          workerPending.delete(seq);
          p.reject(new Error('timeout'));
        }
      }, 1000);
      workerPending.set(seq, { resolve, reject, timer });
      worker.postMessage({ type: 'batch', generation, seq, kind, rows });
    });
  try {
    return await attempt();
  } catch (e) {
    if ((e as Error).message === 'timeout') {
      // 超时：终止并重建 Worker，不把未完成批次计为已检查；重试一次
      terminateWorker();
      createWorker();
      await initWorker(generation, workerMode, workerQuery);
      try {
        return await attempt();
      } catch (e2) {
        if ((e2 as Error).message === 'timeout') {
          throw new Error('内容匹配超时（单批超过 1 秒），已停止搜索并保留已确认命中');
        }
        throw e2;
      }
    }
    throw e;
  }
}

function stopSearchLocal(tabId: string) {
  const cur = get(dbTabs)[tabId];
  if (cur?.search) {
    patchSearch(tabId, cur.search.generation, { generation: cur.search.generation + 1, scanning: false, stopping: true });
  }
}

function isCurrentSearch(tabId: string, generation: number): boolean {
  return get(dbTabs)[tabId]?.search?.generation === generation;
}

/** 开始内容搜索；输入为空时只记录 UI 状态。 */
export async function startContentSearch(tabId: string, mode: 'text' | 'regex' | 'json', query: string) {
  const st = get(dbTabs)[tabId];
  const d = st?.detail;
  if (!st?.scope || !d) return;
  await stopContentSearch(tabId, true);
  const gen = (get(dbTabs)[tabId]?.search?.generation ?? 0) + 1;
  const q = query.trim();
  if (!q) {
    updateDbTab(tabId, { search: null });
    return;
  }
  const matcher = buildMatcher(mode, q);
  const base: ContentSearchUi = {
    generation: gen,
    sessionId: null,
    mode,
    query: q,
    scanning: false,
    stopping: false,
    startedAt: Date.now(),
    scanned: 0,
    hits: [],
    shown: 200,
    unchecked: 0,
    error: null,
    risky: matcher.risky,
    exhausted: false,
    note: null,
    serverPrefilter: false,
  };
  if (matcher.error) {
    updateDbTab(tabId, { search: { ...base, error: '正则表达式无效' } });
    return;
  }
  if (!matchesKind(d.keyType)) {
    updateDbTab(tabId, { search: { ...base, error: `类型 ${d.keyType} 不支持三模式内容搜索（String 仅在已加载预览内查找）` } });
    return;
  }
  updateDbTab(tabId, { search: { ...base, scanning: true } });
  const latest = get(dbTabs)[tabId];
  if (!latest || latest.search?.generation !== gen) return;
  try {
    await initWorker(gen, mode, q);
    if (!isCurrentSearch(tabId, gen)) return;
    const req: ContentRequest = {
      connectionId: st.scope.connectionId,
      connectionEpoch: st.scope.connectionEpoch,
      db: st.scope.db,
      tabId,
      generation: gen,
      keyB64: d.keyB64,
      kind: d.keyType,
      mode,
      query: q,
      globPattern: matcher.globPattern,
      scanPrefix: matcher.scanPrefix || undefined,
    };
    const sessionId = await tauriInvoke<string>('start_content_search', { req });
    if (!isCurrentSearch(tabId, gen)) {
      void tauriInvoke('stop_content_search', { sessionId }).catch(() => {});
      return;
    }
    patchSearch(tabId, gen, { sessionId, scanning: true });
    void pumpSearch(tabId, gen, sessionId, d.keyType, mode, q);
  } catch (e) {
    if (isCurrentSearch(tabId, gen)) {
      patchSearch(tabId, gen, { scanning: false, error: errorText(e) });
    }
  }
}

export function matchesKind(kind: string) {
  return ['hash', 'list', 'set', 'zset', 'stream', 'array'].includes(kind);
}

async function pumpSearch(tabId: string, generation: number, sessionId: string, kind: string, mode: string, query: string) {
  let seq = 0;
  let hitSeq = 0;
  try {
    while (isCurrentSearch(tabId, generation)) {
      const cur = get(dbTabs)[tabId];
      if (!cur?.search || cur.search.stopping) break;
      const batch = await tauriInvoke<ContentBatch>('read_content_batch', { sessionId, seq: ++seq });
      if (!isCurrentSearch(tabId, generation)) break;
      if (!batch.rows.length && batch.exhausted) {
        patchSearch(tabId, generation, { scanning: false, exhausted: true, scanned: cur.search.scanned + batch.scanned, unchecked: cur.search.unchecked + batch.unchecked, serverPrefilter: batch.serverPrefilter });
        break;
      }
      let matchedIdx: number[] = [];
      if (batch.rows.length) {
        try {
          matchedIdx = await workerMatch(generation, kind, batch.rows);
        } catch (e) {
          if (!isCurrentSearch(tabId, generation)) break;
          patchSearch(tabId, generation, {
            scanning: false,
            error: errorText(e),
            scanned: get(dbTabs)[tabId]?.search?.scanned ?? cur.search.scanned,
            unchecked: (get(dbTabs)[tabId]?.search?.unchecked ?? cur.search.unchecked) + batch.unchecked,
          });
          void tauriInvoke('stop_content_search', { sessionId }).catch(() => {});
          return;
        }
      }
      const s = get(dbTabs)[tabId]?.search;
      if (!s || s.generation !== generation) break;
      const hits = [...s.hits];
      for (const i of matchedIdx) {
        const row = batch.rows[i];
        if (row) hits.push({ ...row, hitSeq: ++hitSeq });
      }
      patchSearch(tabId, generation, {
        scanned: s.scanned + batch.scanned,
        hits,
        unchecked: s.unchecked + batch.unchecked,
        serverPrefilter: batch.serverPrefilter,
        ...(batch.exhausted ? { scanning: false, exhausted: true } : {}),
      });
      if (batch.exhausted) break;
      // 让出事件循环，保证停止按钮与 UI 交互可响应
      await new Promise((r) => setTimeout(r, 0));
    }
  } catch (e) {
    if (isCurrentSearch(tabId, generation)) {
      const s = get(dbTabs)[tabId]?.search;
      const stopping = !!s?.stopping;
      if (!stopping) {
        patchSearch(tabId, generation, { scanning: false, error: errorText(e) });
      } else if (s) {
        patchSearch(tabId, generation, { scanning: false, stopping: true });
      }
    }
  } finally {
    if (isCurrentSearch(tabId, generation)) {
      const s = get(dbTabs)[tabId]?.search;
      if (s?.scanning) patchSearch(tabId, generation, { scanning: false });
    }
  }
  void mode;
  void query;
}

/** 停止搜索：使当前代次失效、通知后端释放会话、保留已命中结果。 */
export async function stopContentSearch(tabId: string, hard = false) {
  const st = get(dbTabs)[tabId];
  const s = st?.search;
  if (!s) return;
  const sid = s.sessionId;
  void hard;
  patchSearch(tabId, s.generation, { generation: s.generation + 1, scanning: false, stopping: true });
  terminateWorker();
  if (sid) {
    try {
      await tauriInvoke('stop_content_search', { sessionId: sid });
    } catch {}
  }
}

export function clearContentSearch(tabId: string) {
  void stopContentSearch(tabId, true).then(() => updateDbTab(tabId, { search: null }));
}

export function showMoreHits(tabId: string) {
  const s = get(dbTabs)[tabId]?.search;
  if (!s) return;
  patchSearch(tabId, s.generation, { shown: s.shown + 200 });
}
