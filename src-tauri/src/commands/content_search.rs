//! 详情内三模式内容搜索的后端：Rust 负责连接绑定、候选分批、字节预算、取消与游标；
//! 纯匹配逻辑由前端 TypeScript matcher 在 Web Worker 中执行。
//! 六种容器：hash / list / set / zset / stream / array。

use super::scope::{b64_decode, display_bytes, friendly_redis_error, Scope};
use crate::redis_client::{RedisConnection, RedisState};
use redis::Value;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;
use tauri::State;
use tokio::sync::Mutex;

/// 单个候选记录的展示文本上限，超过时不完整检查并显式计入 `unchecked`。
const MAX_ROW_BYTES: usize = 512 * 1024;
const INITIAL_BATCH: usize = 2000;
const MIN_BATCH: usize = 100;
const MAX_BATCH: usize = 2000;
/// 单次 IPC 软预算（按上一批实际大小自适应收缩批次）。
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
    /// 前端 matcher 计算出的服务端预筛 glob（text 模式使用；缺省按查询生成）。
    #[serde(default)]
    pub glob_pattern: Option<String>,
    /// 正则可证明安全的前缀（不含 i/m 标志且以 ^ 开头）。
    #[serde(default)]
    pub scan_prefix: Option<String>,
}

#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct ContentRow {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub index: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub member: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub score: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fields: Option<Vec<[String; 2]>>,
}

impl ContentRow {
    fn approx_bytes(&self) -> usize {
        self.field.as_ref().map_or(0, |s| s.len())
            + self.value.as_ref().map_or(0, |s| s.len())
            + self.member.as_ref().map_or(0, |s| s.len())
            + self.score.as_ref().map_or(0, |s| s.len())
            + self.id.as_ref().map_or(0, |s| s.len())
            + self.fields.as_ref().map_or(0, |fs| fs.iter().map(|p| p[0].len() + p[1].len()).sum())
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
}

struct SessionState {
    cursor: u64,
    pos: i64,
    scan_start: i64,
    array_end: i64,
    array_ready: bool,
    /// 下一批 XREVRANGE 的结束边界（已按上一批最后一条 ID 排他递减）。
    stream_end: Option<String>,
    /// 上一批最后读到的 ID，用于去掉分页边界重复项。
    stream_last_id: Option<String>,
    done: bool,
    seen: HashSet<Vec<u8>>,
    batch: usize,
}

struct Session {
    req: ContentRequest,
    conn: RedisConnection,
    key: Vec<u8>,
    cancelled: AtomicBool,
    state: Mutex<SessionState>,
}

#[derive(Default)]
pub struct ContentSearchState {
    sessions: StdMutex<HashMap<String, Arc<Session>>>,
    seq: std::sync::atomic::AtomicU64,
}

fn val_string_list(v: &Value) -> Vec<Vec<u8>> {
    match v {
        Value::Array(items) => items
            .iter()
            .map(|x| match x {
                Value::BulkString(b) => b.clone(),
                Value::SimpleString(s) => s.as_bytes().to_vec(),
                Value::Int(i) => i.to_string().into_bytes(),
                _ => Vec::new(),
            })
            .collect(),
        _ => Vec::new(),
    }
}

fn parse_entries(v: Value) -> Vec<(String, Vec<[String; 2]>)> {
    let Value::Array(items) = v else { return Vec::new() };
    let mut out = Vec::new();
    for item in items {
        let Value::Array(mut parts) = item else { continue };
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
                let seq = id_parts.first().map(val_to_display).unwrap_or_else(|| "0".into());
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
                fields.push([val_to_display(&f), val_to_display(&val)]);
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
    let Value::Array(items) = v else { return Vec::new() };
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

async fn hscan(conn: &RedisConnection, key: &[u8], cursor: u64, pattern: &str, count: usize) -> Result<(u64, Vec<Vec<u8>>), String> {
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

async fn sscan(conn: &RedisConnection, key: &[u8], cursor: u64, pattern: &str, count: usize) -> Result<(u64, Vec<Vec<u8>>), String> {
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

async fn zscan(conn: &RedisConnection, key: &[u8], cursor: u64, pattern: &str, count: usize) -> Result<(u64, Vec<Vec<u8>>), String> {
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
    req.glob_pattern.clone().unwrap_or_else(|| format!("*{}*", req.query))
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
            server_prefilter: session.req.mode == "text",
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
    let mut exhausted = false;

    match req.kind.as_str() {
        "hash" => {
            let pattern = if text { text_glob(req) } else { "*".to_string() };
            let (next, raw) = hscan(conn, key, st.cursor, &pattern, batch).await?;
            st.cursor = next;
            exhausted = next == 0;
            let mut it = raw.chunks(2);
            while let Some(pair) = it.next() {
                if pair.len() < 2 {
                    continue;
                }
                if !st.seen.insert(pair[0].clone()) {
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
                if !st.seen.insert(member.clone()) {
                    continue;
                }
                scanned += 1;
                let row = ContentRow { member: Some(display_bytes(&member)), ..Default::default() };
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
                if !st.seen.insert(pair[0].clone()) {
                    continue;
                }
                scanned += 1;
                let row = ContentRow {
                    member: Some(display_bytes(&pair[0])),
                    score: Some(pair.get(1).map(|s| String::from_utf8_lossy(s).into_owned()).unwrap_or_default()),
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
                    let row = ContentRow { index: Some(start + i as i64), value: Some(display_bytes(&v)), ..Default::default() };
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
            let end = req.max_id.clone().filter(|s| !s.is_empty()).unwrap_or_else(|| "+".to_string());
            let end = st.stream_end.clone().unwrap_or(end);
            let min = req.min_id.clone().filter(|s| !s.is_empty()).unwrap_or_else(|| "-".to_string());
            let v: Value = conn
                .query(redis::cmd("XREVRANGE").arg(key).arg(&end).arg(&min).arg("COUNT").arg(batch))
                .await
                .map_err(|e| friendly_redis_error(&e))?;
            let entries = parse_entries(v);
            if entries.is_empty() {
                st.done = true;
                exhausted = true;
            } else {
                let raw_count = entries.len();
                let mut last_id: Option<String> = None;
                for (id, fields) in entries {
                    // 分页边界重复项只计一次
                    if st.stream_last_id.as_deref() == Some(id.as_str()) {
                        continue;
                    }
                    scanned += 1;
                    let row = ContentRow { id: Some(id.clone()), fields: Some(fields), ..Default::default() };
                    if row.approx_bytes() > MAX_ROW_BYTES {
                        unchecked += 1;
                    } else {
                        rows.push(row);
                    }
                    last_id = Some(id);
                }
                if last_id.is_some() {
                    st.stream_last_id = last_id.clone();
                }
                // 下一批使用排他上界（比最后一条 ID 小一点）
                if let Some(last) = st.stream_last_id.clone() {
                    match prev_stream_id(&last) {
                        Some(prev) => {
                            st.stream_end = Some(prev);
                            if raw_count < batch {
                                st.done = true;
                                exhausted = true;
                            }
                        }
                        None => {
                            st.done = true;
                            exhausted = true;
                        }
                    }
                } else if raw_count < batch {
                    st.done = true;
                    exhausted = true;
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
                        let row = ContentRow { index: Some(idx), value: Some(val), ..Default::default() };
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

    // 按实际编码大小自适应下一批大小，让单次 IPC 尽量控制在 1 MiB 内
    let bytes: usize = rows.iter().map(|r| r.approx_bytes()).sum();
    if bytes > IPC_SOFT_BUDGET && st.batch > MIN_BATCH {
        st.batch = (st.batch / 2).max(MIN_BATCH);
    } else if bytes < IPC_SOFT_BUDGET / 6 && st.batch < MAX_BATCH && !exhausted {
        st.batch = (st.batch * 2).min(MAX_BATCH);
    }

    Ok(ContentBatch {
        seq,
        rows,
        scanned,
        exhausted,
        server_prefilter: text,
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
    if !matches!(req.kind.as_str(), "hash" | "list" | "set" | "zset" | "stream" | "array") {
        return Err("该类型不支持内容搜索".to_string());
    }
    let scope = Scope { connection_id: req.connection_id.clone(), connection_epoch: req.connection_epoch.clone(), db: req.db };
    let ctx = scope.resolve(&state).await?;
    let key = b64_decode(&req.key_b64)?;

    // 新提交先让同一标签页的旧代次失效并停止取批
    let mut map = sessions.sessions.lock().map_err(|_| "搜索状态锁异常".to_string())?;
    let stale: Vec<String> = map
        .iter()
        .filter(|(_, s)| s.req.tab_id == req.tab_id && s.req.generation < req.generation)
        .map(|(k, _)| k.clone())
        .collect();
    for k in stale {
        if let Some(s) = map.remove(&k) {
            s.cancelled.store(true, Ordering::SeqCst);
        }
    }
    let mut req2 = req.clone();
    req2.query = query.to_string();
    let session = Arc::new(Session {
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
            stream_end: None,
            stream_last_id: None,
            done: false,
            seen: HashSet::new(),
            batch: INITIAL_BATCH,
        }),
    });
    let id = format!("cs-{}-{}", std::process::id(), sessions.seq.fetch_add(1, Ordering::SeqCst) + 1);
    map.insert(id.clone(), session);
    Ok(id)
}

#[tauri::command]
pub async fn read_content_batch(
    sessions: State<'_, ContentSearchState>,
    session_id: String,
    seq: u64,
) -> Result<ContentBatch, String> {
    let session = {
        let map = sessions.sessions.lock().map_err(|_| "搜索状态锁异常".to_string())?;
        map.get(&session_id).cloned().ok_or_else(|| "内容搜索会话已停止或失效".to_string())?
    };
    let fut = next_batch(&session, seq);
    match tokio::time::timeout(Duration::from_secs(30), fut).await {
        Ok(r) => r,
        Err(_) => Err("读取候选记录超时".to_string()),
    }
}

#[tauri::command]
pub async fn stop_content_search(sessions: State<'_, ContentSearchState>, session_id: String) -> Result<(), String> {
    let mut map = sessions.sessions.lock().map_err(|_| "搜索状态锁异常".to_string())?;
    if let Some(s) = map.remove(&session_id) {
        s.cancelled.store(true, Ordering::SeqCst);
    }
    Ok(())
}

pub fn prev_stream_id(id: &str) -> Option<String> {
    let (ms, seq) = match id.split_once('-') {
        Some((m, s)) => (m.parse::<u64>().ok()?, s.parse::<u64>().ok()?),
        None => (id.parse::<u64>().ok()?, 0),
    };
    if seq > 0 {
        Some(format!("{}-{}", ms, seq - 1))
    } else if ms > 0 {
        Some(format!("{}-{}", ms - 1, u64::MAX))
    } else {
        None
    }
}
