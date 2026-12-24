//! 多 DB 内存分析：父任务管理所选 DB 子任务（默认顺序执行），每个任务绑定
//! `connectionId + connectionEpoch + db`，使用专用连接、限速与独立探测连接。
//!
//! - 仅统计内存（memory）：去重 + 分类型数量 + 前缀树 + Top N。
//! - 完整明细（full）：额外建立本地可分页索引（默认 redb 临时文件），支持排序、筛选、CSV 导出。
//! - 资源预算：初始 SCAN COUNT 500、Pipeline ≤128 条命令、每个 DB 一个在途批次、
//!   默认每秒 2000 条后台命令（重试也计费）、进度最多每 250ms 推送一次。

use crate::redis_client::{open_scope_probe, resolve_scoped_parts, RedisState, ScopeCtx};
use redis::aio::{ConnectionLike, MultiplexedConnection};
use redis::Value;
use redb::ReadableTable;
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter, State};
use tokio::sync::Notify;

pub const EVENT: &str = "analysis-progress";

const MAX_CHILDREN: usize = 300;
const MAX_TREE_NODES: usize = 20_000;
const MAX_DEPTH: usize = 8;
const MAX_TOP_N: usize = 1_000;
const PROGRESS_EVERY: Duration = Duration::from_millis(250);
const SCAN_COUNT: usize = 500;
const MAX_PIPE_CMDS: usize = 128;
/// 第一轮每 Key 3 条命令（TYPE / MEMORY USAGE / PTTL）→ 每批 42 个 Key = 126 条命令。
const META_CHUNK: usize = 42;
const LOGICAL_CHUNK: usize = MAX_PIPE_CMDS;
const DEFAULT_CMD_RATE: u32 = 2_000;
const DEFAULT_MEMORY_BUDGET: u64 = 128 * 1024 * 1024;

const TYPES: [&str; 8] = ["string", "hash", "list", "set", "zset", "stream", "array", "other"];

fn type_idx(t: &str) -> u8 {
    TYPES.iter().position(|x| *x == t).unwrap_or(TYPES.len() - 1) as u8
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

// ─── 聚合结构（前缀树 / Top N） ───────────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct Sample {
    pub key: Vec<u8>,
    pub bytes: u64,
    pub ty: u8,
    pub no_ttl: bool,
}

#[derive(Default, Clone, Copy, Debug)]
struct Stats {
    keys: u64,
    bytes: u64,
    no_ttl: u64,
    type_keys: [u64; 8],
    type_bytes: [u64; 8],
}

impl Stats {
    fn add(&mut self, s: &Sample) {
        self.keys += 1;
        self.bytes += s.bytes;
        self.no_ttl += s.no_ttl as u64;
        self.type_keys[s.ty as usize] += 1;
        self.type_bytes[s.ty as usize] += s.bytes;
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Prefix,
    Other,
}

struct Node {
    name: String,
    glob: Option<String>,
    kind: Kind,
    stats: Stats,
    direct: Stats,
    children: HashMap<String, u32>,
    other: Option<u32>,
}

impl Node {
    fn new(name: String, glob: Option<String>, kind: Kind) -> Self {
        Self { name, glob, kind, stats: Stats::default(), direct: Stats::default(), children: HashMap::new(), other: None }
    }
}

pub struct PrefixTree {
    nodes: Vec<Node>,
    delimiter: Vec<u8>,
    max_depth: usize,
    group_ids: bool,
    max_children: usize,
    max_nodes: usize,
}

fn escape_glob(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if matches!(c, '*' | '?' | '[' | ']' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

pub fn is_id_like(seg: &[u8]) -> bool {
    if seg.is_empty() {
        return false;
    }
    if seg.iter().all(u8::is_ascii_digit) {
        return true;
    }
    if seg.len() == 36
        && seg
            .iter()
            .enumerate()
            .all(|(i, b)| if matches!(i, 8 | 13 | 18 | 23) { *b == b'-' } else { b.is_ascii_hexdigit() })
    {
        return true;
    }
    seg.len() >= 16 && seg.iter().all(u8::is_ascii_hexdigit) && seg.iter().any(u8::is_ascii_digit)
}

fn find(hay: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if needle.is_empty() || from >= hay.len() {
        return None;
    }
    if needle.len() == 1 {
        return hay[from..].iter().position(|b| *b == needle[0]).map(|p| p + from);
    }
    hay[from..].windows(needle.len()).position(|w| w == needle).map(|p| p + from)
}

impl PrefixTree {
    pub fn new(delimiter: &str, max_depth: usize, group_ids: bool) -> Self {
        Self::with_limits(delimiter, max_depth, group_ids, MAX_CHILDREN, MAX_TREE_NODES)
    }

    pub fn with_limits(delimiter: &str, max_depth: usize, group_ids: bool, max_children: usize, max_nodes: usize) -> Self {
        Self {
            nodes: vec![Node::new(String::new(), Some(String::new()), Kind::Prefix)],
            delimiter: delimiter.as_bytes().to_vec(),
            max_depth,
            group_ids,
            max_children,
            max_nodes,
        }
    }

    fn child(&mut self, parent: usize, seg: &[u8]) -> usize {
        let name: std::borrow::Cow<str> = if self.group_ids && is_id_like(seg) {
            std::borrow::Cow::Borrowed("*")
        } else {
            String::from_utf8_lossy(seg)
        };
        if let Some(&i) = self.nodes[parent].children.get(name.as_ref()) {
            return i as usize;
        }
        if self.nodes[parent].children.len() < self.max_children && self.nodes.len() < self.max_nodes {
            let glob = self.nodes[parent].glob.as_ref().map(|g| {
                format!("{}{}{}", g, escape_glob(&name), String::from_utf8_lossy(&self.delimiter))
            });
            let idx = self.nodes.len();
            let name = name.into_owned();
            self.nodes.push(Node::new(name.clone(), glob, Kind::Prefix));
            self.nodes[parent].children.insert(name, idx as u32);
            return idx;
        }
        if let Some(o) = self.nodes[parent].other {
            return o as usize;
        }
        let idx = self.nodes.len();
        self.nodes.push(Node::new("(other)".into(), None, Kind::Other));
        self.nodes[parent].other = Some(idx as u32);
        idx
    }

    pub fn insert(&mut self, s: &Sample) {
        let mut cur = 0usize;
        self.nodes[0].stats.add(s);
        let mut pos = 0usize;
        for _ in 0..self.max_depth {
            let Some(end) = find(&s.key, &self.delimiter, pos) else { break };
            let next = self.child(cur, &s.key[pos..end]);
            cur = next;
            self.nodes[cur].stats.add(s);
            if self.nodes[cur].kind == Kind::Other {
                return;
            }
            pos = end + self.delimiter.len();
        }
        self.nodes[cur].direct.add(s);
    }

    fn report_node(&self, idx: usize, is_root: bool) -> TreeNode {
        let n = &self.nodes[idx];
        let delim = String::from_utf8_lossy(&self.delimiter);
        let prefix = n.glob.clone().unwrap_or_default();
        let mut children: Vec<TreeNode> = n.children.values().map(|&c| self.report_node(c as usize, false)).collect();
        if let Some(o) = n.other {
            children.push(self.report_node(o as usize, false));
        }
        if n.direct.keys > 0 && (is_root || !children.is_empty()) {
            let label = if is_root {
                "(no prefix)".to_string()
            } else {
                format!("(keys directly under {}{})", n.name, delim)
            };
            children.push(TreeNode::from_stats(label, prefix.clone(), None, "keys", &n.direct, Vec::new()));
        }
        children.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.name.cmp(&b.name)));
        let kind = match n.kind {
            Kind::Prefix => "prefix",
            Kind::Other => "other",
        };
        let pattern = n.glob.as_ref().map(|g| format!("{}*", g));
        TreeNode::from_stats(n.name.clone(), prefix, pattern, kind, &n.stats, children)
    }

    pub fn report(&self) -> TreeNode {
        self.report_node(0, true)
    }
}

/// (bytes, key, type index, no TTL)，按内存降序；平局按原始 Key 字节升序。
type Ranked = (u64, Reverse<Vec<u8>>, u8, bool);

pub struct TopKeys {
    n: usize,
    heap: BinaryHeap<Reverse<Ranked>>,
}

impl TopKeys {
    pub fn new(n: usize) -> Self {
        Self { n, heap: BinaryHeap::with_capacity(n + 1) }
    }

    pub fn offer(&mut self, s: &Sample) {
        // 排序键：内存降序；平局按原始 Key 字节升序（较小的 Key 更优）。
        let item = (s.bytes, Reverse(s.key.clone()), s.ty, s.no_ttl);
        if self.heap.len() < self.n {
            self.heap.push(Reverse(item));
        } else if let Some(Reverse(min)) = self.heap.peek() {
            if item > *min {
                self.heap.pop();
                self.heap.push(Reverse(item));
            }
        }
    }

    pub fn sorted(&self) -> Vec<BigKey> {
        let mut v: Vec<BigKey> = self
            .heap
            .iter()
            .map(|Reverse((bytes, key, ty, no_ttl))| BigKey {
                key: super::scope::display_bytes(&key.0),
                key_b64: super::scope::b64_encode(&key.0),
                bytes: *bytes,
                key_type: TYPES[*ty as usize],
                no_ttl: *no_ttl,
                node: String::new(),
            })
            .collect();
        v.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.key.as_bytes().cmp(b.key.as_bytes())));
        v
    }
}

// ─── 报告类型 ────────────────────────────────────────────────────────────────

#[derive(Serialize, Clone, Debug)]
pub struct TypeStat {
    pub key_type: &'static str,
    pub keys: u64,
    pub bytes: u64,
}

#[derive(Serialize, Clone, Debug)]
pub struct TreeNode {
    pub name: String,
    pub prefix: String,
    pub pattern: Option<String>,
    pub kind: &'static str,
    pub keys: u64,
    pub bytes: u64,
    pub no_ttl: u64,
    pub types: Vec<TypeStat>,
    pub children: Vec<TreeNode>,
}

impl TreeNode {
    fn from_stats(name: String, prefix: String, pattern: Option<String>, kind: &'static str, s: &Stats, children: Vec<TreeNode>) -> Self {
        let mut types: Vec<TypeStat> = (0..TYPES.len())
            .filter(|&i| s.type_keys[i] > 0)
            .map(|i| TypeStat { key_type: TYPES[i], keys: s.type_keys[i], bytes: s.type_bytes[i] })
            .collect();
        types.sort_by(|a, b| b.bytes.cmp(&a.bytes));
        Self { name, prefix, pattern, kind, keys: s.keys, bytes: s.bytes, no_ttl: s.no_ttl, types, children }
    }
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct BigKey {
    pub key: String,
    pub key_b64: String,
    pub bytes: u64,
    pub key_type: &'static str,
    pub no_ttl: bool,
    pub node: String,
}

// ─── 请求与快照 ──────────────────────────────────────────────────────────────

fn d_delimiter() -> String {
    ":".into()
}
fn d_depth() -> usize {
    3
}
fn d_true() -> bool {
    true
}
fn d_rate() -> u32 {
    DEFAULT_CMD_RATE
}
fn d_top() -> usize {
    100
}
fn d_samples() -> u32 {
    5
}

#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct AnalysisRequest {
    pub connection_id: String,
    pub connection_epoch: String,
    #[serde(default)]
    pub dbs: Vec<i64>,
    /// 'memory' | 'full'
    pub mode: String,
    #[serde(default)]
    pub pattern: String,
    #[serde(default = "d_rate")]
    pub commands_per_second: u32,
    #[serde(default = "d_top")]
    pub top_n: usize,
    #[serde(default = "d_samples")]
    pub samples: u32,
    #[serde(default = "d_delimiter")]
    pub delimiter: String,
    #[serde(default = "d_depth")]
    pub max_depth: usize,
    #[serde(default = "d_true")]
    pub group_ids: bool,
    #[serde(default = "d_true")]
    pub persist_index: bool,
    #[serde(default)]
    pub latency_threshold_ms: Option<u64>,
    #[serde(default)]
    pub memory_budget_bytes: Option<u64>,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct DbReport {
    pub db: i64,
    pub state: String,
    pub scanned: u64,
    pub unique: u64,
    pub measured: u64,
    pub vanished: u64,
    pub failed: u64,
    pub bytes: u64,
    pub total_at_start: Option<u64>,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub elapsed_ms: u64,
    pub rate: f64,
    pub memory_complete: bool,
    pub count_complete: bool,
    pub detail_complete: bool,
    pub tree: Option<TreeNode>,
    pub top_keys: Vec<BigKey>,
    pub errors: Vec<String>,
    pub index_available: bool,
    pub note: Option<String>,
}

#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct AnalysisProgress {
    pub job_id: u64,
    pub seq: u64,
    pub db: i64,
    pub scanned: u64,
    pub unique: u64,
    pub measured: u64,
    pub vanished: u64,
    pub failed: u64,
    pub bytes: u64,
    pub state: String,
    pub elapsed_ms: u64,
    pub rate: f64,
    pub total_at_start: Option<u64>,
    pub queue: Vec<i64>,
    pub current_db: Option<i64>,
    pub note: Option<String>,
    pub done: bool,
    pub error: Option<String>,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct AnalysisSnapshot {
    pub job_id: u64,
    pub state: String,
    pub mode: String,
    pub connection_id: String,
    pub dbs: Vec<DbReport>,
    pub queue: Vec<i64>,
    pub current_db: Option<i64>,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub error: Option<String>,
}

// ─── 本地临时索引 ─────────────────────────────────────────────────────────────

const TBL_SEEN: redb::TableDefinition<&[u8], ()> = redb::TableDefinition::new("seen");
const TBL_SORTED: redb::TableDefinition<&[u8], &[u8]> = redb::TableDefinition::new("sorted");

#[derive(Clone, Debug)]
struct RawRecord {
    key: Vec<u8>,
    bytes: u64,
    ty: u8,
    no_ttl: bool,
    pttl_ms: i64,
    logical: i64,
}

fn sorted_key(bytes: u64, key: &[u8]) -> Vec<u8> {
    let mut k = Vec::with_capacity(8 + key.len());
    k.extend_from_slice(&(!bytes).to_be_bytes());
    k.extend_from_slice(key);
    k
}

fn encode_record_value(r: &RawRecord) -> [u8; 18] {
    let mut v = [0u8; 18];
    v[0] = r.ty;
    v[1] = r.no_ttl as u8;
    v[2..10].copy_from_slice(&r.pttl_ms.to_le_bytes());
    v[10..18].copy_from_slice(&r.logical.to_le_bytes());
    v
}

fn decode_sorted(k: &[u8], v: &[u8]) -> Option<RawRecord> {
    if k.len() < 8 || v.len() < 18 {
        return None;
    }
    let bytes = !u64::from_be_bytes(k[..8].try_into().ok()?);
    let key = k[8..].to_vec();
    let ty = v[0];
    let no_ttl = v[1] != 0;
    let pttl_ms = i64::from_le_bytes(v[2..10].try_into().ok()?);
    let logical = i64::from_le_bytes(v[10..18].try_into().ok()?);
    Some(RawRecord { key, bytes, ty, no_ttl, pttl_ms, logical })
}

enum IndexStore {
    Redb(Arc<redb::Database>),
    Memory(StdMutex<Vec<RawRecord>>),
}

fn walk_index(store: &IndexStore, mut f: impl FnMut(&RawRecord) -> bool) {
    match store {
        IndexStore::Redb(db) => {
            let Ok(txn) = db.begin_read() else { return };
            let Ok(table) = txn.open_table(TBL_SORTED) else { return };
            if let Ok(iter) = table.iter() {
                for item in iter.flatten() {
                    let (k, v) = item;
                    if let Some(rec) = decode_sorted(k.value(), v.value()) {
                        if !f(&rec) {
                            break;
                        }
                    }
                }
            }
        }
        IndexStore::Memory(m) => {
            if let Ok(guard) = m.lock() {
                for rec in guard.iter() {
                    if !f(rec) {
                        break;
                    }
                }
            }
        }
    }
}

// ─── 采样解析 ────────────────────────────────────────────────────────────────

struct SampledKey {
    rec: RawRecord,
    memory_ok: bool,
    vanished: bool,
    failed: bool,
    detail_failed: bool,
}

fn val_type(v: &Value) -> String {
    match v {
        Value::SimpleString(s) => s.clone(),
        Value::BulkString(b) => String::from_utf8_lossy(b).into_owned(),
        _ => String::new(),
    }
}

fn err_text(v: &Value) -> Option<String> {
    match v {
        Value::ServerError(e) => Some(format!("{} {}", e.code(), e.details().unwrap_or("")).trim().to_string()),
        _ => None,
    }
}

fn is_fatal_memory(msg: &str) -> bool {
    let l = msg.to_lowercase();
    l.contains("noperm") || l.contains("unknown command") || l.contains("unknown subcommand")
}

fn is_wrongtype(msg: &str) -> bool {
    msg.to_lowercase().contains("wrongtype")
}

/// 对一批 Key 做两轮 Pipeline 采样。返回 Err 表示整批样本失效（重试也计费）。
async fn sample_keys(
    con: &MultiplexedConnection,
    keys: &[Vec<u8>],
    samples: u32,
    ctl: &JobCtl,
) -> Result<Vec<SampledKey>, String> {
    let mut out: Vec<SampledKey> = Vec::with_capacity(keys.len());
    for chunk in keys.chunks(META_CHUNK) {
        let memory_on = ctl.memory_enabled.load(Ordering::SeqCst);
        let cmds_per_key = if memory_on { 3 } else { 2 };
        ctl.acquire((chunk.len() * cmds_per_key) as u64).await;
        let mut pipe = redis::pipe();
        for k in chunk {
            pipe.cmd("TYPE").arg(k.as_slice());
            pipe.cmd("PTTL").arg(k.as_slice());
            if memory_on {
                pipe.cmd("MEMORY").arg("USAGE").arg(k.as_slice()).arg("SAMPLES").arg(samples);
            }
        }
        let replies = match con.clone().req_packed_commands(&pipe, 0, chunk.len() * cmds_per_key).await {
            Ok(r) => r,
            Err(e) => return Err(format!("类型/内存查询失败：{}", e)),
        };
        struct Stage {
            key: Vec<u8>,
            ty: String,
            pttl: i64,
            memory: Option<i64>,
            memory_ok: bool,
            vanished: bool,
            failed: bool,
        }
        let mut stages: Vec<Stage> = Vec::with_capacity(chunk.len());
        for (i, k) in chunk.iter().enumerate() {
            let base = i * cmds_per_key;
            if let Some(msg) = err_text(&replies[base]) {
                return Err(format!("TYPE 失败：{}", msg));
            }
            let ty = val_type(&replies[base]);
            let pttl_reply = &replies[base + 1];
            let mut pttl = -1i64;
            let mut vanished = false;
            if let Some(msg) = err_text(pttl_reply) {
                if msg.to_lowercase().contains("noperm") {
                    return Err("当前用户没有 PTTL 权限（ACL）".to_string());
                }
            } else {
                pttl = redis::from_redis_value::<i64>(pttl_reply).unwrap_or(-1);
            }
            let mut memory: Option<i64> = None;
            let mut memory_ok = false;
            if memory_on {
                let mem_reply = &replies[base + 2];
                if let Some(msg) = err_text(mem_reply) {
                    if is_fatal_memory(&msg) {
                        ctl.memory_enabled.store(false, Ordering::SeqCst);
                        if let Ok(mut n) = ctl.note.lock() {
                            *n = Some(format!(
                                "服务器不支持或无权限执行 MEMORY USAGE（{}），已跳过内存测量并保留数量/长度统计",
                                msg
                            ));
                        }
                    } else {
                        return Err(format!("MEMORY USAGE 失败：{}", msg));
                    }
                } else {
                    match redis::from_redis_value::<i64>(mem_reply) {
                        Ok(n) if n >= 0 => {
                            memory = Some(n);
                            memory_ok = true;
                        }
                        _ => {
                            if matches!(mem_reply, Value::Nil) {
                                vanished = true;
                            }
                        }
                    }
                }
            }
            if ty == "none" || ty.is_empty() {
                vanished = true;
            }
            if pttl == -2 {
                vanished = true;
            }
            let failed = !vanished && ty != "none" && !ty.is_empty() && memory_on && !memory_ok && memory.is_none();
            stages.push(Stage { key: k.clone(), ty, pttl, memory, memory_ok, vanished, failed });
        }

        // 第二轮：按类型的逻辑大小
        let need_logical: Vec<usize> = stages
            .iter()
            .enumerate()
            .filter(|(_, s)| !s.vanished && matches!(s.ty.as_str(), "string" | "hash" | "list" | "set" | "zset" | "stream" | "array"))
            .map(|(i, _)| i)
            .collect();
        let mut logical_vals: HashMap<usize, i64> = HashMap::new();
        let mut logical_fail: HashMap<usize, String> = HashMap::new();
        for lchunk in need_logical.chunks(LOGICAL_CHUNK) {
            ctl.acquire(lchunk.len() as u64).await;
            let mut lpipe = redis::pipe();
            for &i in lchunk {
                let s = &stages[i];
                let cmd_name = match s.ty.as_str() {
                    "string" => "STRLEN",
                    "hash" => "HLEN",
                    "list" => "LLEN",
                    "set" => "SCARD",
                    "zset" => "ZCARD",
                    "stream" => "XLEN",
                    "array" => "ARLEN",
                    _ => "PING",
                };
                lpipe.cmd(cmd_name).arg(s.key.as_slice());
            }
            let lreplies = match con.clone().req_packed_commands(&lpipe, 0, lchunk.len()).await {
                Ok(r) => r,
                Err(e) => return Err(format!("逻辑长度查询失败：{}", e)),
            };
            for (j, &i) in lchunk.iter().enumerate() {
                let reply = &lreplies[j];
                if let Some(msg) = err_text(reply) {
                    logical_fail.insert(i, msg);
                } else {
                    match redis::from_redis_value::<i64>(reply) {
                        Ok(n) if n >= 0 => {
                            logical_vals.insert(i, n);
                        }
                        _ => {
                            logical_fail.insert(i, "逻辑长度返回为空".to_string());
                        }
                    }
                }
            }
        }

        for (i, s) in stages.into_iter().enumerate() {
            if s.vanished {
                out.push(SampledKey {
                    rec: RawRecord { key: s.key, bytes: 0, ty: type_idx(&s.ty), no_ttl: false, pttl_ms: -2, logical: -1 },
                    memory_ok: false,
                    vanished: true,
                    failed: false,
                    detail_failed: false,
                });
                continue;
            }
            let bytes = s.memory.unwrap_or(0).max(0) as u64;
            let mut logical = logical_vals.get(&i).copied().unwrap_or(-1);
            let mut detail_failed = false;
            let mut failed = s.failed;
            let mut ty_idx = type_idx(&s.ty);
            if let Some(msg) = logical_fail.get(&i) {
                if is_wrongtype(msg) {
                    // WRONGTYPE：重查一次 TYPE 后标变化
                    let mut recheck = con.clone();
                    let retyped: String = redis::cmd("TYPE")
                        .arg(s.key.as_slice())
                        .query_async::<Value>(&mut recheck)
                        .await
                        .map(|v| val_type(&v))
                        .unwrap_or_default();
                    if !retyped.is_empty() && retyped != "none" && retyped != s.ty {
                        ty_idx = type_idx(&retyped);
                        failed = true;
                    }
                }
                logical = -1;
                detail_failed = true;
            }
            out.push(SampledKey {
                rec: RawRecord { key: s.key, bytes, ty: ty_idx, no_ttl: s.pttl == -1, pttl_ms: s.pttl, logical },
                memory_ok: s.memory_ok,
                vanished: false,
                failed,
                detail_failed,
            });
        }
    }
    Ok(out)
}

async fn scan_page(con: &mut MultiplexedConnection, cursor: u64, pattern: &str) -> Result<(u64, Vec<Vec<u8>>), String> {
    let mut cmd = redis::cmd("SCAN");
    cmd.arg(cursor);
    if pattern != "*" {
        cmd.arg("MATCH").arg(pattern);
    }
    cmd.arg("COUNT").arg(SCAN_COUNT);
    cmd.query_async(con).await.map_err(|e| e.to_string())
}

// ─── 任务控制 ────────────────────────────────────────────────────────────────

struct RateState {
    window: Instant,
    used: u64,
}

struct JobCtl {
    stop: AtomicU8, // 0 running, 1 cancelled
    paused: AtomicBool,
    /// 内存查询被全局拒绝（NOPERM/未知命令）时置 false，跳过后续 MEMORY 命令。
    memory_enabled: AtomicBool,
    note: StdMutex<Option<String>>,
    notify: Notify,
    rate: tokio::sync::Mutex<RateState>,
    limit_per_sec: u64,
    slow_down: AtomicBool,
}

impl JobCtl {
    fn new(limit_per_sec: u32) -> Self {
        Self {
            stop: AtomicU8::new(0),
            paused: AtomicBool::new(false),
            memory_enabled: AtomicBool::new(true),
            note: StdMutex::new(None),
            notify: Notify::new(),
            rate: tokio::sync::Mutex::new(RateState { window: Instant::now(), used: 0 }),
            limit_per_sec: limit_per_sec.max(1) as u64,
            slow_down: AtomicBool::new(false),
        }
    }
    fn cancelled(&self) -> bool {
        self.stop.load(Ordering::SeqCst) == 1
    }
    fn cancel(&self) {
        self.stop.store(1, Ordering::SeqCst);
        self.paused.store(false, Ordering::SeqCst);
        self.notify.notify_waiters();
    }
    fn pause(&self, note: Option<String>) {
        if let Ok(mut n) = self.note.lock() {
            *n = note;
        }
        self.paused.store(true, Ordering::SeqCst);
    }
    fn resume(&self) {
        if let Ok(mut n) = self.note.lock() {
            *n = None;
        }
        self.paused.store(false, Ordering::SeqCst);
        self.notify.notify_waiters();
    }
    fn is_paused(&self) -> bool {
        self.paused.load(Ordering::SeqCst)
    }
    fn set_note(&self, note: String) {
        if let Ok(mut n) = self.note.lock() {
            *n = Some(note);
        }
    }
    fn take_note(&self) -> Option<String> {
        self.note.lock().ok().and_then(|g| g.clone())
    }

    /// 等待暂停解除或取消；返回 false 表示已取消。
    /// 先注册通知再复查标志，避免 pause/resume 与等待之间的丢失唤醒。
    async fn wait_if_paused(&self) -> bool {
        loop {
            if self.cancelled() {
                return false;
            }
            if !self.paused.load(Ordering::SeqCst) {
                return true;
            }
            let notified = self.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.cancelled() {
                return false;
            }
            if !self.paused.load(Ordering::SeqCst) {
                return true;
            }
            notified.await;
        }
    }

    /// 1 秒窗口限速；重试同样计费。
    async fn acquire(&self, commands: u64) {
        loop {
            if self.cancelled() {
                return;
            }
            // 暂停期间不派发新命令（包括在途小块里尚未发出的后续 Pipeline）
            if self.is_paused() && !self.wait_if_paused().await {
                return;
            }
            let wait = {
                let mut st = self.rate.lock().await;
                let elapsed = st.window.elapsed();
                if elapsed >= Duration::from_secs(1) {
                    st.window = Instant::now();
                    st.used = 0;
                }
                if st.used + commands <= self.limit_per_sec {
                    st.used += commands;
                    None
                } else {
                    Some(Duration::from_secs(1).saturating_sub(elapsed))
                }
            };
            match wait {
                None => return,
                Some(d) => tokio::time::sleep(d.min(Duration::from_millis(200))).await,
            }
        }
    }
}

// ─── 单个 DB 子任务 ───────────────────────────────────────────────────────────

struct Accum {
    dedup: Dedup,
    tree: PrefixTree,
    top: TopKeys,
    store: Option<Arc<IndexStore>>,
    memory_budget: u64,
    full: bool,
    use_redb: bool,
    scanned: u64,
    unique: u64,
    measured: u64,
    vanished: u64,
    failed: u64,
    bytes: u64,
    detail_incomplete: u64,
    all_memory_ok: bool,
    errors: Vec<String>,
    budget_paused: bool,
}

enum Dedup {
    Mem { seen: HashSet<Vec<u8>>, est_bytes: u64 },
    Redb(Arc<redb::Database>),
}

impl Accum {
    fn new(req: &AnalysisRequest, store: Option<Arc<IndexStore>>, redb_db: Option<Arc<redb::Database>>) -> Self {
        let dedup = match &redb_db {
            Some(db) => Dedup::Redb(db.clone()),
            None => Dedup::Mem { seen: HashSet::new(), est_bytes: 0 },
        };
        Self {
            dedup,
            tree: PrefixTree::new(&req.delimiter, req.max_depth.clamp(1, MAX_DEPTH), req.group_ids),
            top: TopKeys::new(req.top_n.clamp(1, MAX_TOP_N)),
            store,
            memory_budget: req.memory_budget_bytes.unwrap_or(DEFAULT_MEMORY_BUDGET),
            full: req.mode == "full",
            use_redb: redb_db.is_some(),
            scanned: 0,
            unique: 0,
            measured: 0,
            vanished: 0,
            failed: 0,
            bytes: 0,
            detail_incomplete: 0,
            all_memory_ok: true,
            errors: Vec::new(),
            budget_paused: false,
        }
    }

    fn accept_unique(&mut self, rec: &RawRecord, memory_ok: bool) {
        self.unique += 1;
        if memory_ok {
            self.measured += 1;
            self.bytes += rec.bytes;
        } else {
            self.all_memory_ok = false;
        }
        let sample = Sample { key: rec.key.clone(), bytes: rec.bytes, ty: rec.ty, no_ttl: rec.no_ttl };
        self.tree.insert(&sample);
        self.top.offer(&sample);
    }

    /// 去重并写入索引；返回 Err(原因) 时表示内存预算不足（部分记录已接受，保留）。
    fn insert_batch(&mut self, records: &[SampledKey]) -> Result<(), String> {
        match &self.dedup {
            Dedup::Redb(db) => {
                let db = db.clone();
                let ok_recs: Vec<(&RawRecord, bool)> =
                    records.iter().filter(|s| !s.vanished && !s.failed).map(|s| (&s.rec, s.memory_ok)).collect();
                let mut write = db.begin_write().map_err(|e| format!("写入临时索引失败：{}", e))?;
                {
                    let mut seen = write.open_table(TBL_SEEN).map_err(|e| format!("打开索引表失败：{}", e))?;
                    let mut sorted = if self.full && self.store.is_some() {
                        Some(write.open_table(TBL_SORTED).map_err(|e| format!("打开索引表失败：{}", e))?)
                    } else {
                        None
                    };
                    for (rec, memory_ok) in ok_recs {
                        if seen.insert(rec.key.as_slice(), ()).map_err(|e| format!("去重写入失败：{}", e))?.is_some() {
                            continue;
                        }
                        self.accept_unique(rec, memory_ok);
                        if let Some(t) = sorted.as_mut() {
                            let sk = sorted_key(rec.bytes, &rec.key);
                            t.insert(sk.as_slice(), encode_record_value(rec).as_slice()).map_err(|e| format!("索引写入失败：{}", e))?;
                        }
                    }
                }
                // 临时索引是一次性缓存：采用 Eventual 持久性避免每块 fsync 阻塞异步运行时与拖慢大数据分析
                write.set_durability(redb::Durability::Eventual);
                write.commit().map_err(|e| format!("提交临时索引失败：{}", e))?;
                Ok(())
            }
            Dedup::Mem { .. } => {
                for s in records.iter().filter(|s| !s.vanished && !s.failed) {
                    let rec = &s.rec;
                    let est = rec.key.len() as u64 + 64;
                    let mut is_new = false;
                    if let Dedup::Mem { seen, est_bytes } = &mut self.dedup {
                        if seen.contains(rec.key.as_slice()) {
                            continue;
                        }
                        if *est_bytes + est > self.memory_budget && !seen.is_empty() {
                            self.budget_paused = true;
                            return Err(format!(
                                "内存去重预算不足（约 {} MiB 上限）；已暂停并保留部分结果。可开启本地临时索引后重新分析。",
                                self.memory_budget / (1024 * 1024)
                            ));
                        }
                        seen.insert(rec.key.clone());
                        *est_bytes += est;
                        is_new = true;
                    }
                    if !is_new {
                        continue;
                    }
                    self.accept_unique(rec, s.memory_ok);
                    if self.full {
                        if let Some(store) = &self.store {
                            if let IndexStore::Memory(m) = &**store {
                                if let Ok(mut rows) = m.lock() {
                                    rows.push(rec.clone());
                                }
                            }
                        }
                    }
                }
                Ok(())
            }
        }
    }
}

/// 把累计器当前快照写进 DbReport（不影响 note/错误列表），供进度事件与暂停对账使用。
fn sync_report(report: &mut DbReport, acc: &Accum, started: Instant, ctl: &JobCtl) {
    report.scanned = acc.scanned;
    report.unique = acc.unique;
    report.measured = acc.measured;
    report.vanished = acc.vanished;
    report.failed = acc.failed;
    report.bytes = acc.bytes;
    report.memory_complete = acc.all_memory_ok && ctl.memory_enabled.load(Ordering::SeqCst);
    report.count_complete = !report.errors.iter().any(|e| e.contains("SCAN 失败"));
    report.detail_complete = acc.detail_incomplete == 0 && report.errors.is_empty();
    report.elapsed_ms = started.elapsed().as_millis() as u64;
    report.rate = if report.elapsed_ms > 0 { acc.unique as f64 / (report.elapsed_ms as f64 / 1000.0) } else { 0.0 };
}

async fn run_db(
    job_id: u64,
    job_epoch: &str,
    connections: &Arc<tokio::sync::Mutex<HashMap<String, crate::redis_client::ConnectionEntry>>>,
    conn_id: &str,
    db: i64,
    ctx: ScopeCtx,
    req: &AnalysisRequest,
    ctl: &JobCtl,
    index_dir: &PathBuf,
    on_progress: &(dyn Fn(&DbReport) + Send + Sync),
) -> (DbReport, Option<Arc<IndexStore>>) {
    let started = Instant::now();
    let mut report = DbReport {
        db,
        state: "running".into(),
        scanned: 0,
        unique: 0,
        measured: 0,
        vanished: 0,
        failed: 0,
        bytes: 0,
        total_at_start: None,
        started_at: Some(now_ms().to_string()),
        finished_at: None,
        elapsed_ms: 0,
        rate: 0.0,
        memory_complete: true,
        count_complete: true,
        detail_complete: true,
        tree: None,
        top_keys: Vec::new(),
        errors: Vec::new(),
        index_available: false,
        note: None,
    };

    let mut total = 0u64;
    for (_, mut c) in ctx.masters.clone() {
        if let Ok(n) = redis::cmd("DBSIZE").query_async::<u64>(&mut c).await {
            total += n;
        }
    }
    report.total_at_start = Some(total);

    // 索引存储
    let full = req.mode == "full";
    let mut store: Option<Arc<IndexStore>> = None;
    let mut redb_db: Option<Arc<redb::Database>> = None;
    if req.persist_index {
        let _ = std::fs::create_dir_all(index_dir);
        let path = index_dir.join(format!("job-{}-db-{}.redb", job_id, db));
        let _ = std::fs::remove_file(&path);
        match redb::Database::create(&path) {
            Ok(db) => {
                let db = Arc::new(db);
                redb_db = Some(db.clone());
                if full {
                    store = Some(Arc::new(IndexStore::Redb(db)));
                    report.index_available = true;
                }
            }
            Err(e) => {
                report.errors.push(format!("无法创建本地临时索引（可能磁盘不足）：{}", e));
                report.detail_complete = false;
                report.index_available = false;
            }
        }
    } else if full {
        store = Some(Arc::new(IndexStore::Memory(StdMutex::new(Vec::new()))));
        report.index_available = true;
    }

    let mut acc = Accum::new(req, store.clone(), redb_db.clone());

    // 独立探测连接与延迟监控
    let threshold = req.latency_threshold_ms.unwrap_or(200).max(1);
    let probe_con = open_scope_probe(&ctx, db).await.ok();
    let mut baseline_ms: Option<f64> = None;
    let mut high_windows = 0u32;
    let mut last_probe = Instant::now();

    let mut node_cursors: Vec<u64> = vec![0; ctx.masters.len()];
    let mut node_done: Vec<bool> = vec![false; ctx.masters.len()];
    let pattern = if req.pattern.trim().is_empty() { "*".to_string() } else { req.pattern.clone() };
    let mut last_emit = Instant::now();
    let mut cancelled = false;
    let mut epoch_lost = false;

    'outer: loop {
        if ctl.cancelled() {
            cancelled = true;
            break;
        }
        if ctl.is_paused() {
            // 暂停时先发布当前部分结果，让 get_analysis 能对账到运行中的 DB 进度
            sync_report(&mut report, &acc, started, ctl);
            report.note = ctl.take_note();
            on_progress(&report);
        }
        if !ctl.wait_if_paused().await {
            cancelled = true;
            break;
        }
        // 连接代次 / 存在性校验
        {
            let conns = connections.lock().await;
            let valid = conns.get(conn_id).is_some_and(|e| e.epoch == job_epoch);
            if !valid {
                report.errors.push("连接已断开或重连（代次变化），任务已停止并保留部分结果".to_string());
                report.detail_complete = false;
                ctl.cancel();
                epoch_lost = true;
                cancelled = true;
                break;
            }
        }
        // 延迟探测
        if let Some(p) = &probe_con {
            if last_probe.elapsed() >= Duration::from_millis(500) {
                last_probe = Instant::now();
                let mut c = p.clone();
                let t = Instant::now();
                let ok = redis::cmd("PING").query_async::<String>(&mut c).await.is_ok();
                let ms = t.elapsed().as_secs_f64() * 1000.0;
                if ok {
                    let base = *baseline_ms.get_or_insert_with(|| ms.max(0.05));
                    if ms > base * 4.0 + threshold as f64 {
                        high_windows += 1;
                        if high_windows >= 3 {
                            ctl.pause(Some(format!(
                                "探测延迟持续偏高（{:.1} ms，基线 {:.1} ms），已自动暂停以保护实例",
                                ms, base
                            )));
                            continue;
                        }
                    } else if ms > base * 2.0 + threshold as f64 {
                        high_windows += 1;
                        if high_windows >= 3 {
                            ctl.slow_down.store(true, Ordering::SeqCst);
                        }
                    } else {
                        high_windows = 0;
                    }
                }
            }
        }
        if ctl.slow_down.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        for node_idx in 0..ctx.masters.len() {
            if node_done[node_idx] {
                continue;
            }
            if ctl.cancelled() {
                cancelled = true;
                break 'outer;
            }
            let (_, con) = &ctx.masters[node_idx];
            let mut scan_con = con.clone();
            ctl.acquire(1).await;
            let (next, keys) = match scan_page(&mut scan_con, node_cursors[node_idx], &pattern).await {
                Ok(r) => r,
                Err(e) => {
                    report.errors.push(format!("SCAN 失败：{}", e));
                    report.count_complete = false;
                    node_done[node_idx] = true;
                    continue;
                }
            };
            node_cursors[node_idx] = next;
            if next == 0 {
                node_done[node_idx] = true;
            }
            // 一个 SCAN 页最多 500 个 Key，拆成小批处理：进度最多 250ms 推送一次，取消与预算暂停更及时；
            // 批量大小不影响结果（全量去重）。
            const WORK_CHUNK: usize = 126;
            for chunk in keys.chunks(WORK_CHUNK) {
                if ctl.cancelled() {
                    cancelled = true;
                    break 'outer;
                }
                if ctl.is_paused() {
                    sync_report(&mut report, &acc, started, ctl);
                    report.note = ctl.take_note();
                    on_progress(&report);
                }
                if !ctl.wait_if_paused().await {
                    cancelled = true;
                    break 'outer;
                }
                acc.scanned += chunk.len() as u64;
                match sample_keys(con, chunk, req.samples, ctl).await {
                    Ok(samples) => {
                        let mut raw_vanished = 0u64;
                        let mut raw_failed = 0u64;
                        let mut raw_detail_failed = 0u64;
                        for s in &samples {
                            if s.vanished {
                                raw_vanished += 1;
                            } else if s.failed {
                                raw_failed += 1;
                            } else if s.detail_failed {
                                raw_detail_failed += 1;
                            }
                        }
                        acc.vanished += raw_vanished;
                        acc.failed += raw_failed;
                        acc.detail_incomplete += raw_detail_failed;
                        if let Err(msg) = acc.insert_batch(&samples) {
                            report.errors.push(msg.clone());
                            ctl.pause(Some(msg));
                            report.note = ctl.take_note();
                            break 'outer;
                        }
                    }
                    Err(e) => {
                        if ctl.cancelled() {
                            cancelled = true;
                            break 'outer;
                        }
                        report.errors.push(e);
                        acc.failed += chunk.len() as u64;
                        acc.detail_incomplete += chunk.len() as u64;
                        acc.all_memory_ok = false;
                    }
                }
                if last_emit.elapsed() >= PROGRESS_EVERY {
                    last_emit = Instant::now();
                    sync_report(&mut report, &acc, started, ctl);
                    on_progress(&report);
                }
            }
        }
        if node_done.iter().all(|d| *d) {
            break;
        }
    }

    // 收尾
    if acc.budget_paused && report.note.is_none() {
        report.note = ctl.take_note();
    }
    report.scanned = acc.scanned;
    report.unique = acc.unique;
    report.measured = acc.measured;
    report.vanished = acc.vanished;
    report.failed = acc.failed;
    report.bytes = acc.bytes;
    report.memory_complete = acc.all_memory_ok && ctl.memory_enabled.load(Ordering::SeqCst);
    report.count_complete = !cancelled && !report.errors.iter().any(|e| e.contains("SCAN 失败"));
    report.detail_complete = acc.detail_incomplete == 0 && report.errors.is_empty();
    report.tree = Some(acc.tree.report());
    report.top_keys = acc.top.sorted();
    report.errors.extend(acc.errors.clone());
    report.state = if acc.budget_paused {
        "paused".into()
    } else if epoch_lost {
        "failed".into()
    } else if cancelled {
        "cancelled".into()
    } else if report.errors.is_empty() && report.memory_complete && report.detail_complete {
        "completed".into()
    } else {
        "partial".into()
    };
    if let Some(s) = &store {
        if let IndexStore::Memory(m) = &**s {
            if let Ok(mut rows) = m.lock() {
                rows.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.key.cmp(&b.key)));
            }
        }
    }
    report.elapsed_ms = started.elapsed().as_millis() as u64;
    report.rate = if report.elapsed_ms > 0 { acc.unique as f64 / (report.elapsed_ms as f64 / 1000.0) } else { 0.0 };
    report.finished_at = Some(now_ms().to_string());
    (report, store)
}

// ─── 任务注册表 ──────────────────────────────────────────────────────────────

struct JobSnapshot {
    state: String,
    seq: u64,
    queue: Vec<i64>,
    current_db: Option<i64>,
    started_at: Option<String>,
    finished_at: Option<String>,
    error: Option<String>,
    reports: HashMap<i64, DbReport>,
}

struct AnalysisJob {
    id: u64,
    conn_id: String,
    epoch: String,
    req: AnalysisRequest,
    ctl: Arc<JobCtl>,
    index_dir: PathBuf,
    export_dir: PathBuf,
    snap: StdMutex<JobSnapshot>,
    index_store: StdMutex<HashMap<i64, Arc<IndexStore>>>,
}

impl AnalysisJob {
    fn next_seq(&self) -> u64 {
        let mut s = self.snap.lock().unwrap();
        s.seq += 1;
        s.seq
    }
}

#[derive(Default)]
pub struct AnalysisState {
    next_id: AtomicU64,
    jobs: StdMutex<HashMap<u64, Arc<AnalysisJob>>>,
}

fn app_dir_base<R: tauri::Runtime>(app: &AppHandle<R>) -> PathBuf {
    use tauri::Manager;
    app.path()
        .app_cache_dir()
        .map(|p| p.join("redisrust"))
        .unwrap_or_else(|_| std::env::temp_dir().join("redisrust"))
}

/// 清理属于本应用且超过 24 小时的过期索引文件。
fn cleanup_stale_indexes(dir: &PathBuf) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let now = SystemTime::now();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if !name.starts_with("job-") || !name.ends_with(".redb") {
            continue;
        }
        let stale = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| now.duration_since(t).ok())
            .map(|d| d > Duration::from_secs(24 * 3600))
            .unwrap_or(false);
        if stale {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

#[tauri::command]
pub async fn start_analysis<R: tauri::Runtime>(
    app: AppHandle<R>,
    state: State<'_, RedisState>,
    jobs: State<'_, AnalysisState>,
    request: AnalysisRequest,
) -> Result<u64, String> {
    if !matches!(request.mode.as_str(), "memory" | "full") {
        return Err("未知分析模式".to_string());
    }
    let ctx0 = state.resolve_scope(&request.connection_id, &request.connection_epoch, 0).await?;
    let is_cluster = ctx0.entry.mode == "cluster";
    drop(ctx0);
    let mut dbs: Vec<i64> = request.dbs.clone();
    dbs.sort_unstable();
    dbs.dedup();
    if is_cluster {
        if dbs.iter().any(|d| *d != 0) {
            return Err("Redis Cluster 仅支持 DB0".to_string());
        }
        if dbs.is_empty() {
            dbs.push(0);
        }
    }
    if dbs.is_empty() {
        return Err("请至少选择一个 DB".to_string());
    }
    if dbs.len() > 256 {
        return Err("一次最多分析 256 个 DB".to_string());
    }
    let req = AnalysisRequest { dbs: dbs.clone(), ..request };
    let base = app_dir_base(&app);
    let index_dir = base.join("analysis");
    let export_dir = base.join("exports");
    let _ = std::fs::create_dir_all(&index_dir);
    let _ = std::fs::create_dir_all(&export_dir);
    cleanup_stale_indexes(&index_dir);

    let id = jobs.next_id.fetch_add(1, Ordering::SeqCst) + 1;
    let ctl = Arc::new(JobCtl::new(req.commands_per_second));
    let job = Arc::new(AnalysisJob {
        id,
        conn_id: req.connection_id.clone(),
        epoch: req.connection_epoch.clone(),
        req: req.clone(),
        ctl: ctl.clone(),
        index_dir: index_dir.clone(),
        export_dir,
        snap: StdMutex::new(JobSnapshot {
            state: "running".into(),
            seq: 0,
            queue: dbs.clone(),
            current_db: None,
            started_at: Some(now_ms().to_string()),
            finished_at: None,
            error: None,
            reports: HashMap::new(),
        }),
        index_store: StdMutex::new(HashMap::new()),
    });
    {
        let mut map = jobs.jobs.lock().map_err(|_| "分析状态锁异常".to_string())?;
        map.insert(id, job.clone());
    }

    // 父任务：逐个调度所选 DB 子任务（同一实例默认最多一个活动 DB）
    let connections = state.connections.clone();
    let scoped_cache = state.scoped.clone();
    let app2 = app.clone();
    tauri::async_runtime::spawn(async move {
        let job = job;
        let mut dbs_remaining: Vec<i64> = req.dbs.clone();
        let mut final_state = "completed".to_string();
        let mut overall_error: Option<String> = None;
        let mut reports: Vec<DbReport> = Vec::new();
        let mut stop_remaining = false;

        while !dbs_remaining.is_empty() && !stop_remaining {
            if job.ctl.cancelled() {
                break;
            }
            let db = dbs_remaining.remove(0);
            {
                let mut s = job.snap.lock().unwrap();
                s.current_db = Some(db);
                s.queue = dbs_remaining.clone();
            }
            let ctx = match resolve_scoped_parts(&connections, &scoped_cache, &job.conn_id, &job.epoch, db).await {
                Ok(c) => c,
                Err(e) => {
                    let rep = failed_report(db, vec![e.clone()]);
                    overall_error = Some(e);
                    reports.push(rep);
                    stop_remaining = true;
                    continue;
                }
            };
            let app3 = app2.clone();
            let job3 = job.clone();
            let conn_id = job.conn_id.clone();
            let epoch = job.epoch.clone();
            let req3 = job.req.clone();
            let index_dir3 = job.index_dir.clone();
            let conns3 = connections.clone();
            let ctl3 = job.ctl.clone();
            let handle = tauri::async_runtime::spawn(async move {
                let emit_report = |rep: &DbReport| {
                    let seq = job3.next_seq();
                    let p = AnalysisProgress {
                        job_id: job3.id,
                        seq,
                        db: rep.db,
                        scanned: rep.scanned,
                        unique: rep.unique,
                        measured: rep.measured,
                        vanished: rep.vanished,
                        failed: rep.failed,
                        bytes: rep.bytes,
                        state: rep.state.clone(),
                        elapsed_ms: rep.elapsed_ms,
                        rate: rep.rate,
                        total_at_start: rep.total_at_start,
                        queue: Vec::new(),
                        current_db: Some(rep.db),
                        note: rep.note.clone(),
                        done: false,
                        error: None,
                    };
                    let _ = app3.emit(EVENT, &p);
                    if let Ok(mut s) = job3.snap.lock() {
                        s.reports.insert(rep.db, rep.clone());
                    }
                };
                run_db(job3.id, &epoch, &conns3, &conn_id, db, ctx, &req3, &ctl3, &index_dir3, &emit_report).await
            });
            let (rep, store) = match handle.await {
                Ok(v) => v,
                Err(e) => (failed_report(db, vec![format!("任务异常：{}", e)]), None),
            };
            if let Some(store) = store {
                if let Ok(mut s) = job.index_store.lock() {
                    s.insert(db, store);
                }
            }
            if rep.state == "paused" {
                stop_remaining = true;
                if let Some(n) = &rep.note {
                    overall_error = Some(n.clone());
                }
            }
            if rep.state == "cancelled" {
                stop_remaining = true;
            }
            if rep.state == "failed" && overall_error.is_none() {
                overall_error = rep.errors.last().cloned().or_else(|| Some("分析任务失败".to_string()));
                stop_remaining = true;
            }
            {
                let mut s = job.snap.lock().unwrap();
                s.reports.insert(db, rep.clone());
            }
            reports.push(rep);
        }

        let cancelled = job.ctl.cancelled();
        if cancelled {
            final_state = "cancelled".to_string();
        } else if reports.iter().any(|r| r.state == "paused") {
            final_state = "paused".to_string();
        } else if let Some(e) = &overall_error {
            final_state = "failed".to_string();
            let _ = e;
        } else if reports.len() == req.dbs.len() && reports.iter().all(|r| r.state == "completed") {
            final_state = "completed".to_string();
        } else {
            final_state = "partial".to_string();
        }
        {
            let mut s = job.snap.lock().unwrap();
            s.state = final_state.clone();
            s.current_db = None;
            s.queue = Vec::new();
            s.finished_at = Some(now_ms().to_string());
            s.error = overall_error.clone();
        }
        let seq = job.next_seq();
        let done = AnalysisProgress {
            job_id: job.id,
            seq,
            db: reports.last().map(|r| r.db).unwrap_or(0),
            scanned: reports.iter().map(|r| r.scanned).sum(),
            unique: reports.iter().map(|r| r.unique).sum(),
            measured: reports.iter().map(|r| r.measured).sum(),
            vanished: reports.iter().map(|r| r.vanished).sum(),
            failed: reports.iter().map(|r| r.failed).sum(),
            bytes: reports.iter().map(|r| r.bytes).sum(),
            state: final_state.clone(),
            elapsed_ms: reports.iter().map(|r| r.elapsed_ms).sum(),
            rate: 0.0,
            total_at_start: None,
            queue: Vec::new(),
            current_db: None,
            note: None,
            done: true,
            error: overall_error,
        };
        let _ = app2.emit(EVENT, &done);
    });

    Ok(id)
}

fn failed_report(db: i64, errors: Vec<String>) -> DbReport {
    DbReport {
        db,
        state: "failed".into(),
        scanned: 0,
        unique: 0,
        measured: 0,
        vanished: 0,
        failed: 0,
        bytes: 0,
        total_at_start: None,
        started_at: Some(now_ms().to_string()),
        finished_at: Some(now_ms().to_string()),
        elapsed_ms: 0,
        rate: 0.0,
        memory_complete: false,
        count_complete: false,
        detail_complete: false,
        tree: None,
        top_keys: Vec::new(),
        errors,
        index_available: false,
        note: None,
    }
}

#[tauri::command]
pub fn control_analysis(jobs: State<'_, AnalysisState>, job_id: u64, action: String) -> Result<String, String> {
    let map = jobs.jobs.lock().map_err(|_| "分析状态锁异常".to_string())?;
    let job = map.get(&job_id).ok_or_else(|| "任务不存在或已释放".to_string())?.clone();
    drop(map);
    match action.as_str() {
        "pause" => {
            job.ctl.pause(Some("用户已暂停".into()));
            job.snap.lock().unwrap().state = "paused".into();
            Ok("paused".into())
        }
        "resume" => {
            job.ctl.resume();
            job.snap.lock().unwrap().state = "running".into();
            Ok("running".into())
        }
        "cancel" => {
            job.ctl.cancel();
            Ok("cancelled".into())
        }
        other => Err(format!("未知控制动作：{}", other)),
    }
}

#[tauri::command]
pub fn get_analysis(jobs: State<'_, AnalysisState>, job_id: u64) -> Result<AnalysisSnapshot, String> {
    let map = jobs.jobs.lock().map_err(|_| "分析状态锁异常".to_string())?;
    let job = map.get(&job_id).ok_or_else(|| "任务不存在或已释放".to_string())?.clone();
    drop(map);
    let s = job.snap.lock().unwrap();
    let mut dbs: Vec<DbReport> = s.reports.values().cloned().collect();
    dbs.sort_by_key(|r| r.db);
    Ok(AnalysisSnapshot {
        job_id,
        state: s.state.clone(),
        mode: job.req.mode.clone(),
        connection_id: job.conn_id.clone(),
        dbs,
        queue: s.queue.clone(),
        current_db: s.current_db,
        started_at: s.started_at.clone(),
        finished_at: s.finished_at.clone(),
        error: s.error.clone(),
    })
}

// ─── 明细分页 / 导出 / 释放 ─────────────────────────────────────────────────────

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct DetailRow {
    pub key_b64: String,
    pub display_name: String,
    pub key_type: String,
    pub no_ttl: bool,
    pub pttl_ms: String,
    pub logical: String,
    pub unit: String,
    pub memory_bytes: String,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct DetailPage {
    pub rows: Vec<DetailRow>,
    pub next_token: Option<String>,
    pub total_matched: u64,
    pub total_bytes: u64,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ExportResult {
    pub path: String,
    pub rows: u64,
}

fn unit_of(ty: &str) -> &'static str {
    match ty {
        "string" => "bytes",
        "hash" => "fields",
        "list" => "elements",
        "set" => "members",
        "zset" => "members",
        "stream" => "messages",
        "array" => "elements",
        _ => "unknown",
    }
}

fn record_to_row(rec: &RawRecord) -> DetailRow {
    let ty = TYPES[rec.ty as usize];
    let logical = if rec.logical < 0 { "—".to_string() } else { rec.logical.to_string() };
    let pttl = if rec.pttl_ms == -1 {
        "永久".to_string()
    } else if rec.pttl_ms >= 0 {
        rec.pttl_ms.to_string()
    } else {
        "—".to_string()
    };
    DetailRow {
        key_b64: super::scope::b64_encode(&rec.key),
        display_name: super::scope::display_bytes(&rec.key),
        key_type: ty.to_string(),
        no_ttl: rec.no_ttl,
        pttl_ms: pttl,
        logical,
        unit: unit_of(ty).to_string(),
        memory_bytes: rec.bytes.to_string(),
    }
}

fn matches_filter(rec: &RawRecord, key_type: Option<&str>, min_bytes: Option<u64>) -> bool {
    if let Some(t) = key_type {
        if !t.is_empty() && t != "all" && TYPES[rec.ty as usize] != t {
            return false;
        }
    }
    if let Some(min) = min_bytes {
        if rec.bytes < min {
            return false;
        }
    }
    true
}

fn collect_all(store: &IndexStore) -> Vec<RawRecord> {
    let mut all = Vec::new();
    walk_index(store, |rec| {
        all.push(rec.clone());
        true
    });
    all
}

#[tauri::command]
pub fn analysis_page(
    jobs: State<'_, AnalysisState>,
    job_id: u64,
    db: i64,
    sort: Option<String>,
    key_type: Option<String>,
    min_bytes: Option<u64>,
    page_size: Option<usize>,
    page_token: Option<String>,
) -> Result<DetailPage, String> {
    let map = jobs.jobs.lock().map_err(|_| "分析状态锁异常".to_string())?;
    let job = map.get(&job_id).ok_or_else(|| "任务不存在或已释放".to_string())?.clone();
    drop(map);
    let store = {
        let guard = job.index_store.lock().map_err(|_| "索引锁异常".to_string())?;
        guard.get(&db).cloned()
    };
    let store = store.ok_or_else(|| "该 DB 没有可用的明细索引（请使用“完整明细”模式、开启本地索引并保留任务）".to_string())?;
    let sort = sort.unwrap_or_else(|| "mem_desc".into());
    let page_size = page_size.unwrap_or(200).clamp(1, 500);
    let kt_owned = key_type.unwrap_or_default();
    let kt = if kt_owned.is_empty() { None } else { Some(kt_owned.as_str()) };

    // 默认排序 + redb：按内存降序范围扫描，不把全部记录读入内存
    if sort == "mem_desc" {
        if let IndexStore::Redb(db) = &*store {
            let skip_key = page_token.as_deref().and_then(|t| super::scope::b64_decode(t).ok()).filter(|b| b.len() >= 8);
            let mut rows = Vec::new();
            let mut total_matched = 0u64;
            let mut total_bytes = 0u64;
            let mut last_key: Option<Vec<u8>> = None;
            let mut more_after_page = false;
            let mut past_start = skip_key.is_none();
            let Ok(txn) = db.begin_read() else {
                return Err("读取本地索引失败".to_string());
            };
            let table = match txn.open_table(TBL_SORTED) {
                Ok(t) => t,
                // 空 DB 不会向 sorted 表写入任何记录，表可能尚未创建：返回空页而不是报错
                Err(redb::TableError::TableDoesNotExist(_)) => {
                    return Ok(DetailPage { rows: Vec::new(), next_token: None, total_matched: 0, total_bytes: 0 });
                }
                Err(_) => return Err("打开本地索引表失败".to_string()),
            };
            if let Ok(iter) = table.iter() {
                for item in iter.flatten() {
                    let (k, v) = item;
                    let (k, v) = (k.value(), v.value());
                    let sk = k.to_vec();
                    let Some(rec) = decode_sorted(k, v) else { continue };
                    if !matches_filter(&rec, kt, min_bytes) {
                        continue;
                    }
                    // 合计始终针对整个筛选集合，不随翻页令牌缩小
                    total_matched += 1;
                    total_bytes += rec.bytes;
                    if !past_start {
                        if let Some(sk0) = &skip_key {
                            if sk.as_slice() <= sk0.as_slice() {
                                continue;
                            }
                        }
                        past_start = true;
                    }
                    if rows.len() < page_size {
                        rows.push(record_to_row(&rec));
                        last_key = Some(sk);
                    } else {
                        more_after_page = true;
                    }
                }
            }
            let next_token = if more_after_page { last_key.map(|k| super::scope::b64_encode(&k)) } else { None };
            return Ok(DetailPage { rows, next_token, total_matched, total_bytes });
        }
    }

    // 其他排序（以及内存索引）：物化后排序分页
    let mut all = collect_all(&store);
    match sort.as_str() {
        "mem_asc" => all.sort_by(|a, b| a.bytes.cmp(&b.bytes).then_with(|| a.key.cmp(&b.key))),
        "key_asc" => all.sort_by(|a, b| a.key.cmp(&b.key)),
        _ => all.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.key.cmp(&b.key))),
    }
    let offset = page_token
        .as_deref()
        .and_then(|t| super::scope::b64_decode(t).ok())
        .and_then(|b| String::from_utf8(b).ok())
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(0)
        .min(all.len());
    let mut total_matched = 0u64;
    let mut total_bytes = 0u64;
    let mut rows = Vec::new();
    let mut next_offset: Option<usize> = None;
    for (i, rec) in all.iter().enumerate() {
        if !matches_filter(rec, kt, min_bytes) {
            continue;
        }
        total_matched += 1;
        total_bytes += rec.bytes;
        if i >= offset {
            if rows.len() < page_size {
                rows.push(record_to_row(rec));
            } else if next_offset.is_none() {
                next_offset = Some(i);
            }
        }
    }
    // 若最后一页刚好取满，下一页可能仍有匹配项：上循环中遇到下一个匹配时已设置 next_offset
    let next_token = next_offset.map(|o| super::scope::b64_encode(o.to_string().as_bytes()));
    Ok(DetailPage { rows, next_token, total_matched, total_bytes })
}

fn csv_field(s: &str) -> String {
    // 防公式注入：可见文本以 = + - @ 或制表/回车开头时前置单引号
    let first = s.chars().next();
    let guarded = if matches!(first, Some('=') | Some('+') | Some('-') | Some('@') | Some('\t') | Some('\r')) {
        format!("'{}", s)
    } else {
        s.to_string()
    };
    if guarded.contains(',') || guarded.contains('"') || guarded.contains('\n') || guarded.contains('\r') {
        format!("\"{}\"", guarded.replace('"', "\"\""))
    } else {
        guarded
    }
}

#[tauri::command]
pub async fn export_analysis(
    jobs: State<'_, AnalysisState>,
    job_id: u64,
    db: i64,
    path: Option<String>,
    key_type: Option<String>,
    min_bytes: Option<u64>,
) -> Result<ExportResult, String> {
    let job = {
        let map = jobs.jobs.lock().map_err(|_| "分析状态锁异常".to_string())?;
        map.get(&job_id).ok_or_else(|| "任务不存在或已释放".to_string())?.clone()
    };
    let store = {
        let guard = job.index_store.lock().map_err(|_| "索引锁异常".to_string())?;
        guard.get(&db).cloned()
    };
    let store = store.ok_or_else(|| "该 DB 没有可用的明细索引".to_string())?;
    let kt_owned = key_type.unwrap_or_default();
    let final_path = match path.filter(|p| !p.trim().is_empty()) {
        Some(p) => PathBuf::from(p),
        None => {
            let _ = std::fs::create_dir_all(&job.export_dir);
            job.export_dir.join(format!("redisrust-analysis-job{}-db{}-{}.csv", job_id, db, now_ms()))
        }
    };
    let path_string = final_path.to_string_lossy().to_string();
    let result = tauri::async_runtime::spawn_blocking(move || -> Result<u64, String> {
        let kt = if kt_owned.is_empty() { None } else { Some(kt_owned.as_str()) };
        if let Some(parent) = final_path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|e| format!("无法创建导出目录：{}", e))?;
            }
        }
        let file = std::fs::File::create(&final_path).map_err(|e| format!("无法创建导出文件：{}", e))?;
        let mut w = std::io::BufWriter::new(file);
        use std::io::Write;
        w.write_all("\u{feff}".as_bytes()).map_err(|e| e.to_string())?;
        writeln!(w, "key,key_b64,type,ttl,logical,unit,memoryBytes").map_err(|e| e.to_string())?;
        let mut n = 0u64;
        walk_index(&store, |rec| {
            if !matches_filter(rec, kt, min_bytes) {
                return true;
            }
            let ty = TYPES[rec.ty as usize];
            let logical = if rec.logical < 0 { String::new() } else { rec.logical.to_string() };
            let ttl = if rec.pttl_ms < 0 { String::new() } else { rec.pttl_ms.to_string() };
            let line = format!(
                "{},{},{},{},{},{},{}",
                csv_field(&super::scope::display_bytes(&rec.key)),
                super::scope::b64_encode(&rec.key),
                csv_field(ty),
                ttl,
                logical,
                csv_field(unit_of(ty)),
                rec.bytes
            );
            if writeln!(w, "{}", line).is_err() {
                return false;
            }
            n += 1;
            true
        });
        w.flush().map_err(|e| format!("写入导出文件失败：{}", e))?;
        Ok(n)
    })
    .await
    .map_err(|e| format!("导出任务异常：{}", e))??;
    Ok(ExportResult { path: path_string, rows: result })
}

#[tauri::command]
pub fn release_analysis(jobs: State<'_, AnalysisState>, job_id: u64) -> Result<(), String> {
    let mut map = jobs.jobs.lock().map_err(|_| "分析状态锁异常".to_string())?;
    if let Some(job) = map.remove(&job_id) {
        job.ctl.cancel();
        let dir = job.index_dir.clone();
        {
            let mut stores = job.index_store.lock().map_err(|_| "索引锁异常".to_string())?;
            stores.clear();
        }
        // 仅删除属于该任务的临时索引文件
        if let Ok(entries) = std::fs::read_dir(&dir) {
            let prefix = format!("job-{}-db-", job_id);
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                if name.starts_with(&prefix) {
                    let _ = std::fs::remove_file(entry.path());
                }
            }
        }
    }
    Ok(())
}

// ─── 单元测试 ────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    fn s(key: &str, bytes: u64, ty: &str, no_ttl: bool) -> Sample {
        Sample { key: key.as_bytes().to_vec(), bytes, ty: type_idx(ty), no_ttl }
    }

    fn find_child<'a>(n: &'a TreeNode, name: &str) -> &'a TreeNode {
        n.children
            .iter()
            .find(|c| c.name == name)
            .unwrap_or_else(|| panic!("no child {name} in {:?}", n.children.iter().map(|c| &c.name).collect::<Vec<_>>()))
    }

    #[test]
    fn builds_prefix_tree() {
        let mut t = PrefixTree::new(":", 3, true);
        t.insert(&s("user:1:name", 100, "string", true));
        t.insert(&s("user:2:name", 50, "string", false));
        t.insert(&s("user:2:cart", 400, "hash", true));
        t.insert(&s("session:abc", 10, "string", false));
        t.insert(&s("plain", 7, "list", true));
        let r = t.report();
        assert_eq!((r.keys, r.bytes, r.no_ttl), (5, 567, 3));
        let user = find_child(&r, "user");
        assert_eq!((user.keys, user.bytes, user.kind), (3, 550, "prefix"));
        assert!(user.pattern.as_deref().unwrap().starts_with("user:"));
        let ids = find_child(user, "*");
        assert_eq!(ids.keys, 3);
        let np = find_child(&r, "(no prefix)");
        assert_eq!((np.keys, np.kind), (1, "keys"));
        assert_eq!(r.children[0].name, "user");
    }

    #[test]
    fn respects_depth_and_direct_keys() {
        let mut t = PrefixTree::new(":", 1, false);
        t.insert(&s("a:b:c:d", 1, "string", true));
        t.insert(&s("a:x", 2, "string", true));
        let report = t.report();
        let a = find_child(&report, "a");
        assert!(a.children.is_empty());
        assert_eq!(a.keys, 2);

        let mut t = PrefixTree::new(":", 2, false);
        t.insert(&s("a:b:c", 1, "string", true));
        t.insert(&s("a:x", 2, "string", true));
        let r = t.report();
        let a = find_child(&r, "a");
        let direct = a.children.iter().find(|c| c.kind == "keys").unwrap();
        assert_eq!((direct.keys, direct.bytes), (1, 2));
    }

    #[test]
    fn folds_children_over_cap() {
        let mut t = PrefixTree::with_limits(":", 2, false, 10, 1_000);
        for i in 0..100 {
            t.insert(&s(&format!("tenant{}:k:{}", i, i), 10, "string", true));
        }
        let r = t.report();
        let other = find_child(&r, "(other)");
        assert_eq!((other.kind, other.keys, other.bytes), ("other", 90, 900));
        assert_eq!(r.children.iter().filter(|c| c.kind == "prefix").count(), 10);
        assert_eq!(r.children.iter().map(|c| c.keys).sum::<u64>(), 100);
    }

    #[test]
    fn keeps_top_n_with_tie_break_on_key_bytes() {
        let mut top = TopKeys::new(3);
        for (i, b) in [5u64, 1, 9, 7, 3, 9, 2].iter().enumerate() {
            top.offer(&s(&format!("k{i}"), *b, "string", true));
        }
        let v = top.sorted();
        assert_eq!(v.iter().map(|k| k.bytes).collect::<Vec<_>>(), vec![9, 9, 7]);
        assert_eq!(v[0].key, "k2");
        assert_eq!(v[1].key, "k5");
        assert_eq!(v[2].key, "k3");
        assert_eq!(v[0].key_b64, super::super::scope::b64_encode(b"k2"));
    }

    #[test]
    fn id_detection_and_sort_key() {
        for id in ["123", "550e8400-e29b-41d4-a716-446655440000", "5f2b6c8e9a1d4e3f00aa11bb", "0"] {
            assert!(is_id_like(id.as_bytes()), "{id}");
        }
        for word in ["user", "v2", "deadbeef", "abcdefabcdefabcdef", "", "12a"] {
            assert!(!is_id_like(word.as_bytes()), "{word}");
        }
        let k1 = sorted_key(100, b"b");
        let k2 = sorted_key(100, b"c");
        let k3 = sorted_key(50, b"a");
        assert!(k1 < k2, "同内存按原始 Key 字节升序");
        assert!(k1 < k3, "内存降序：100 B 排在 50 B 前");
        assert!(sorted_key(100, b"a") < k1);
    }

    #[test]
    fn index_roundtrip_redb() {
        let dir = std::env::temp_dir().join(format!("redisrust-idx-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("t.redb");
        let _ = std::fs::remove_file(&path);
        let db = Arc::new(redb::Database::create(&path).unwrap());
        let recs = vec![
            RawRecord { key: b"a".to_vec(), bytes: 100, ty: type_idx("string"), no_ttl: true, pttl_ms: -1, logical: 5 },
            RawRecord { key: b"b".to_vec(), bytes: 300, ty: type_idx("hash"), no_ttl: false, pttl_ms: 1000, logical: 2 },
            RawRecord { key: b"c".to_vec(), bytes: 100, ty: type_idx("list"), no_ttl: true, pttl_ms: -1, logical: 7 },
        ];
        let store = IndexStore::Redb(db);
        {
            let IndexStore::Redb(db) = &store else { unreachable!() };
            let w = db.begin_write().unwrap();
            {
                let mut t = w.open_table(TBL_SORTED).unwrap();
                for r in &recs {
                    t.insert(sorted_key(r.bytes, &r.key).as_slice(), encode_record_value(r).as_slice()).unwrap();
                }
            }
            w.commit().unwrap();
        }
        let mut out = Vec::new();
        walk_index(&store, |rec| {
            out.push((rec.key.clone(), rec.bytes));
            true
        });
        assert_eq!(out, vec![(b"b".to_vec(), 300), (b"a".to_vec(), 100), (b"c".to_vec(), 100)]);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn csv_guard_and_escape() {
        assert_eq!(csv_field("normal"), "normal");
        assert_eq!(csv_field("a,b"), "\"a,b\"");
        assert_eq!(csv_field("a\"b"), "\"a\"\"b\"");
        assert_eq!(csv_field("=SUM(A1)"), "'=SUM(A1)");
        assert_eq!(csv_field("@x"), "'@x");
    }
}
