//! 作用域浏览：原始字节键名扫描、可见行元数据批查、二进制安全的 Key 详情与写操作。
//! 所有命令都显式携带 Scope（连接 + 代次 + DB），不依赖 active_id。

use super::keys::{format_redis_value, parse_command_line, quote_bytes, ArrayItem, HashField, KeyValue, ZSetMember};
use super::scope::{b64_decode, b64_encode, display_bytes, friendly_redis_error, now_ms, Scope};
use crate::redis_client::{is_write_command, connection_state_command, RedisState, ScopeCtx, READ_ONLY_ERROR};
use redis::aio::{ConnectionLike, MultiplexedConnection};
use redis::Value;
use serde::Serialize;
use std::collections::HashSet;
use std::time::{Duration, Instant};
use tauri::State;

/// 浏览单次调用最长占用（超时后返回当前游标，UI 可继续）。
const BROWSE_BUDGET: Duration = Duration::from_millis(1500);
const MAX_BROWSE_COUNT: u64 = 5000;
/// 普通浏览默认每页 200 条。
const DEFAULT_BROWSE_COUNT: u64 = 200;
/// String 详情预览最多读取 64 KiB。
pub(crate) const STRING_PREVIEW_BYTES: usize = 64 * 1024;
const DEFAULT_DETAIL_LIMIT: usize = 500;
const MAX_DETAIL_LIMIT: usize = 20_000;
const MAX_META_KEYS: usize = 2000;
const META_CHUNK: usize = 40;

// ─── 浏览 Key 名 ─────────────────────────────────────────────────────────────

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct BrowseKey {
    pub key_b64: String,
    pub display_name: String,
    pub key_type: String,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct BrowseResult {
    pub cursor: String,
    pub keys: Vec<BrowseKey>,
    /// 本次调用中实际检查的候选键数量（含已过滤掉的）。
    pub scanned: u64,
    pub exhausted: bool,
}

fn val_type(v: &Value) -> String {
    match v {
        Value::SimpleString(s) => s.clone(),
        Value::BulkString(b) => String::from_utf8_lossy(b).into_owned(),
        Value::Okay => "ok".into(),
        Value::Nil => "none".into(),
        _ => "unknown".into(),
    }
}

fn val_str_lossy(v: &Value) -> String {
    match v {
        Value::SimpleString(s) => s.clone(),
        Value::BulkString(b) => String::from_utf8_lossy(b).into_owned(),
        Value::Int(i) => i.to_string(),
        Value::Double(d) => d.to_string(),
        Value::Okay => "OK".into(),
        _ => String::new(),
    }
}

/// 一轮原生 SCAN（原始字节键名）。返回 (next_cursor, [(key, type)])。
async fn scan_bytes_step(
    con: &mut MultiplexedConnection,
    cursor: u64,
    pattern: &str,
    count: u64,
    filter_type: &str,
    typed_scan: &mut bool,
    with_types: bool,
) -> Result<(u64, Vec<(Vec<u8>, String)>), String> {
    let base = || {
        let mut c = redis::cmd("SCAN");
        c.arg(cursor).arg("MATCH").arg(pattern).arg("COUNT").arg(count);
        c
    };
    let mut typed = false;
    let (next, batch): (u64, Vec<Vec<u8>>) = if !filter_type.is_empty() && *typed_scan {
        match base().arg("TYPE").arg(filter_type).query_async::<(u64, Vec<Vec<u8>>)>(con).await {
            Ok(r) => {
                typed = true;
                r
            }
            Err(e) if e.is_io_error() || e.is_timeout() || e.is_connection_dropped() || e.is_connection_refusal() => {
                return Err(friendly_redis_error(&e));
            }
            Err(_) => {
                *typed_scan = false;
                base().query_async(con).await.map_err(|e| friendly_redis_error(&e))?
            }
        }
    } else {
        base().query_async(con).await.map_err(|e| friendly_redis_error(&e))?
    };
    if typed {
        let t = filter_type.to_string();
        return Ok((next, batch.into_iter().map(|k| (k, t.clone())).collect()));
    }
    if batch.is_empty() {
        return Ok((next, Vec::new()));
    }
    if filter_type.is_empty() {
        if !with_types {
            return Ok((next, batch.into_iter().map(|k| (k, String::new())).collect()));
        }
        // 仍需要类型：一次 Pipeline 取全量 TYPE
        let mut out = Vec::with_capacity(batch.len());
        for chunk in batch.chunks(128) {
            let mut pipe = redis::pipe();
            for k in chunk {
                pipe.cmd("TYPE").arg(k.as_slice());
            }
            let types: Vec<Value> = pipe.query_async(con).await.map_err(|e| friendly_redis_error(&e))?;
            for (k, t) in chunk.iter().zip(types) {
                out.push((k.clone(), val_type(&t)));
            }
        }
        return Ok((next, out));
    }
    let mut out = Vec::new();
    for chunk in batch.chunks(128) {
        let mut pipe = redis::pipe();
        for k in chunk {
            pipe.cmd("TYPE").arg(k.as_slice());
        }
        let types: Vec<Value> = pipe.query_async(con).await.map_err(|e| friendly_redis_error(&e))?;
        for (k, t) in chunk.iter().zip(types) {
            let ty = val_type(&t);
            if ty == filter_type {
                out.push((k.clone(), ty));
            }
        }
    }
    Ok((next, out))
}

async fn scan_node_bytes(
    con: &mut MultiplexedConnection,
    cursor: u64,
    pattern: &str,
    target: usize,
    with_types: bool,
    filter_type: &str,
) -> Result<(u64, Vec<(Vec<u8>, String)>, u64), String> {
    let deadline = Instant::now() + BROWSE_BUDGET;
    let mut cur = cursor;
    let mut out: Vec<(Vec<u8>, String)> = Vec::new();
    let mut seen: HashSet<Vec<u8>> = HashSet::new();
    let mut scanned = 0u64;
    let mut typed_scan = !filter_type.is_empty();
    loop {
        let remaining = target.saturating_sub(out.len()).max(50) as u64;
        let count = remaining.clamp(100, if with_types { 500 } else { 4000 });
        let (next, entries) = scan_bytes_step(con, cur, pattern, count, filter_type, &mut typed_scan, with_types).await?;
        scanned += entries.len() as u64;
        cur = next;
        for (k, t) in entries {
            if !with_types || seen.insert(k.clone()) {
                out.push((k, t));
            }
        }
        if cur == 0 || out.len() >= target || Instant::now() >= deadline {
            break;
        }
    }
    Ok((cur, out, scanned))
}

fn to_browse_keys(entries: Vec<(Vec<u8>, String)>) -> Vec<BrowseKey> {
    entries
        .into_iter()
        .map(|(k, t)| BrowseKey {
            key_b64: b64_encode(&k),
            display_name: display_bytes(&k),
            key_type: t,
        })
        .collect()
}

/// 浏览 / 搜索 Key 名。`exact=true` 时把 pattern 当作字面原始 Key（不解释 * ? [）。
#[tauri::command]
pub async fn browse_keys(
    state: State<'_, RedisState>,
    scope: Scope,
    pattern: Option<String>,
    exact: Option<bool>,
    cursor: Option<String>,
    count: Option<u64>,
    key_type: Option<String>,
) -> Result<BrowseResult, String> {
    let ctx = scope.resolve(&state).await?;
    let raw = browse_raw(&ctx, pattern, exact, cursor, count, key_type, true).await?;
    Ok(BrowseResult {
        cursor: raw.cursor, keys: to_browse_keys(raw.keys),
        scanned: raw.scanned, exhausted: raw.exhausted,
    })
}

pub(super) struct RawPage {
    pub cursor: String,
    pub keys: Vec<(Vec<u8>, String)>,
    pub scanned: u64,
    pub exhausted: bool,
}

pub(super) async fn browse_raw(
    ctx: &ScopeCtx, pattern: Option<String>, exact: Option<bool>, cursor: Option<String>,
    count: Option<u64>, key_type: Option<String>, with_types: bool,
) -> Result<RawPage, String> {
    let pattern = pattern.unwrap_or_else(|| "*".to_string());
    let pattern = if !exact.unwrap_or(false) && pattern.trim().is_empty() { "*".to_string() } else { pattern };
    let target = count.unwrap_or(DEFAULT_BROWSE_COUNT).clamp(1, MAX_BROWSE_COUNT) as usize;
    let filter_raw = key_type.unwrap_or_default().trim().to_lowercase();
    let filter = if filter_raw.is_empty() || filter_raw == "all" { String::new() } else { filter_raw };
    let cursor_str = cursor.unwrap_or_else(|| "0".to_string());

    // 精确模式：直接按原始 Key 查 TYPE，绝不把 * ? [ 当通配符
    if exact.unwrap_or(false) {
        let raw = pattern.as_bytes();
        let t: String = ctx
            .conn
            .query(&redis::cmd("TYPE").arg(raw))
            .await
            .map_err(|e| friendly_redis_error(&e))?;
        let mut keys = Vec::new();
        if t != "none" && (filter.is_empty() || t == filter) {
            keys.push((raw.to_vec(), t));
        }
        return Ok(RawPage { cursor: "0".into(), keys, scanned: 1, exhausted: true });
    }

    let is_cluster = ctx.entry.mode == "cluster";
    if !is_cluster {
        let mut con = ctx.masters[0].1.clone();
        let cur: u64 = cursor_str.parse().unwrap_or(0);
        let (next, entries, scanned) = scan_node_bytes(&mut con, cur, &pattern, target, with_types, &filter).await?;
        return Ok(RawPage {
            cursor: next.to_string(),
            keys: entries,
            scanned,
            exhausted: next == 0,
        });
    }

    // Cluster：每个主节点独立游标
    let num_nodes = ctx.masters.len();
    let mut node_cursors = vec![0u64; num_nodes];
    if cursor_str != "0" {
        for part in cursor_str.split(';') {
            if let Some((i, c)) = part.split_once(':') {
                if let (Ok(i), Ok(c)) = (i.parse::<usize>(), c.parse::<u64>()) {
                    if i < num_nodes {
                        node_cursors[i] = c;
                    }
                }
            }
        }
    }
    let per_node = (target / num_nodes).max(50);
    let mut all = Vec::new();
    let mut scanned = 0u64;
    let mut errors = Vec::new();
    for (idx, (_addr, con)) in ctx.masters.iter().enumerate() {
        if cursor_str != "0" && node_cursors[idx] == 0 {
            continue;
        }
        let mut c = con.clone();
        match scan_node_bytes(&mut c, node_cursors[idx], &pattern, per_node, with_types, &filter).await {
            Ok((next, entries, s)) => {
                node_cursors[idx] = next;
                scanned += s;
                all.extend(entries);
            }
            Err(e) => errors.push(e),
        }
    }
    if (!with_types || all.is_empty()) && !errors.is_empty() {
        return Err(errors.remove(0));
    }
    if with_types {
        let mut seen = HashSet::new();
        all.retain(|(k, _)| seen.insert(k.clone()));
    }
    let exhausted = node_cursors.iter().all(|&c| c == 0);
    let cursor = if exhausted {
        "0".to_string()
    } else {
        node_cursors.iter().enumerate().map(|(i, c)| format!("{}:{}", i, c)).collect::<Vec<_>>().join(";")
    };
    Ok(RawPage { cursor, keys: all, scanned, exhausted })
}

// ─── 元数据批查 ──────────────────────────────────────────────────────────────

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Metric {
    pub state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl Metric {
    fn ok(v: impl ToString) -> Self {
        Self { state: "ok".into(), value: Some(v.to_string()), reason: None }
    }
    fn state(state: &str, reason: impl Into<String>) -> Self {
        Self { state: state.into(), value: None, reason: Some(reason.into()) }
    }
    fn error_from(v: &Value) -> Self {
        let msg = match v {
            Value::ServerError(e) => {
                let s = format!("{} {}", e.code(), e.details().unwrap_or(""));
                let l = s.to_lowercase();
                if l.contains("noperm") {
                    return Self::state("denied", format!("无权限：{}", s.trim()));
                }
                if l.contains("unknown command") || l.contains("unknown subcommand") {
                    return Self::state("unsupported", format!("命令不可用：{}", s.trim()));
                }
                s
            }
            _ => "未知错误".to_string(),
        };
        Self::state("error", msg)
    }
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct KeyMeta {
    pub key_b64: String,
    pub display_name: String,
    pub key_type: Option<String>,
    pub name_bytes: String,
    pub logical: Metric,
    pub unit: String,
    pub memory_bytes: Metric,
    pub pttl_ms: Metric,
    pub observed_at: String,
}

fn unit_for(t: &str) -> &'static str {
    match t {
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

fn parse_array_info(v: &Value) -> Option<(i64, i64)> {
    // RESP2: flat [k, v, ...]；RESP3: Map
    let mut count = None;
    let mut len = None;
    let mut take = |k: String, val: &Value| {
        let n = match val {
            Value::Int(i) => Some(*i),
            Value::BulkString(b) => String::from_utf8_lossy(b).parse::<i64>().ok(),
            Value::SimpleString(s) => s.parse::<i64>().ok(),
            _ => None,
        };
        if k == "count" {
            count = n;
        } else if k == "len" {
            len = n;
        }
    };
    match v {
        Value::Map(m) => {
            for (k, val) in m {
                take(val_str_lossy(k), val);
            }
        }
        Value::Array(items) => {
            let mut it = items.chunks(2);
            for pair in &mut it {
                if pair.len() == 2 {
                    take(val_str_lossy(&pair[0]), &pair[1]);
                }
            }
        }
        _ => return None,
    }
    Some((count?, len?))
}

#[tauri::command]
pub async fn get_key_meta_batch(
    state: State<'_, RedisState>,
    scope: Scope,
    keys_b64: Vec<String>,
    samples: Option<u32>,
) -> Result<Vec<KeyMeta>, String> {
    if keys_b64.len() > MAX_META_KEYS {
        return Err(format!("一次最多查询 {} 个 Key 的元数据", MAX_META_KEYS));
    }
    let ctx = scope.resolve(&state).await?;
    let samples = samples.unwrap_or(5).min(100);
    let observed_at = now_ms();
    let decoded: Vec<Result<Vec<u8>, String>> = keys_b64.iter().map(|s| b64_decode(s)).collect();
    let mut metas: Vec<Option<KeyMeta>> = vec![None; keys_b64.len()];

    // 第一轮：TYPE + PTTL + MEMORY USAGE（每 40 个 Key 一个 Pipeline，≤120 条命令）
    let mut second_round: Vec<(usize, Vec<u8>, String)> = Vec::new();
    for (base, chunk) in (0..keys_b64.len()).collect::<Vec<_>>().chunks(META_CHUNK).enumerate() {
        let indices: Vec<usize> = chunk.to_vec();
        let mut pipe = redis::pipe();
        let mut valid: Vec<(usize, Vec<u8>)> = Vec::new();
        for &idx in &indices {
            match &decoded[idx] {
                Ok(raw) => {
                    pipe.cmd("TYPE").arg(raw.as_slice());
                    pipe.cmd("PTTL").arg(raw.as_slice());
                    pipe.cmd("MEMORY").arg("USAGE").arg(raw.as_slice()).arg("SAMPLES").arg(samples);
                    valid.push((idx, raw.clone()));
                }
                Err(e) => {
                    metas[idx] = Some(KeyMeta {
                        key_b64: keys_b64[idx].clone(),
                        display_name: keys_b64[idx].clone(),
                        key_type: None,
                        name_bytes: "0".into(),
                        logical: Metric::state("error", e.clone()),
                        unit: "unknown".into(),
                        memory_bytes: Metric::state("error", e.clone()),
                        pttl_ms: Metric::state("error", e.clone()),
                        observed_at: observed_at.clone(),
                    });
                }
            }
        }
        if valid.is_empty() {
            continue;
        }
        let replies = ctx
            .conn
            .packed(&pipe, 0, valid.len() * 3)
            .await
            .map_err(|e| {
                let _ = base;
                friendly_redis_error(&e)
            })?;
        for (i, (idx, raw)) in valid.iter().enumerate() {
            let r = replies.get(i * 3..i * 3 + 3).unwrap_or(&[]);
            let (type_v, ttl_v, mem_v) = (&r[0], &r[1], &r[2]);
            let mut key_type: Option<String> = None;
            let mut pttl = Metric::state("pending", "等待");
            let mut memory = Metric::state("pending", "等待");

            match type_v {
                Value::ServerError(_) => {
                    let m = Metric::error_from(type_v);
                    pttl = m.clone();
                    memory = m.clone();
                }
                v => {
                    let t = val_type(v);
                    if t == "none" || t.is_empty() {
                        pttl = Metric::state("missing", "键不存在或已过期");
                        memory = Metric::state("missing", "键不存在或已过期");
                    } else {
                        key_type = Some(t);
                        pttl = match ttl_v {
                            Value::Int(-1) => Metric::ok("-1"),
                            Value::Int(n) if *n >= 0 => Metric::ok(n),
                            Value::Int(-2) | Value::Nil => Metric::state("missing", "键不存在或已过期"),
                            Value::ServerError(_) => Metric::error_from(ttl_v),
                            other => Metric::ok(val_str_lossy(other)),
                        };
                        memory = match mem_v {
                            Value::Int(n) if *n >= 0 => Metric::ok(n),
                            Value::Nil => Metric::state("missing", "键不存在或已过期"),
                            Value::ServerError(_) => Metric::error_from(mem_v),
                            _ => Metric::state("error", "MEMORY USAGE 返回为空"),
                        };
                    }
                }
            }
            let unit = key_type.as_deref().map(unit_for).unwrap_or("unknown").to_string();
            // 键不存在或 TYPE 被拒绝时，逻辑长度不进入第二轮，应与首轮状态一致（missing/denied/error），不能停留在 pending
            let logical = if key_type.is_none() { memory.clone() } else { Metric::state("pending", "等待") };
            let meta = KeyMeta {
                key_b64: keys_b64[*idx].clone(),
                display_name: display_bytes(raw),
                key_type: key_type.clone(),
                name_bytes: raw.len().to_string(),
                logical,
                unit,
                memory_bytes: memory,
                pttl_ms: pttl,
                observed_at: observed_at.clone(),
            };
            metas[*idx] = Some(meta);
            if let Some(t) = key_type {
                if matches!(t.as_str(), "string" | "hash" | "list" | "set" | "zset" | "stream" | "array") {
                    second_round.push((*idx, raw.clone(), t));
                }
            }
        }
    }

    // 第二轮：按类型的逻辑大小
    for chunk in second_round.chunks(META_CHUNK) {
        let mut pipe = redis::pipe();
        for (_, raw, t) in chunk {
            match t.as_str() {
                "string" => {
                    pipe.cmd("STRLEN").arg(raw.as_slice());
                }
                "hash" => {
                    pipe.cmd("HLEN").arg(raw.as_slice());
                }
                "list" => {
                    pipe.cmd("LLEN").arg(raw.as_slice());
                }
                "set" => {
                    pipe.cmd("SCARD").arg(raw.as_slice());
                }
                "zset" => {
                    pipe.cmd("ZCARD").arg(raw.as_slice());
                }
                "stream" => {
                    pipe.cmd("XLEN").arg(raw.as_slice());
                }
                "array" => {
                    pipe.cmd("ARINFO").arg(raw.as_slice());
                }
                _ => {
                    pipe.cmd("PING");
                }
            }
        }
        let replies = ctx
            .conn
            .packed(&pipe, 0, chunk.len())
            .await
            .map_err(|e| friendly_redis_error(&e))?;
        for (i, (idx, _raw, t)) in chunk.iter().enumerate() {
            let reply = replies.get(i).unwrap_or(&Value::Nil);
            let logical = match (&**t, reply) {
                ("array", Value::ServerError(_)) => {
                    let m = Metric::error_from(reply);
                    if m.state == "unsupported" {
                        Metric::state("unsupported", "当前 Redis 不支持 ARINFO（需要 8.8+）")
                    } else {
                        m
                    }
                }
                ("array", v) => match parse_array_info(v) {
                    Some((count, len)) => Metric::ok(format!("{} 元素 / 长度 {}", count, len)),
                    None => Metric::state("unsupported", "ARINFO 返回无法解析"),
                },
                (_, Value::Int(n)) if *n >= 0 => Metric::ok(n),
                (_, Value::ServerError(_)) => {
                    let msg = match reply {
                        Value::ServerError(e) => {
                            let s = format!("{} {}", e.code(), e.details().unwrap_or(""));
                            let l = s.to_lowercase();
                            if l.contains("wrongtype") {
                                Metric::state("changed", "键类型在测量期间发生变化（WRONGTYPE）")
                            } else {
                                Metric::error_from(reply)
                            }
                        }
                        _ => Metric::state("error", "未知错误"),
                    };
                    msg
                }
                _ => Metric::state("error", "逻辑长度返回为空"),
            };
            if let Some(Some(meta)) = metas.get_mut(*idx) {
                meta.logical = logical;
            }
        }
    }

    Ok(metas
        .into_iter()
        .enumerate()
        .map(|(i, m)| {
            m.unwrap_or_else(|| KeyMeta {
                key_b64: keys_b64[i].clone(),
                display_name: keys_b64[i].clone(),
                key_type: None,
                name_bytes: "0".into(),
                logical: Metric::state("error", "未返回结果"),
                unit: "unknown".into(),
                memory_bytes: Metric::state("error", "未返回结果"),
                pttl_ms: Metric::state("error", "未返回结果"),
                observed_at: observed_at.clone(),
            })
        })
        .collect())
}

// ─── Key 详情（二进制安全） ───────────────────────────────────────────────────

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ScopedKeyDetail {
    pub key_b64: String,
    pub display_name: String,
    pub key_type: String,
    pub pttl_ms: String,
    pub name_bytes: u64,
    pub memory_bytes: Option<u64>,
    pub logical_value: Option<String>,
    pub unit: String,
    /// String: 字节数；集合：逻辑元素数。
    pub size: usize,
    pub truncated: bool,
    pub value: KeyValue,
    pub observed_at: String,
    /// Array 的空洞数量等补充说明（未知类型为原因）。
    pub note: Option<String>,
}

fn pairs_display(raw: Vec<Vec<u8>>) -> Vec<(String, String)> {
    let mut out = Vec::with_capacity(raw.len() / 2);
    let mut it = raw.into_iter();
    while let (Some(a), Some(b)) = (it.next(), it.next()) {
        out.push((display_bytes(&a), display_bytes(&b)));
    }
    out
}

fn parse_scored(v: Value) -> Vec<(String, f64)> {
    let Value::Array(items) = v else { return Vec::new() };
    let mut out = Vec::with_capacity(items.len() / 2);
    let mut it = items.into_iter();
    while let (Some(m), Some(s)) = (it.next(), it.next()) {
        let member = display_bytes(&redis::from_redis_value::<Vec<u8>>(&m).unwrap_or_default());
        let score = match s {
            Value::Double(d) => d,
            Value::Int(i) => i as f64,
            Value::BulkString(b) => String::from_utf8_lossy(&b).parse().unwrap_or(0.0),
            _ => 0.0,
        };
        out.push((member, score));
    }
    out
}

#[tauri::command]
pub async fn get_key_detail_scoped(
    state: State<'_, RedisState>,
    scope: Scope,
    key_b64: String,
    limit: Option<usize>,
) -> Result<ScopedKeyDetail, String> {
    let ctx = scope.resolve(&state).await?;
    let key = b64_decode(&key_b64)?;
    let limit = limit.unwrap_or(DEFAULT_DETAIL_LIMIT).clamp(1, MAX_DETAIL_LIMIT);
    let display_name = display_bytes(&key);
    load_scoped_detail(&ctx, &key_b64, key, display_name, limit).await
}

pub(crate) async fn load_scoped_detail(
    ctx: &ScopeCtx,
    key_b64: &str,
    key: Vec<u8>,
    display_name: String,
    limit: usize,
) -> Result<ScopedKeyDetail, String> {
    let conn = &ctx.conn;
    let (key_type, pttl_ms, memory_bytes): (String, String, Option<u64>) = {
        let mut pipe = redis::pipe();
        pipe.cmd("TYPE").arg(key.as_slice());
        pipe.cmd("PTTL").arg(key.as_slice());
        pipe.cmd("MEMORY").arg("USAGE").arg(key.as_slice()).arg("SAMPLES").arg(5);
        let replies = conn.packed(&pipe, 0, 3).await.map_err(|e| friendly_redis_error(&e))?;
        let ty = val_type(&replies[0]);
        if ty == "none" {
            return Err(format!("Key '{}' does not exist or has expired", display_name));
        }
        let pttl = match &replies[1] {
            Value::Int(n) => n.to_string(),
            other => val_str_lossy(other),
        };
        let mem = match &replies[2] {
            Value::Int(n) if *n >= 0 => Some(*n as u64),
            _ => None,
        };
        (ty, pttl, mem)
    };

    let name_bytes = key.len() as u64;
    let observed_at = now_ms();
    let mut note: Option<String> = None;
    let unit = unit_for(&key_type).to_string();
    let mut logical_value: Option<String> = None;
    let mut size = 0usize;
    let mut truncated = false;

    let value = match key_type.as_str() {
        "string" => {
            let total: usize = conn
                .query(&redis::cmd("STRLEN").arg(key.as_slice()))
                .await
                .map_err(|e| friendly_redis_error(&e))?;
            size = total;
            logical_value = Some(total.to_string());
            if total > STRING_PREVIEW_BYTES {
                truncated = true;
                note = Some(format!("仅预览前 {} 字节（共 {} 字节），不可直接覆盖完整值", STRING_PREVIEW_BYTES, total));
                let raw: Vec<u8> = conn
                    .query(&redis::cmd("GETRANGE").arg(key.as_slice()).arg(0).arg(STRING_PREVIEW_BYTES as i64 - 1))
                    .await
                    .map_err(|e| friendly_redis_error(&e))?;
                KeyValue::String(display_bytes(&raw))
            } else {
                let raw: Vec<u8> = conn.query(&redis::cmd("GET").arg(key.as_slice())).await.map_err(|e| friendly_redis_error(&e))?;
                KeyValue::String(display_bytes(&raw))
            }
        }
        "hash" => {
            let total: usize = conn.query(&redis::cmd("HLEN").arg(key.as_slice())).await.map_err(|e| friendly_redis_error(&e))?;
            size = total;
            logical_value = Some(total.to_string());
            let raw: Vec<Vec<u8>> = if total <= limit {
                conn.query(&redis::cmd("HGETALL").arg(key.as_slice())).await.map_err(|e| friendly_redis_error(&e))?
            } else {
                truncated = true;
                let (_c, v): (String, Vec<Vec<u8>>) = conn
                    .query(&redis::cmd("HSCAN").arg(key.as_slice()).arg(0).arg("COUNT").arg(limit))
                    .await
                    .map_err(|e| friendly_redis_error(&e))?;
                v
            };
            KeyValue::Hash(pairs_display(raw).into_iter().map(|(field, value)| HashField { field, value }).collect())
        }
        "list" => {
            let total: usize = conn.query(&redis::cmd("LLEN").arg(key.as_slice())).await.map_err(|e| friendly_redis_error(&e))?;
            size = total;
            logical_value = Some(total.to_string());
            truncated = total > limit;
            let raw: Vec<Vec<u8>> = conn
                .query(&redis::cmd("LRANGE").arg(key.as_slice()).arg(0).arg(limit as i64 - 1))
                .await
                .map_err(|e| friendly_redis_error(&e))?;
            KeyValue::List(raw.iter().map(|b| display_bytes(b)).collect())
        }
        "set" => {
            let total: usize = conn.query(&redis::cmd("SCARD").arg(key.as_slice())).await.map_err(|e| friendly_redis_error(&e))?;
            size = total;
            logical_value = Some(total.to_string());
            let raw: Vec<Vec<u8>> = if total <= limit {
                conn.query(&redis::cmd("SMEMBERS").arg(key.as_slice())).await.map_err(|e| friendly_redis_error(&e))?
            } else {
                truncated = true;
                let (_c, v): (String, Vec<Vec<u8>>) = conn
                    .query(&redis::cmd("SSCAN").arg(key.as_slice()).arg(0).arg("COUNT").arg(limit))
                    .await
                    .map_err(|e| friendly_redis_error(&e))?;
                v
            };
            KeyValue::Set(raw.iter().map(|b| display_bytes(b)).collect())
        }
        "zset" => {
            let total: usize = conn.query(&redis::cmd("ZCARD").arg(key.as_slice())).await.map_err(|e| friendly_redis_error(&e))?;
            size = total;
            logical_value = Some(total.to_string());
            truncated = total > limit;
            let v: Value = conn
                .query(&redis::cmd("ZRANGE").arg(key.as_slice()).arg(0).arg(limit as i64 - 1).arg("WITHSCORES"))
                .await
                .map_err(|e| friendly_redis_error(&e))?;
            KeyValue::ZSet(parse_scored(v).into_iter().map(|(member, score)| ZSetMember { member, score }).collect())
        }
        "stream" => {
            let total: usize = conn.query(&redis::cmd("XLEN").arg(key.as_slice())).await.map_err(|e| friendly_redis_error(&e))?;
            size = total;
            logical_value = Some(total.to_string());
            match std::str::from_utf8(&key) {
                Ok(k) => {
                    let data = super::streams::load_stream(conn, k).await?;
                    truncated = data.next_before.is_some();
                    KeyValue::Stream(data)
                }
                Err(_) => KeyValue::Unknown("二进制键名的 Stream 暂不支持可视化，请使用终端".to_string()),
            }
        }
        "array" => {
            let info: Option<(i64, i64)> = match conn.query::<Value>(redis::cmd("ARINFO").arg(key.as_slice())).await {
                Ok(v) => parse_array_info(&v),
                Err(e) => {
                    let l = e.to_string().to_lowercase();
                    if l.contains("unknown command") || l.contains("unknown subcommand") {
                        None
                    } else if l.contains("wrongtype") {
                        return Err("键的类型已变化（WRONGTYPE）".to_string());
                    } else {
                        return Err(friendly_redis_error(&e));
                    }
                }
            };
            match info {
                Some((count, len)) => {
                    size = count as usize;
                    logical_value = Some(format!("{} 元素 / 长度 {}", count, len));
                    let end = if len > 0 { len - 1 } else { 0 };
                    let v: Value = conn
                        .query(&redis::cmd("ARSCAN").arg(key.as_slice()).arg(0).arg(end).arg("LIMIT").arg(limit))
                        .await
                        .map_err(|e| friendly_redis_error(&e))?;
                    let items = match v {
                        Value::Array(list) => list,
                        _ => Vec::new(),
                    };
                    let mut out = Vec::new();
                    for item in items {
                        let Value::Array(pair) = item else { continue };
                        if pair.len() < 2 {
                            continue;
                        }
                        let index = match &pair[0] {
                            Value::Int(i) => *i,
                            other => val_str_lossy(other).parse::<i64>().unwrap_or(-1),
                        };
                        let val = match &pair[1] {
                            Value::BulkString(b) => display_bytes(b),
                            other => val_str_lossy(other),
                        };
                        out.push(ArrayItem { index, value: val });
                    }
                    truncated = (count as usize) > out.len();
                    KeyValue::Array(out)
                }
                None => {
                    note = Some("当前 Redis 不支持 Array 类型（ARINFO/ARSCAN/ARGREP 需要 Redis 8.8+）".to_string());
                    KeyValue::Unknown("当前 Redis 不支持 Array 类型（需要 Redis 8.8+）".to_string())
                }
            }
        }
        other => KeyValue::Unknown(format!("暂不支持查看 '{}' 类型，请使用终端", other)),
    };

    Ok(ScopedKeyDetail {
        key_b64: key_b64.to_string(),
        display_name,
        key_type,
        pttl_ms,
        name_bytes,
        memory_bytes,
        logical_value,
        unit,
        size,
        truncated,
        value,
        observed_at,
        note,
    })
}

// ─── 作用域写操作（后端复核只读状态） ─────────────────────────────────────────

async fn write_cmd(ctx: &ScopeCtx, cmd: &redis::Cmd) -> Result<Value, String> {
    ctx.conn.query(cmd).await.map_err(|e| friendly_redis_error(&e))
}

#[tauri::command]
pub async fn set_key_value_scoped(
    state: State<'_, RedisState>,
    scope: Scope,
    key_b64: String,
    value: String,
    ttl: Option<i64>,
) -> Result<(), String> {
    let ctx = scope.writable(&state).await?;
    let key = b64_decode(&key_b64)?;
    let mut cmd = redis::cmd("SET");
    cmd.arg(key.as_slice()).arg(&value);
    if let Some(t) = ttl.filter(|t| *t > 0) {
        cmd.arg("EX").arg(t);
    }
    write_cmd(&ctx, &cmd).await.map(|_| ())
}

#[tauri::command]
pub async fn set_hash_field_scoped(
    state: State<'_, RedisState>,
    scope: Scope,
    key_b64: String,
    field: String,
    value: String,
) -> Result<(), String> {
    let ctx = scope.writable(&state).await?;
    let key = b64_decode(&key_b64)?;
    write_cmd(&ctx, redis::cmd("HSET").arg(key.as_slice()).arg(&field).arg(&value)).await.map(|_| ())
}

#[tauri::command]
pub async fn rename_hash_field_scoped(
    state: State<'_, RedisState>,
    scope: Scope,
    key_b64: String,
    old_field: String,
    new_field: String,
    value: String,
) -> Result<(), String> {
    let ctx = scope.writable(&state).await?;
    let key = b64_decode(&key_b64)?;
    let mut pipe = redis::pipe();
    pipe.atomic()
        .cmd("HSET").arg(key.as_slice()).arg(&new_field).arg(&value).ignore()
        .cmd("HDEL").arg(key.as_slice()).arg(&old_field).ignore();
    ctx.conn.query_pipe::<()>(&pipe).await.map_err(|e| friendly_redis_error(&e))
}

#[tauri::command]
pub async fn delete_hash_field_scoped(
    state: State<'_, RedisState>,
    scope: Scope,
    key_b64: String,
    field: String,
) -> Result<(), String> {
    let ctx = scope.writable(&state).await?;
    let key = b64_decode(&key_b64)?;
    write_cmd(&ctx, redis::cmd("HDEL").arg(key.as_slice()).arg(&field)).await.map(|_| ())
}

#[tauri::command]
pub async fn add_list_item_scoped(state: State<'_, RedisState>, scope: Scope, key_b64: String, value: String) -> Result<(), String> {
    let ctx = scope.writable(&state).await?;
    let key = b64_decode(&key_b64)?;
    write_cmd(&ctx, redis::cmd("RPUSH").arg(key.as_slice()).arg(&value)).await.map(|_| ())
}

#[tauri::command]
pub async fn set_list_item_scoped(
    state: State<'_, RedisState>,
    scope: Scope,
    key_b64: String,
    index: i64,
    value: String,
) -> Result<(), String> {
    let ctx = scope.writable(&state).await?;
    let key = b64_decode(&key_b64)?;
    write_cmd(&ctx, redis::cmd("LSET").arg(key.as_slice()).arg(index).arg(&value)).await.map(|_| ())
}

#[tauri::command]
pub async fn delete_list_item_scoped(
    state: State<'_, RedisState>,
    scope: Scope,
    key_b64: String,
    value: String,
    count: Option<i64>,
) -> Result<u64, String> {
    let ctx = scope.writable(&state).await?;
    let key = b64_decode(&key_b64)?;
    let n: Value = write_cmd(&ctx, redis::cmd("LREM").arg(key.as_slice()).arg(count.unwrap_or(1)).arg(&value)).await?;
    Ok(match n {
        Value::Int(i) => i.max(0) as u64,
        _ => 0,
    })
}

#[tauri::command]
pub async fn add_set_member_scoped(state: State<'_, RedisState>, scope: Scope, key_b64: String, value: String) -> Result<(), String> {
    let ctx = scope.writable(&state).await?;
    let key = b64_decode(&key_b64)?;
    write_cmd(&ctx, redis::cmd("SADD").arg(key.as_slice()).arg(&value)).await.map(|_| ())
}

#[tauri::command]
pub async fn delete_set_member_scoped(
    state: State<'_, RedisState>,
    scope: Scope,
    key_b64: String,
    member: String,
) -> Result<u64, String> {
    let ctx = scope.writable(&state).await?;
    let key = b64_decode(&key_b64)?;
    let n: Value = write_cmd(&ctx, redis::cmd("SREM").arg(key.as_slice()).arg(&member)).await?;
    Ok(match n {
        Value::Int(i) => i.max(0) as u64,
        _ => 0,
    })
}

#[tauri::command]
pub async fn add_zset_member_scoped(
    state: State<'_, RedisState>,
    scope: Scope,
    key_b64: String,
    score: f64,
    member: String,
) -> Result<(), String> {
    let ctx = scope.writable(&state).await?;
    let key = b64_decode(&key_b64)?;
    write_cmd(&ctx, redis::cmd("ZADD").arg(key.as_slice()).arg(score).arg(&member)).await.map(|_| ())
}

#[tauri::command]
pub async fn delete_zset_member_scoped(
    state: State<'_, RedisState>,
    scope: Scope,
    key_b64: String,
    member: String,
) -> Result<u64, String> {
    let ctx = scope.writable(&state).await?;
    let key = b64_decode(&key_b64)?;
    let n: Value = write_cmd(&ctx, redis::cmd("ZREM").arg(key.as_slice()).arg(&member)).await?;
    Ok(match n {
        Value::Int(i) => i.max(0) as u64,
        _ => 0,
    })
}

#[tauri::command]
pub async fn delete_keys_scoped(state: State<'_, RedisState>, scope: Scope, keys_b64: Vec<String>) -> Result<u64, String> {
    if keys_b64.is_empty() {
        return Ok(0);
    }
    let ctx = scope.writable(&state).await?;
    let mut total = 0u64;
    let cluster = ctx.entry.mode == "cluster";
    let mut decoded = Vec::with_capacity(keys_b64.len());
    for k in &keys_b64 {
        decoded.push(b64_decode(k)?);
    }
    if !cluster {
        for chunk in decoded.chunks(500) {
            let mut cmd = redis::cmd("UNLINK");
            for k in chunk {
                cmd.arg(k.as_slice());
            }
            match write_cmd(&ctx, &cmd).await {
                Ok(Value::Int(n)) => total += n.max(0) as u64,
                Ok(_) => {}
                Err(e) if e.contains("未知") || e.contains("不支持") => {
                    let mut cmd = redis::cmd("DEL");
                    for k in chunk {
                        cmd.arg(k.as_slice());
                    }
                    if let Value::Int(n) = write_cmd(&ctx, &cmd).await? {
                        total += n.max(0) as u64;
                    }
                }
                Err(e) => return Err(e),
            }
        }
    } else {
        for k in decoded {
            let n = match ctx.conn.query::<Value>(redis::cmd("UNLINK").arg(k.as_slice())).await {
                Ok(v) => v,
                Err(_) => ctx.conn.query(&redis::cmd("DEL").arg(k.as_slice())).await.map_err(|e| friendly_redis_error(&e))?,
            };
            if let Value::Int(n) = n {
                total += n.max(0) as u64;
            }
        }
    }
    Ok(total)
}

#[tauri::command]
pub async fn rename_key_scoped(
    state: State<'_, RedisState>,
    scope: Scope,
    old_key_b64: String,
    new_key: String,
) -> Result<(), String> {
    let ctx = scope.writable(&state).await?;
    let old = b64_decode(&old_key_b64)?;
    let n: Value = write_cmd(&ctx, redis::cmd("RENAMENX").arg(old.as_slice()).arg(&new_key)).await?;
    match n {
        Value::Int(0) => Err(format!("Key '{}' 已存在", new_key)),
        _ => Ok(()),
    }
}

#[tauri::command]
pub async fn set_key_ttl_scoped(state: State<'_, RedisState>, scope: Scope, key_b64: String, ttl_seconds: i64) -> Result<(), String> {
    let ctx = scope.writable(&state).await?;
    let key = b64_decode(&key_b64)?;
    let cmd = if ttl_seconds < 0 {
        redis::cmd("PERSIST").arg(key.as_slice()).clone()
    } else {
        redis::cmd("EXPIRE").arg(key.as_slice()).arg(ttl_seconds).clone()
    };
    write_cmd(&ctx, &cmd).await.map(|_| ())
}

#[tauri::command]
pub async fn create_key_scoped(
    state: State<'_, RedisState>,
    scope: Scope,
    key_b64: String,
    key_type: String,
    value: String,
    ttl: Option<i64>,
) -> Result<(), String> {
    let ctx = scope.writable(&state).await?;
    let key = b64_decode(&key_b64)?;
    if key.is_empty() {
        return Ok(());
    }
    let exists: Value = write_cmd(&ctx, redis::cmd("EXISTS").arg(key.as_slice())).await?;
    if let Value::Int(n) = exists {
        if n > 0 {
            return Err(format!("Key '{}' 已存在", display_bytes(&key)));
        }
    }
    let cmd = match key_type.to_lowercase().as_str() {
        "string" => redis::cmd("SET").arg(key.as_slice()).arg(&value).clone(),
        "hash" => {
            let pairs: Vec<(String, String)> = match serde_json::from_str::<std::collections::HashMap<String, String>>(&value) {
                Ok(map) if !map.is_empty() => map.into_iter().collect(),
                _ => match value.split_once(':') {
                    Some((f, v)) => vec![(f.to_string(), v.to_string())],
                    None => vec![("field".to_string(), value.clone())],
                },
            };
            let mut c = redis::cmd("HSET");
            c.arg(key.as_slice());
            for (f, v) in pairs {
                c.arg(f).arg(v);
            }
            c
        }
        "list" => redis::cmd("RPUSH").arg(key.as_slice()).arg(&value).clone(),
        "set" => redis::cmd("SADD").arg(key.as_slice()).arg(&value).clone(),
        "zset" => {
            let (score, member) = match value.trim_start().split_once(' ') {
                Some((s, m)) => match s.parse::<f64>() {
                    Ok(s) => (s, m.to_string()),
                    Err(_) => (0.0, value.clone()),
                },
                None => (0.0, value.clone()),
            };
            redis::cmd("ZADD").arg(key.as_slice()).arg(score).arg(member).clone()
        }
        _ => return Err(format!("不支持的 Key 类型：{}", key_type)),
    };
    match ttl.filter(|t| *t > 0) {
        Some(t) => {
            let mut pipe = redis::pipe();
            pipe.atomic().add_command(cmd).ignore();
            pipe.cmd("EXPIRE").arg(key.as_slice()).arg(t).ignore();
            ctx.conn.query_pipe::<()>(&pipe).await.map_err(|e| friendly_redis_error(&e))
        }
        None => write_cmd(&ctx, &cmd).await.map(|_| ()),
    }
}

#[tauri::command]
pub async fn execute_command_scoped(state: State<'_, RedisState>, scope: Scope, command: String) -> Result<String, String> {
    let parts = parse_command_line(&command)?;
    if parts.is_empty() {
        return Err("命令为空".to_string());
    }
    let name = String::from_utf8_lossy(&parts[0]).to_uppercase();
    if let Some(why) = connection_state_command(&parts) {
        return Err(format!("终端不能执行 {}：{}", name, why));
    }
    let entry = {
        let conns = state.connections.lock().await;
        let e = conns.get(&scope.connection_id).ok_or_else(|| "连接已关闭或已重连".to_string())?;
        if e.epoch != scope.connection_epoch {
            return Err("连接代次已变化，请刷新后重试".to_string());
        }
        e.clone()
    };
    let is_write = is_write_command(&parts);
    if is_write && entry.read_only {
        return Err(format!("{}（{} 是写命令）", READ_ONLY_ERROR, name));
    }
    let ctx = if is_write { scope.writable(&state).await? } else { scope.resolve(&state).await? };
    let mut cmd = redis::cmd(&String::from_utf8_lossy(&parts[0]).to_uppercase());
    for arg in &parts[1..] {
        cmd.arg(arg.as_slice());
    }
    match ctx.conn.query::<Value>(&cmd).await {
        Ok(value) => Ok(format_redis_value(&value, 0)),
        Err(e) => Err(format!("(error) {}", e)),
    }
}

/// 供详情页 HEX 视图使用：把显示字符串还原为 UTF-8 字节的十六进制（仅用于展示）。
pub(crate) fn hex_of_display(s: &str) -> String {
    s.as_bytes().iter().map(|b| format!("{:02x}", b)).collect::<Vec<_>>().join(" ")
}

#[allow(dead_code)]
pub(crate) fn quote_for_copy(s: &str) -> String {
    quote_bytes(s.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn units_and_hex() {
        assert_eq!(unit_for("string"), "bytes");
        assert_eq!(unit_for("hash"), "fields");
        assert_eq!(unit_for("stream"), "messages");
        assert_eq!(unit_for("ReJSON-RL"), "unknown");
        assert_eq!(hex_of_display("A"), "41");
        assert_eq!(quote_for_copy("a\"b"), "\"a\\\"b\"");
    }

    #[test]
    fn parses_arinfo_resp2_and_resp3() {
        let resp2 = Value::Array(vec![
            Value::BulkString(b"count".to_vec()),
            Value::Int(3),
            Value::BulkString(b"len".to_vec()),
            Value::Int(1001),
        ]);
        assert_eq!(parse_array_info(&resp2), Some((3, 1001)));
        let resp3 = Value::Map(vec![
            (Value::BulkString(b"len".to_vec()), Value::Int(9)),
            (Value::BulkString(b"count".to_vec()), Value::Int(2)),
        ]);
        assert_eq!(parse_array_info(&resp3), Some((2, 9)));
        assert_eq!(parse_array_info(&Value::Nil), None);
    }
}
