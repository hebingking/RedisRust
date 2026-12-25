//! Rust 逐批预取、匹配、仅向界面发送命中和进度。
//! 六种容器：hash / list / set / zset / stream / array。

use super::scope::{b64_decode, display_bytes, friendly_redis_error, Scope};
use crate::redis_client::{RedisConnection, RedisState};
use crate::search::{
    build_row_tester,
    worker::{regex_hits, Worker},
    SearchMode, SearchRow as ContentRow, ValueMatcher,
};
use redis::Value;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;
use tauri::State;
use tokio::sync::Mutex;

/// 单个候选记录的展示文本上限，超过时不完整检查并显式计入 `unchecked`。
const MAX_ROW_BYTES: usize = 512 * 1024;
const INITIAL_BATCH: usize = 2000;
const MIN_BATCH: usize = 4;
const MAX_BATCH: usize = 2000;
/// 读取候选数据和向界面发送命中使用不同预算。
const READ_BUDGET: usize = 2 * 1024 * 1024;
const IPC_SOFT_BUDGET: usize = 768 * 1024;

#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ContentRequest {
    pub connection_id: String,
    pub connection_epoch: String,
    pub db: i64,
    pub tab_id: String,
    pub generation: u64,
    pub key_b64: String,
    /// 'hash' | 'list' | 'set' | 'zset' | 'stream' | 'array'
    pub kind: String,
    /// 'text' | 'regex' | 'json'
    pub mode: String,
    pub query: String,
    #[serde(default)]
    pub min_id: Option<String>,
    #[serde(default)]
    pub max_id: Option<String>,
    #[serde(default)]
    pub ascending: bool,
    /// 前端 matcher 计算出的服务端预筛 glob（text 模式使用；缺省按查询生成）。
    #[serde(default)]
    pub glob_pattern: Option<String>,
    /// 正则可证明安全的前缀（不含 i/m 标志且以 ^ 开头）。
    #[serde(default)]
    pub scan_prefix: Option<String>,
}

impl ContentRow {
    fn approx_bytes(&self) -> usize {
        self.field.as_ref().map_or(0, |s| s.len())
            + self.value.as_ref().map_or(0, |s| s.len())
            + self.member.as_ref().map_or(0, |s| s.len())
            + self.score.as_ref().map_or(0, |s| s.len())
            + self.id.as_ref().map_or(0, |s| s.len())
            + self
                .fields
                .as_ref()
                .map_or(0, |fs| fs.iter().map(|p| p.0.len() + p.1.len()).sum())
    }
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ContentBatch {
    pub seq: u64,
    pub rows: Vec<ContentRow>,
    /// 客户端实际检查的候选行数（Hash/ZSet 每对算一条，重复只计一次）。
    pub scanned: u64,
    pub exhausted: bool,
    /// Redis 已按 MATCH 过滤（文本模式），无法推知服务端检查总数。
    pub server_prefilter: bool,
    /// 超大单行未完整检查的数量（显式提示，不静默截断判未命中）。
    pub unchecked: u64,
    pub bytes: usize,
    pub hit_bytes: usize,
}

struct SessionState {
    cursor: u64,
    pos: i64,
    scan_start: i64,
    array_end: i64,
    array_ready: bool,
    /// 已读的最后一条 ID。下一页以该 ID 为排他边界。
    stream_last_id: Option<String>,
    done: bool,
    seen: HashSet<Vec<u8>>,
    seen_bytes: usize,
    batch: usize,
}

impl SessionState {
    fn remember(&mut self, key: &[u8]) -> Result<bool, String> {
        if self.seen.contains(key) {
            return Ok(false);
        }
        self.seen_bytes += key.len() + 64;
        if self.seen_bytes > 32 * 1024 * 1024 {
            return Err("去重超过 32 MiB 预算，已停止。请缩小查询范围".into());
        }
        self.seen.insert(key.to_vec());
        Ok(true)
    }
}

struct Session {
    matcher: ValueMatcher,
    flow: Mutex<Flow>,
    stop: tokio::sync::Notify,
    exe: Option<PathBuf>,
    req: ContentRequest,
    conn: RedisConnection,
    key: Vec<u8>,
    cancelled: AtomicBool,
    state: Mutex<SessionState>,
}

#[derive(Default)]
pub struct ContentSearchState {
    exe: Option<PathBuf>,
    sessions: StdMutex<HashMap<String, Arc<Session>>>,
    seq: std::sync::atomic::AtomicU64,
}

impl ContentSearchState {
    pub fn new(exe: Option<PathBuf>) -> Self {
        Self {
            exe,
            ..Self::default()
        }
    }
}

fn parse_entries(v: Value) -> Vec<(String, Vec<(String, String)>)> {
    let Value::Array(items) = v else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in items {
        let Value::Array(mut parts) = item else {
            continue;
        };
        if parts.len() < 2 {
            continue;
        }
        let fields_v = parts.remove(1);
        let first = parts.remove(0);
        let id = match first {
            // RESP2: 条目 ID 为 "毫秒-序号" 字符串
            Value::BulkString(b) => display_bytes(&b),
            Value::SimpleString(s) => s,
            // RESP3: 条目 ID 为 [毫秒, 序号]
            Value::Array(mut id_parts) => {
                if id_parts.is_empty() {
                    continue;
                }
                let ms = val_to_display(&id_parts.remove(0));
                let seq = id_parts
                    .first()
                    .map(val_to_display)
                    .unwrap_or_else(|| "0".into());
                format!("{}-{}", ms, seq)
            }
            other => val_to_display(&other),
        };
        if id.is_empty() {
            continue;
        }
        let mut fields = Vec::new();
        if let Value::Array(fv) = fields_v {
            let mut it = fv.into_iter();
            while let (Some(f), Some(val)) = (it.next(), it.next()) {
                fields.push((val_to_display(&f), val_to_display(&val)));
            }
        }
        out.push((id, fields));
    }
    out
}

fn val_to_display(v: &Value) -> String {
    match v {
        Value::BulkString(b) => display_bytes(b),
        Value::SimpleString(s) => s.clone(),
        Value::Int(i) => i.to_string(),
        Value::Double(d) => d.to_string(),
        Value::Nil => String::new(),
        _ => String::new(),
    }
}

fn parse_indexed(v: &Value) -> Vec<(i64, String)> {
    let Value::Array(items) = v else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in items {
        let Value::Array(pair) = item else { continue };
        if pair.len() < 2 {
            continue;
        }
        let idx = match &pair[0] {
            Value::Int(i) => *i,
            Value::BulkString(b) => String::from_utf8_lossy(b).parse().unwrap_or(-1),
            other => val_to_display(other).parse().unwrap_or(-1),
        };
        let val = match &pair[1] {
            Value::BulkString(b) => display_bytes(b),
            other => val_to_display(other),
        };
        if idx >= 0 {
            out.push((idx, val));
        }
    }
    out
}

async fn hscan(
    conn: &RedisConnection,
    key: &[u8],
    cursor: u64,
    pattern: &str,
    count: usize,
) -> Result<(u64, Vec<Vec<u8>>), String> {
    let r: (String, Vec<Vec<u8>>) = conn
        .query(
            redis::cmd("HSCAN")
                .arg(key)
                .arg(cursor)
                .arg("MATCH")
                .arg(pattern)
                .arg("COUNT")
                .arg(count),
        )
        .await
        .map_err(|e| friendly_redis_error(&e))?;
    Ok((r.0.parse().unwrap_or(0), r.1))
}

async fn sscan(
    conn: &RedisConnection,
    key: &[u8],
    cursor: u64,
    pattern: &str,
    count: usize,
) -> Result<(u64, Vec<Vec<u8>>), String> {
    let r: (String, Vec<Vec<u8>>) = conn
        .query(
            redis::cmd("SSCAN")
                .arg(key)
                .arg(cursor)
                .arg("MATCH")
                .arg(pattern)
                .arg("COUNT")
                .arg(count),
        )
        .await
        .map_err(|e| friendly_redis_error(&e))?;
    Ok((r.0.parse().unwrap_or(0), r.1))
}

async fn zscan(
    conn: &RedisConnection,
    key: &[u8],
    cursor: u64,
    pattern: &str,
    count: usize,
) -> Result<(u64, Vec<Vec<u8>>), String> {
    let r: (String, Vec<Vec<u8>>) = conn
        .query(
            redis::cmd("ZSCAN")
                .arg(key)
                .arg(cursor)
                .arg("MATCH")
                .arg(pattern)
                .arg("COUNT")
                .arg(count),
        )
        .await
        .map_err(|e| friendly_redis_error(&e))?;
    Ok((r.0.parse().unwrap_or(0), r.1))
}

fn text_glob(req: &ContentRequest) -> String {
    req.glob_pattern
        .clone()
        .unwrap_or_else(|| format!("*{}*", req.query))
}

fn candidate_glob(req: &ContentRequest) -> String {
    match req.mode.as_str() {
        "text" => text_glob(req),
        "regex" => match req.scan_prefix.as_deref() {
            Some(p) if !p.is_empty() => format!("{}*", p),
            _ => "*".to_string(),
        },
        _ => "*".to_string(),
    }
}

async fn next_batch(session: &Session, seq: u64) -> Result<ContentBatch, String> {
    if session.cancelled.load(Ordering::SeqCst) {
        return Err("内容搜索已停止".to_string());
    }
    let mut st = session.state.lock().await;
    if st.done {
        return Ok(ContentBatch {
            seq,
            rows: Vec::new(),
            scanned: 0,
            exhausted: true,
            server_prefilter: prefiltered(&session.req),
            bytes: 0,
            hit_bytes: 0,
            unchecked: 0,
        });
    }
    let req = &session.req;
    let key = &session.key;
    let conn = &session.conn;
    let batch = st.batch.clamp(MIN_BATCH, MAX_BATCH);
    let text = req.mode == "text";
    let mut scanned = 0u64;
    let mut unchecked = 0u64;
    let mut rows: Vec<ContentRow> = Vec::new();
    let exhausted: bool;

    match req.kind.as_str() {
        "hash" => {
            let pattern = if text {
                text_glob(req)
            } else {
                "*".to_string()
            };
            let (next, raw) = hscan(conn, key, st.cursor, &pattern, batch).await?;
            st.cursor = next;
            exhausted = next == 0;
            let mut it = raw.chunks(2);
            while let Some(pair) = it.next() {
                if pair.len() < 2 {
                    continue;
                }
                if !st.remember(&pair[0])? {
                    continue;
                }
                scanned += 1;
                let row = ContentRow {
                    field: Some(display_bytes(&pair[0])),
                    value: Some(display_bytes(&pair[1])),
                    ..Default::default()
                };
                if row.approx_bytes() > MAX_ROW_BYTES {
                    unchecked += 1;
                    continue;
                }
                rows.push(row);
            }
        }
        "set" => {
            let pattern = candidate_glob(req);
            let (next, raw) = sscan(conn, key, st.cursor, &pattern, batch).await?;
            st.cursor = next;
            exhausted = next == 0;
            for member in raw {
                if !st.remember(&member)? {
                    continue;
                }
                scanned += 1;
                let row = ContentRow {
                    member: Some(display_bytes(&member)),
                    ..Default::default()
                };
                if row.approx_bytes() > MAX_ROW_BYTES {
                    unchecked += 1;
                    continue;
                }
                rows.push(row);
            }
        }
        "zset" => {
            let pattern = candidate_glob(req);
            let (next, raw) = zscan(conn, key, st.cursor, &pattern, batch).await?;
            st.cursor = next;
            exhausted = next == 0;
            let mut it = raw.chunks(2);
            while let Some(pair) = it.next() {
                if pair.is_empty() {
                    continue;
                }
                if !st.remember(&pair[0])? {
                    continue;
                }
                scanned += 1;
                let row = ContentRow {
                    member: Some(display_bytes(&pair[0])),
                    score: Some(
                        pair.get(1)
                            .map(|s| String::from_utf8_lossy(s).into_owned())
                            .unwrap_or_default(),
                    ),
                    ..Default::default()
                };
                if row.approx_bytes() > MAX_ROW_BYTES {
                    unchecked += 1;
                    continue;
                }
                rows.push(row);
            }
        }
        "list" => {
            let start = st.pos;
            let end = start + batch as i64 - 1;
            let raw: Vec<Vec<u8>> = conn
                .query(redis::cmd("LRANGE").arg(key).arg(start).arg(end))
                .await
                .map_err(|e| friendly_redis_error(&e))?;
            if raw.is_empty() {
                st.done = true;
                exhausted = true;
            } else {
                let n = raw.len();
                for (i, v) in raw.into_iter().enumerate() {
                    scanned += 1;
                    let row = ContentRow {
                        index: Some(start + i as i64),
                        value: Some(display_bytes(&v)),
                        ..Default::default()
                    };
                    if row.approx_bytes() > MAX_ROW_BYTES {
                        unchecked += 1;
                        continue;
                    }
                    rows.push(row);
                }
                st.pos = start + n as i64;
                exhausted = n < batch;
                if exhausted {
                    st.done = true;
                }
            }
        }
        "stream" => {
            let entries = stream_rows(
                conn,
                key,
                req.min_id.as_deref(),
                req.max_id.as_deref(),
                st.stream_last_id.as_deref(),
                req.ascending,
                batch,
            )
            .await?;
            exhausted = entries.len() < batch;
            st.done = exhausted;
            for (id, fields) in entries {
                scanned += 1;
                // 超大条目也必须推进游标。
                st.stream_last_id = Some(id.clone());
                let row = ContentRow {
                    id: Some(id),
                    fields: Some(fields),
                    ..Default::default()
                };
                if row.approx_bytes() > MAX_ROW_BYTES {
                    unchecked += 1;
                } else {
                    rows.push(row);
                }
            }
        }
        "array" => {
            if !st.array_ready {
                let len: i64 = conn
                    .query(redis::cmd("ARLEN").arg(key))
                    .await
                    .map_err(|e| friendly_redis_error(&e))?;
                st.array_end = len - 1;
                st.array_ready = true;
                if len <= 0 {
                    st.done = true;
                }
            }
            if st.done {
                exhausted = true;
            } else if st.scan_start > st.array_end {
                st.done = true;
                exhausted = true;
            } else {
                let start = st.scan_start;
                let end = st.array_end;
                let v: Value = if text {
                    conn.query(
                        redis::cmd("ARGREP")
                            .arg(key)
                            .arg(start)
                            .arg("+")
                            .arg("MATCH")
                            .arg(req.query.trim())
                            .arg("WITHVALUES")
                            .arg("LIMIT")
                            .arg(batch),
                    )
                    .await
                    .map_err(|e| friendly_redis_error(&e))?
                } else if let Some(prefix) = req.scan_prefix.as_deref().filter(|p| !p.is_empty()) {
                    conn.query(
                        redis::cmd("ARGREP")
                            .arg(key)
                            .arg(start)
                            .arg("+")
                            .arg("MATCH")
                            .arg(prefix)
                            .arg("WITHVALUES")
                            .arg("LIMIT")
                            .arg(batch),
                    )
                    .await
                    .map_err(|e| friendly_redis_error(&e))?
                } else {
                    conn.query(
                        redis::cmd("ARSCAN")
                            .arg(key)
                            .arg(start)
                            .arg(end)
                            .arg("LIMIT")
                            .arg(batch),
                    )
                    .await
                    .map_err(|e| friendly_redis_error(&e))?
                };
                let items = parse_indexed(&v);
                if items.is_empty() {
                    st.done = true;
                    exhausted = true;
                } else {
                    let n = items.len();
                    let mut last_idx = start;
                    for (idx, val) in items {
                        last_idx = last_idx.max(idx);
                        scanned += 1;
                        let row = ContentRow {
                            index: Some(idx),
                            value: Some(val),
                            ..Default::default()
                        };
                        if row.approx_bytes() > MAX_ROW_BYTES {
                            unchecked += 1;
                            continue;
                        }
                        rows.push(row);
                    }
                    st.scan_start = last_idx + 1;
                    exhausted = n < batch || st.scan_start > st.array_end;
                    if exhausted {
                        st.done = true;
                    }
                }
            }
        }
        other => return Err(format!("不支持的内容容器类型：{}", other)),
    }

    // 按已读行大小估计下批条数。SCAN 的 COUNT 是提示，不能视为硬上限。
    let bytes: usize = rows.iter().map(|r| r.approx_bytes()).sum();
    if !exhausted {
        let estimate = bytes.saturating_add((unchecked as usize).saturating_mul(MAX_ROW_BYTES));
        let target = READ_BUDGET * (scanned as usize).max(1) / estimate.max(1);
        st.batch = target.clamp(MIN_BATCH, MAX_BATCH.min(st.batch * 2));
    }

    Ok(ContentBatch {
        seq,
        rows,
        scanned,
        exhausted,
        server_prefilter: prefiltered(req),
        bytes,
        hit_bytes: 0,
        unchecked,
    })
}

#[tauri::command]
pub async fn start_content_search(
    state: State<'_, RedisState>,
    sessions: State<'_, ContentSearchState>,
    req: ContentRequest,
) -> Result<String, String> {
    let query = req.query.trim();
    if query.is_empty() {
        return Err("搜索内容不能为空".to_string());
    }
    if !matches!(req.mode.as_str(), "text" | "regex" | "json") {
        return Err("未知搜索模式".to_string());
    }
    if !matches!(
        req.kind.as_str(),
        "hash" | "list" | "set" | "zset" | "stream" | "array"
    ) {
        return Err("该类型不支持内容搜索".to_string());
    }
    if req.kind == "stream" {
        checked_range(req.min_id.as_deref(), req.max_id.as_deref())?;
    }
    let matcher = ValueMatcher::build(SearchMode::parse(&req.mode).ok_or("未知搜索模式")?, query);
    if let Some(error) = matcher.error() {
        return Err(error.to_string());
    }
    let scope = Scope {
        connection_id: req.connection_id.clone(),
        connection_epoch: req.connection_epoch.clone(),
        db: req.db,
    };
    let ctx = scope.resolve(&state).await?;
    let key = b64_decode(&req.key_b64)?;

    // 新提交先让同一标签页的旧代次失效并停止取批
    let mut map = sessions
        .sessions
        .lock()
        .map_err(|_| "搜索状态锁异常".to_string())?;
    let stale: Vec<String> = map
        .iter()
        .filter(|(_, s)| s.req.tab_id == req.tab_id && s.req.generation < req.generation)
        .map(|(k, _)| k.clone())
        .collect();
    for k in stale {
        if let Some(s) = map.remove(&k) {
            s.cancelled.store(true, Ordering::SeqCst);
            s.stop.notify_one();
        }
    }
    let mut req2 = req.clone();
    req2.query = query.to_string();
    // Only use a provable literal prefix. Never narrow a hash regex to field names.
    req2.scan_prefix = matcher
        .scan_prefix()
        .filter(|p| p.is_ascii() && !p.contains(['*', '?', '[', ']', '\\']));
    req2.glob_pattern = Some(matcher.glob_pattern().to_string());
    let session = Arc::new(Session {
        exe: sessions.exe.clone(),
        stop: tokio::sync::Notify::new(),
        flow: Mutex::new(Flow::default()),
        matcher,
        req: req2,
        conn: ctx.conn.clone(),
        key,
        cancelled: AtomicBool::new(false),
        state: Mutex::new(SessionState {
            cursor: 0,
            pos: 0,
            scan_start: 0,
            array_end: 0,
            array_ready: false,
            stream_last_id: None,
            done: false,
            seen: HashSet::new(),
            seen_bytes: 0,
            batch: if req.kind == "stream" {
                250
            } else {
                INITIAL_BATCH
            },
        }),
    });
    let id = format!(
        "cs-{}-{}",
        std::process::id(),
        sessions.seq.fetch_add(1, Ordering::SeqCst) + 1
    );
    map.insert(id.clone(), session);
    Ok(id)
}

async fn read_page(session: &Session) -> Result<ContentBatch, String> {
    tokio::time::timeout(Duration::from_secs(30), next_batch(session, 0))
        .await
        .map_err(|_| "读取候选记录超时".to_string())?
}

// The next cursor depends on the last entry in the previous reply. Keep at most
// one read ahead while matching and handing the previous page to the webview.
#[derive(Default)]
struct Flow {
    next: Option<tokio::task::JoinHandle<Result<ContentBatch, String>>>,
    worker: Option<Worker>,
    pending: VecDeque<ContentRow>,
    exhausted: bool,
    last_seq: u64,
}

impl Drop for Flow {
    fn drop(&mut self) {
        if let Some(read) = self.next.take() {
            read.abort();
        }
    }
}

fn prefiltered(req: &ContentRequest) -> bool {
    match req.kind.as_str() {
        "hash" => req.mode == "text",
        "set" | "zset" | "array" => {
            req.mode == "text" || (req.mode == "regex" && req.scan_prefix.is_some())
        }
        _ => false,
    }
}

fn stream_id(id: &str) -> Result<(u64, u64), String> {
    let (ms, seq) = id.split_once('-').ok_or("Stream ID 格式应为 毫秒-序号")?;
    Ok((
        ms.parse().map_err(|_| "无效的 Stream 时间")?,
        seq.parse().map_err(|_| "无效的 Stream 序号")?,
    ))
}

fn checked_range(min: Option<&str>, max: Option<&str>) -> Result<(), String> {
    let first = min
        .filter(|v| !v.is_empty() && *v != "-")
        .map(stream_id)
        .transpose()?;
    let last = max
        .filter(|v| !v.is_empty() && *v != "+")
        .map(stream_id)
        .transpose()?;
    if matches!((first, last), (Some(a), Some(b)) if a > b) {
        return Err("起始范围不能晚于结束范围".into());
    }
    Ok(())
}

// Redis 5 也支持包含两端的范围。用完整的 u64 序号计算相邻 ID，避免浮点舍入和分页重复。
fn adjacent_id(id: &str, ascending: bool) -> Result<Option<String>, String> {
    let (ms, seq) = stream_id(id)?;
    let value = (u128::from(ms) << 64) | u128::from(seq);
    let next = if ascending {
        value.checked_add(1)
    } else {
        value.checked_sub(1)
    };
    Ok(next.map(|v| format!("{}-{}", v >> 64, v as u64)))
}

async fn stream_rows(
    conn: &RedisConnection,
    key: &[u8],
    min: Option<&str>,
    max: Option<&str>,
    after: Option<&str>,
    ascending: bool,
    count: usize,
) -> Result<Vec<(String, Vec<(String, String)>)>, String> {
    let min = min.filter(|s| !s.is_empty()).unwrap_or("-");
    let max = max.filter(|s| !s.is_empty()).unwrap_or("+");
    let (cmd, first, last) = if ascending {
        ("XRANGE", min, max)
    } else {
        ("XREVRANGE", max, min)
    };
    let cursor = if let Some(id) = after {
        // 不允许游标把读取范围扩大到选定区间之外。
        checked_range(Some(min), Some(id))?;
        checked_range(Some(id), Some(max))?;
        if id == last {
            return Ok(Vec::new());
        }
        let Some(next) = adjacent_id(id, ascending)? else {
            return Ok(Vec::new());
        };
        next
    } else {
        first.to_owned()
    };
    let value: Value = conn
        .query(
            redis::cmd(cmd)
                .arg(key)
                .arg(cursor)
                .arg(last)
                .arg("COUNT")
                .arg(count),
        )
        .await
        .map_err(|e| friendly_redis_error(&e))?;
    Ok(parse_entries(value))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamRangePage {
    entries: Vec<super::streams::StreamEntry>,
    has_more: bool,
    next_limit: usize,
}

/// 无关键词时，一次请求只读一页。翻页由界面传回边界 ID，不创建搜索会话或预取正文。
#[tauri::command]
pub async fn stream_range_page(
    state: State<'_, RedisState>,
    scope: Scope,
    key_b64: String,
    min_id: Option<String>,
    max_id: Option<String>,
    after_id: Option<String>,
    ascending: bool,
    limit: usize,
) -> Result<StreamRangePage, String> {
    let (min, max) = (min_id.as_deref(), max_id.as_deref());
    checked_range(min, max)?;
    let key = b64_decode(&key_b64)?;
    let ctx = scope.resolve(&state).await?;
    let count = limit.clamp(1, 200);
    let rows = tokio::time::timeout(
        Duration::from_secs(30),
        stream_rows(
            &ctx.conn,
            &key,
            min,
            max,
            after_id.as_deref(),
            ascending,
            count,
        ),
    )
    .await
    .map_err(|_| "读取 Stream 消息超时".to_string())??;
    let raw_count = rows.len();
    let mut bytes = 0;
    let mut entries = Vec::new();
    for (id, fields) in rows {
        let size = id.len()
            + 64
            + fields
                .iter()
                .map(|(k, v)| k.len() + v.len() + 8)
                .sum::<usize>();
        // 至少交付一条完整消息，未交付的记录由下一次按实际末行 ID 重新读取。
        if bytes > 0 && bytes + size > IPC_SOFT_BUDGET {
            break;
        }
        bytes += size;
        entries.push(super::streams::StreamEntry { id, fields });
    }
    let edge = if ascending { max } else { min };
    let has_more = entries.len() < raw_count
        || (raw_count == count && entries.last().is_some_and(|e| Some(e.id.as_str()) != edge));
    let next_limit = if entries.is_empty() {
        200
    } else {
        (IPC_SOFT_BUDGET * entries.len() / bytes).clamp(1, 200)
    };
    Ok(StreamRangePage {
        entries,
        has_more,
        next_limit,
    })
}

impl Flow {
    async fn read(
        &mut self,
        session: &Arc<Session>,
        seq: u64,
        limit: usize,
    ) -> Result<ContentBatch, String> {
        if seq != self.last_seq + 1 {
            return Err("搜索批次已失效".into());
        }
        self.last_seq = seq;
        let req = &session.req;
        let mut result = ContentBatch {
            seq,
            rows: vec![],
            scanned: 0,
            exhausted: false,
            unchecked: 0,
            server_prefilter: prefiltered(req),
            bytes: 0,
            hit_bytes: 0,
        };
        if self.pending.is_empty() && !self.exhausted {
            let mut page = match self.next.take() {
                Some(job) => job.await.map_err(|e| e.to_string())??,
                None => read_page(session).await?,
            };
            self.exhausted = page.exhausted;
            result.scanned = page.scanned;
            result.bytes = page.bytes;
            result.unchecked = page.unchecked;
            if !self.exhausted && !session.cancelled.load(Ordering::Relaxed) {
                let source = session.clone();
                self.next = Some(tokio::spawn(async move { read_page(&source).await }));
            }
            if req.mode == "regex" && !page.rows.is_empty() {
                let exe = session.exe.as_deref().ok_or("无法定位正则匹配程序")?;
                let ids =
                    regex_hits(&mut self.worker, exe, &req.kind, &req.query, &page.rows).await?;
                let mut ids = ids.into_iter().peekable();
                for (i, row) in page.rows.into_iter().enumerate() {
                    if ids.peek() == Some(&i) {
                        ids.next();
                        self.pending.push_back(row);
                    }
                }
            } else if !page.rows.is_empty() {
                let job = session.clone();
                self.pending = tokio::task::spawn_blocking(move || {
                    let tester = build_row_tester(&job.req.kind, &job.matcher);
                    page.rows
                        .drain(..)
                        .take_while(|_| !job.cancelled.load(Ordering::Relaxed))
                        .filter(|row| tester.matches(row))
                        .collect()
                })
                .await
                .map_err(|e| e.to_string())?;
            }
        }
        // Bound IPC separately from Redis batches. Pausing at N hits never drops
        // the tail of a page or re-counts a page on resume.
        while result.rows.len() < limit && result.hit_bytes < IPC_SOFT_BUDGET {
            let Some(row) = self.pending.pop_front() else {
                break;
            };
            result.hit_bytes += row.approx_bytes() + 128;
            result.rows.push(row);
        }
        result.exhausted = self.exhausted && self.pending.is_empty();
        Ok(result)
    }
}

#[tauri::command]
pub async fn read_content_batch(
    sessions: State<'_, ContentSearchState>,
    session_id: String,
    seq: u64,
    limit: Option<usize>,
) -> Result<ContentBatch, String> {
    let session = {
        let map = sessions
            .sessions
            .lock()
            .map_err(|_| "搜索状态锁异常".to_string())?;
        map.get(&session_id)
            .cloned()
            .ok_or_else(|| "内容搜索会话已停止或失效".to_string())?
    };
    let mut flow = session
        .flow
        .try_lock()
        .map_err(|_| "上一批还在读取中".to_string())?;
    tokio::select! {
        res = flow.read(&session, seq, limit.unwrap_or(200).clamp(1,200)) => res,
        _ = session.stop.notified() => Err("内容搜索已停止".into()),
    }
}

#[tauri::command]
pub async fn stop_content_search(
    sessions: State<'_, ContentSearchState>,
    session_id: String,
) -> Result<(), String> {
    let mut map = sessions
        .sessions
        .lock()
        .map_err(|_| "搜索状态锁异常".to_string())?;
    if let Some(s) = map.remove(&session_id) {
        s.cancelled.store(true, Ordering::SeqCst);
        s.stop.notify_one();
    }
    Ok(())
}

#[cfg(test)]
mod range_tests {
    use super::*;

    #[test]
    fn stream_cursor_carries_across_milliseconds() {
        let last = "41-18446744073709551615";
        assert_eq!(adjacent_id(last, true).unwrap().as_deref(), Some("42-0"));
        assert_eq!(adjacent_id("42-0", false).unwrap().as_deref(), Some(last));
        assert_eq!(adjacent_id("0-0", false).unwrap(), None);
        assert_eq!(
            adjacent_id("18446744073709551615-18446744073709551615", true).unwrap(),
            None
        );
    }
}
