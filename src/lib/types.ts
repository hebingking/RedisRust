export interface ConnectionInfo {
  id: string;
  name: string;
  mode: string;
  url: string;
}

export interface ConnectionTab {
  id: string;
  name: string;
  /** 'standalone' | 'cluster' | 'sentinel' */
  mode: string;
  is_active: boolean;
  url: string;
  /** Selected logical database (0 for a cluster). */
  db?: number;
  /** Backend-enforced safe mode. */
  read_only?: boolean;
  tls?: boolean;
  ssh?: boolean;
}

/** Key counts per database for the DB switcher (`get_keyspace`). */
export interface KeyspaceInfo {
  current: number;
  databases: number;
  counts: { db: number; keys: number }[];
}

export interface ServerInfo {
  version: string;
  mode: string;
  connected_clients: string;
  used_memory_human: string;
  total_keys: string;
  uptime_in_seconds: string;
  nodes: number;
  ops_per_sec: string;
  role: string;
}

export interface KeyEntry {
  name: string;
  key_type: string;
}

export type SearchMode = 'contains' | 'prefix' | 'exact';

export interface ScanResult {
  cursor: string;
  keys: KeyEntry[];
}

export interface HashField {
  field: string;
  value: string;
}

export interface ZSetMember {
  member: string;
  score: number;
}

export type KeyValueData =
  | { type: 'String'; data: string }
  | { type: 'Hash'; data: HashField[] }
  | { type: 'List'; data: string[] }
  | { type: 'Set'; data: string[] }
  | { type: 'ZSet'; data: ZSetMember[] }
  | { type: 'Stream'; data: StreamData }
  | { type: 'Unknown'; data: string };

// ─── Streams ────────────────────────────────────────────────────────────────

export interface StreamEntry {
  id: string;
  /** Field/value pairs in insertion order (a field may repeat). */
  fields: [string, string][];
}

export interface StreamGroup {
  name: string;
  name_b64: string;
  consumers: number;
  pending: number;
  last_delivered_id: string;
  /** Redis 7+ only. */
  entries_read: number | null;
  /** Redis 7+ only; null when unknown. */
  lag: number | null;
}

export interface StreamConsumer {
  name: string;
  name_b64: string;
  pending: number;
  idle_ms: number | null;
  inactive_ms: number | null;
}

export interface PendingMessage {
  id: string;
  consumer: string;
  idle_ms: number;
  deliveries: number;
}

export interface PendingPage {
  rows: PendingMessage[];
  next_start: string | null;
}

export interface StreamData {
  length: number;
  group_count: number | null;
  first_id: string | null;
  last_id: string | null;
  last_generated_id: string | null;
  groups: StreamGroup[];
  /** Newest first. */
  entries: StreamEntry[];
  /** Pass as `before` to load older entries; null when the oldest is loaded. */
  next_before: string | null;
}

export interface StreamPage {
  entries: StreamEntry[];
  next_before: string | null;
}

// ─── Memory analysis ────────────────────────────────────────────────────────

export interface MemoryAnalysisOptions {
  pattern: string;
  delimiter: string;
  max_depth: number;
  top_n: number;
  gentle: boolean;
  /** Group numeric / UUID / long-hex segments as `*`. */
  group_ids: boolean;
}

export interface MemoryTypeStat {
  key_type: string;
  keys: number;
  bytes: number;
}

export interface MemoryTreeNode {
  name: string;
  prefix: string;
  /** SCAN pattern for the keys of this node, when one exists. */
  pattern: string | null;
  kind: 'prefix' | 'other' | 'keys';
  keys: number;
  bytes: number;
  no_ttl: number;
  /** Biggest memory first. */
  types: MemoryTypeStat[];
  children: MemoryTreeNode[];
}

export interface MemoryBigKey {
  key: string;
  bytes: number;
  key_type: string;
  no_ttl: boolean;
  node: string;
}

export interface MemoryAnalysisReport {
  job: number;
  options: MemoryAnalysisOptions;
  scanned: number;
  total: number;
  analysed: number;
  vanished: number;
  bytes: number;
  elapsed_ms: number;
  nodes: string[];
  root: MemoryTreeNode;
  top_keys: MemoryBigKey[];
  folded_keys: number;
  tree_nodes: number;
  complete: boolean;
  cancelled: boolean;
  errors: string[];
}

export interface MemoryAnalysisProgress {
  job: number;
  scanned: number;
  total: number;
  bytes: number;
  vanished: number;
  elapsed_ms: number;
  nodes_done: number;
  nodes_total: number;
  done: boolean;
  cancelled: boolean;
  error: string | null;
}

export interface KeyDetail {
  key: string;
  key_type: string;
  ttl: number;
  value: KeyValueData;
  size: number;
  /** Only part of the value was loaded (large string / collection). */
  truncated: boolean;
}

/** TLS (`rediss://`). Certificate paths are files on this machine, read by the backend. */
export interface TlsSettings {
  enabled: boolean;
  /** Accept any certificate (insecure). */
  skipVerify?: boolean;
  caFile?: string;
  certFile?: string;
  keyFile?: string;
}

/** SSH local forward. The password / key passphrase lives in the keychain as `<id>__ssh`. */
export interface SshSettings {
  enabled: boolean;
  host: string;
  port?: number;
  username: string;
  authMethod: 'password' | 'key';
  privateKeyPath?: string;
  /** True when an SSH password / passphrase is stored in the keychain. */
  hasSecret?: boolean;
}

/** Sentinel: the connection's host list is the sentinel list. Password in the keychain as `<id>__sentinel`. */
export interface SentinelSettings {
  enabled: boolean;
  masterName: string;
  username?: string;
  hasPassword?: boolean;
}

export type ConnColor = 'none' | 'red' | 'orange' | 'yellow' | 'green' | 'blue' | 'purple';

export interface SavedConnection {
  id: string;
  name: string;
  url: string;
  username?: string;
  /** True when a password is stored in the OS keychain for this connection. */
  hasPassword?: boolean;
  /** Legacy plain-text password (pre-keychain). Migrated away on startup; never written anymore. */
  password?: string;
  color?: ConnColor;
  /** Safe mode: the backend refuses every write on this connection. */
  readOnly?: boolean;
  /** Default logical database (standalone / sentinel). */
  db?: number;
  tls?: TlsSettings;
  ssh?: SshSettings;
  sentinel?: SentinelSettings;
  lastUsedAt?: number;
  /** RedisRust：连接分组与环境标签（本地元数据）。 */
  group?: string;
  envTag?: 'dev' | 'test' | 'prod' | 'none';
  /** RedisRust：DB 别名（键为 DB 编号字符串）。 */
  dbAliases?: Record<string, string>;
}

// ─── RedisRust 作用域化接口类型 ────────────────────────────────────────────────

export interface Scope {
  connectionId: string;
  connectionEpoch: string;
  db: number;
}

export interface DbCount {
  db: number;
  keys: number;
  expires: number | null;
}

export interface DatabasesInfo {
  current: number;
  configured: number | null;
  databasesKnown: boolean;
  discovered: DbCount[];
  cluster: boolean;
  mode: string;
  observedAt: string;
}

export interface InstanceOverview {
  version: string;
  mode: string;
  role: string;
  usedMemory: number;
  usedMemoryRss: number;
  maxMemory: number;
  connectedClients: number;
  uptimeSeconds: number;
  dbSize: number;
  nodes: number;
  observedAt: string;
}

export interface SlowLogEntry {
  id: number;
  timestamp: number;
  durationMicros: number;
  argCount: number;
  args: string[];
}

export interface Metric {
  state: 'ok' | 'pending' | 'missing' | 'denied' | 'unsupported' | 'changed' | 'error';
  value?: string;
  reason?: string;
}

export interface KeyMeta {
  keyB64: string;
  displayName: string;
  keyType: string | null;
  nameBytes: string;
  logical: Metric;
  unit: string;
  memoryBytes: Metric;
  pttlMs: Metric;
  observedAt: string;
}

export interface BrowseKey {
  keyB64: string;
  displayName: string;
  keyType: string;
}

export interface BrowseResult {
  cursor: string;
  keys: BrowseKey[];
  scanned: number;
  exhausted: boolean;
}

export interface ArrayItem {
  index: number;
  value: string;
}

export type ScopedKeyValueData =
  | { type: 'String'; data: string }
  | { type: 'Hash'; data: HashField[] }
  | { type: 'List'; data: string[] }
  | { type: 'Set'; data: string[] }
  | { type: 'ZSet'; data: ZSetMember[] }
  | { type: 'Stream'; data: StreamData }
  | { type: 'Array'; data: ArrayItem[] }
  | { type: 'Unknown'; data: string };

export interface ScopedKeyDetail {
  keyB64: string;
  displayName: string;
  keyType: string;
  pttlMs: string;
  nameBytes: number;
  memoryBytes: number | null;
  logicalValue: string | null;
  unit: string;
  size: number;
  truncated: boolean;
  value: ScopedKeyValueData;
  observedAt: string;
  note: string | null;
}

// ─── 内容搜索 ────────────────────────────────────────────────────────────────

export interface ContentRow {
  index?: number;
  id?: string;
  field?: string;
  value?: string;
  member?: string;
  score?: string;
  fields?: [string, string][];
}

export interface ContentRequest {
  connectionId: string;
  connectionEpoch: string;
  db: number;
  tabId: string;
  generation: number;
  keyB64: string;
  kind: string;
  mode: 'text' | 'regex' | 'json';
  query: string;
  minId?: string;
  maxId?: string;
  ascending?: boolean;
  globPattern?: string;
  scanPrefix?: string;
}

export interface ContentBatch {
  bytes: number;
  hitBytes: number;
  seq: number;
  rows: ContentRow[];
  scanned: number;
  exhausted: boolean;
  serverPrefilter: boolean;
  unchecked: number;
}

// ─── 内存分析 ────────────────────────────────────────────────────────────────

export interface AnalysisRequest {
  connectionId: string;
  connectionEpoch: string;
  dbs: number[];
  mode: 'memory' | 'full';
  pattern: string;
  commandsPerSecond: number;
  topN: number;
  samples: number;
  delimiter: string;
  maxDepth: number;
  groupIds: boolean;
  persistIndex: boolean;
  latencyThresholdMs?: number;
  memoryBudgetBytes?: number;
}

export interface TypeStat {
  key_type: string;
  keys: number;
  bytes: number;
}

export interface TreeNode {
  name: string;
  prefix: string;
  pattern: string | null;
  kind: 'prefix' | 'keys' | 'other';
  keys: number;
  bytes: number;
  no_ttl: number;
  types: TypeStat[];
  children: TreeNode[];
}

export interface BigKey {
  key: string;
  keyB64: string;
  bytes: number;
  keyType: string;
  noTtl: boolean;
  node: string;
}

export interface DbReport {
  db: number;
  state: string;
  scanned: number;
  unique: number;
  measured: number;
  vanished: number;
  failed: number;
  bytes: number;
  totalAtStart: number | null;
  startedAt: string | null;
  finishedAt: string | null;
  elapsedMs: number;
  rate: number;
  memoryComplete: boolean;
  countComplete: boolean;
  detailComplete: boolean;
  tree: TreeNode | null;
  topKeys: BigKey[];
  errors: string[];
  indexAvailable: boolean;
  note: string | null;
}

export interface AnalysisProgress {
  jobId: number;
  seq: number;
  db: number;
  scanned: number;
  unique: number;
  measured: number;
  vanished: number;
  failed: number;
  bytes: number;
  state: string;
  elapsedMs: number;
  rate: number;
  totalAtStart: number | null;
  queue: number[];
  currentDb: number | null;
  note: string | null;
  done: boolean;
  error: string | null;
}

export interface AnalysisSnapshot {
  jobId: number;
  state: string;
  mode: string;
  connectionId: string;
  dbs: DbReport[];
  queue: number[];
  currentDb: number | null;
  startedAt: string | null;
  finishedAt: string | null;
  error: string | null;
}

export interface DetailRow {
  keyB64: string;
  displayName: string;
  keyType: string;
  noTtl: boolean;
  pttlMs: string;
  logical: string;
  unit: string;
  memoryBytes: string;
}

export interface DetailPage {
  rows: DetailRow[];
  nextToken: string | null;
  totalMatched: number;
  totalBytes: number;
}

export interface ExportResult {
  path: string;
  rows: number;
}

export interface SavedWorkspaceTab {
  id: string;
  kind: string;
  connectionId?: string;
  db?: number;
  title?: string;
  pinned?: boolean;
}
