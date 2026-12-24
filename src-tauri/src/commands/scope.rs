//! 作用域基础：连接代次校验、原始字节标识（Base64）、二进制显示规则、
//! DB 列表来源标记、实例概览与慢日志。所有新接口都显式携带作用域，
//! 不依赖 `active_id`，也不共享已 SELECT 的 TCP 句柄。

use crate::redis_client::{RedisState, ScopeCtx};
use serde::{Deserialize, Serialize};
use std::time::{SystemTime, UNIX_EPOCH};
use tauri::State;

#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Scope {
    pub connection_id: String,
    pub connection_epoch: String,
    pub db: i64,
}

impl Scope {
    pub async fn resolve(&self, state: &RedisState) -> Result<ScopeCtx, String> {
        state.resolve_scope(&self.connection_id, &self.connection_epoch, self.db).await
    }
    pub async fn writable(&self, state: &RedisState) -> Result<ScopeCtx, String> {
        state.resolve_writable_scope(&self.connection_id, &self.connection_epoch, self.db).await
    }
}

// ─── Base64（原始字节跨 IPC 的可逆编码，不引入额外依赖） ─────────────────────

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn b64_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(B64[((n >> 18) & 63) as usize] as char);
        out.push(B64[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 { B64[((n >> 6) & 63) as usize] as char } else { '=' });
        out.push(if chunk.len() > 2 { B64[(n & 63) as usize] as char } else { '=' });
    }
    out
}

fn b64_val(c: u8) -> Option<u8> {
    match c {
        b'A'..=b'Z' => Some(c - b'A'),
        b'a'..=b'z' => Some(c - b'a' + 26),
        b'0'..=b'9' => Some(c - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

pub fn b64_decode(s: &str) -> Result<Vec<u8>, String> {
    let bytes: Vec<u8> = s.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if bytes.len() % 4 != 0 {
        return Err("无效的 Base64 键名".to_string());
    }
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
    for chunk in bytes.chunks(4) {
        let pad = chunk.iter().filter(|&&c| c == b'=').count();
        if pad > 2 || (pad > 0 && chunk.len() != 4) {
            return Err("无效的 Base64 键名".to_string());
        }
        let mut n = 0u32;
        for (i, &c) in chunk.iter().enumerate() {
            let v = if c == b'=' {
                if i < 4 - pad {
                    return Err("无效的 Base64 键名".to_string());
                }
                0
            } else {
                b64_val(c).ok_or_else(|| "无效的 Base64 键名".to_string())?
            };
            n = (n << 6) | v as u32;
        }
        out.push(((n >> 16) & 0xff) as u8);
        if pad < 2 {
            out.push(((n >> 8) & 0xff) as u8);
        }
        if pad < 1 {
            out.push((n & 0xff) as u8);
        }
    }
    Ok(out)
}

// ─── 二进制显示：合法 UTF-8 原样，否则可打印 ASCII + 小写 \xNN ─────────────────

pub fn display_bytes(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(s) if !s.chars().any(|c| c.is_control()) => s.to_string(),
        Ok(s) => {
            // 合法 UTF-8 但含控制字符（如 NUL、换行）：保留可读文本，控制字符显式转义
            let mut out = String::with_capacity(s.len() + 8);
            for c in s.chars() {
                if c.is_control() {
                    out.push_str(&format!("\\x{:02x}", c as u32));
                } else {
                    out.push(c);
                }
            }
            out
        }
        Err(_) => {
            let mut out = String::with_capacity(bytes.len() * 4);
            for &b in bytes {
                if (0x20..=0x7e).contains(&b) {
                    out.push(b as char);
                } else {
                    out.push_str(&format!("\\x{:02x}", b));
                }
            }
            out
        }
    }
}

pub fn now_ms() -> String {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis().to_string())
        .unwrap_or_else(|_| "0".to_string())
}

/// 把 Redis 错误分类为中文可理解的动作提示（不包含凭据与原始 Value）。
pub fn friendly_redis_error(e: &redis::RedisError) -> String {
    let msg = e.to_string();
    let lower = msg.to_lowercase();
    if lower.contains("noperm") {
        format!("当前用户没有执行该命令的权限（ACL）：{}", msg)
    } else if lower.contains("unknown command") || lower.contains("unknown subcommand") {
        format!("当前 Redis 版本不支持该命令：{}", msg)
    } else if lower.contains("wrongtype") {
        "键的类型已变化（WRONGTYPE）".to_string()
    } else if lower.contains("noauth") {
        "连接需要认证（NOAUTH），请检查用户名与密码".to_string()
    } else if e.is_timeout() {
        "命令执行超时，请缩小范围或稍后重试".to_string()
    } else if e.is_io_error() || e.is_connection_dropped() || e.is_connection_refusal() {
        "与 Redis 的连接已断开，请检查网络或重新连接".to_string()
    } else {
        msg
    }
}

// ─── 连接代次 ────────────────────────────────────────────────────────────────

#[tauri::command]
pub async fn connection_epoch(state: State<'_, RedisState>, connection_id: String) -> Result<String, String> {
    let conns = state.connections.lock().await;
    conns
        .get(&connection_id)
        .map(|e| e.epoch.clone())
        .ok_or_else(|| "连接未打开".to_string())
}

// ─── DB 列表（区分已配置 / 已发现 / 未知，不再硬编码 16） ─────────────────────

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct DbCount {
    pub db: i64,
    pub keys: u64,
    pub expires: Option<u64>,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct DatabasesInfo {
    pub current: i64,
    /// CONFIG GET databases 得到的数量；无权限或被禁用时为 None。
    pub configured: Option<i64>,
    pub databases_known: bool,
    /// INFO keyspace 中确实存在键的 DB。
    pub discovered: Vec<DbCount>,
    pub cluster: bool,
    pub mode: String,
    pub observed_at: String,
}

#[tauri::command]
pub async fn list_databases(state: State<'_, RedisState>, scope: Scope) -> Result<DatabasesInfo, String> {
    let ctx = scope.resolve(&state).await?;
    let observed_at = now_ms();
    if ctx.entry.mode == "cluster" {
        return Ok(DatabasesInfo {
            current: 0,
            configured: Some(1),
            databases_known: true,
            discovered: Vec::new(),
            cluster: true,
            mode: ctx.entry.mode.clone(),
            observed_at,
        });
    }
    // INFO 被 ACL 拒绝或禁用时降级：不报错、不假造 16 个库，仅用 DBSIZE 反映当前 DB 是否非空
    let info: String = match ctx.conn.query(&redis::cmd("INFO").arg("keyspace")).await {
        Ok(s) => s,
        Err(e) => {
            let lower = e.to_string().to_lowercase();
            if lower.contains("noperm") || lower.contains("unknown command") {
                String::new()
            } else {
                return Err(friendly_redis_error(&e));
            }
        }
    };
    let discovered: Vec<DbCount> = if info.trim().is_empty() {
        match ctx.conn.query::<u64>(&redis::cmd("DBSIZE")).await {
            Ok(n) if n > 0 => vec![DbCount { db: scope.db, keys: n, expires: None }],
            _ => Vec::new(),
        }
    } else {
        info.lines()
        .filter_map(|line| {
            let line = line.trim();
            let (db, rest) = line.strip_prefix("db")?.split_once(':')?;
            let db = db.parse::<i64>().ok()?;
            let keys = rest.split(',').find_map(|kv| kv.strip_prefix("keys="))?.parse::<u64>().ok()?;
            let expires = rest.split(',').find_map(|kv| kv.strip_prefix("expires=")).and_then(|v| v.parse::<u64>().ok());
            Some(DbCount { db, keys, expires })
        })
        .collect()
    };
    let configured = ctx
        .conn
        .query::<Vec<String>>(redis::cmd("CONFIG").arg("GET").arg("databases"))
        .await
        .ok()
        .and_then(|v| v.get(1).and_then(|n| n.parse::<i64>().ok()))
        .filter(|n| *n > 0);
    Ok(DatabasesInfo {
        current: scope.db,
        configured,
        databases_known: configured.is_some(),
        discovered,
        cluster: false,
        mode: ctx.entry.mode.clone(),
        observed_at,
    })
}

// ─── 实例概览（首页与状态栏） ─────────────────────────────────────────────────

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct InstanceOverview {
    pub version: String,
    pub mode: String,
    pub role: String,
    pub used_memory: i64,
    pub used_memory_rss: i64,
    pub max_memory: i64,
    pub connected_clients: i64,
    pub uptime_seconds: i64,
    pub db_size: i64,
    pub nodes: usize,
    pub observed_at: String,
}

fn info_num(info: &str, key: &str) -> Option<i64> {
    info.lines().find_map(|line| {
        line.trim()
            .strip_prefix(key)
            .and_then(|r| r.strip_prefix(':'))
            .and_then(|v| v.trim().parse::<i64>().ok())
    })
}

fn info_str(info: &str, key: &str) -> Option<String> {
    info.lines().find_map(|line| {
        line.trim()
            .strip_prefix(key)
            .and_then(|r| r.strip_prefix(':'))
            .map(|v| v.trim().to_string())
    })
}

#[tauri::command]
pub async fn get_instance_overview(state: State<'_, RedisState>, scope: Scope) -> Result<InstanceOverview, String> {
    let ctx = scope.resolve(&state).await?;
    let info: String = ctx
        .conn
        .query(&redis::cmd("INFO"))
        .await
        .map_err(|e| friendly_redis_error(&e))?;
    let db_size: i64 = if ctx.entry.mode == "cluster" {
        let mut total = 0i64;
        for (_, mut con) in ctx.masters.clone() {
            total += redis::cmd("DBSIZE").query_async::<i64>(&mut con).await.unwrap_or(0);
        }
        total
    } else {
        ctx.conn.query::<i64>(&redis::cmd("DBSIZE")).await.unwrap_or(0)
    };
    Ok(InstanceOverview {
        version: info_str(&info, "redis_version").unwrap_or_else(|| "未知".into()),
        mode: ctx.entry.mode.clone(),
        role: info_str(&info, "role").unwrap_or_else(|| "master".into()),
        used_memory: info_num(&info, "used_memory").unwrap_or(0),
        used_memory_rss: info_num(&info, "used_memory_rss").unwrap_or(0),
        max_memory: info_num(&info, "maxmemory").unwrap_or(0),
        connected_clients: info_num(&info, "connected_clients").unwrap_or(0),
        uptime_seconds: info_num(&info, "uptime_in_seconds").unwrap_or(0),
        db_size,
        nodes: ctx.masters.len().max(1),
        observed_at: now_ms(),
    })
}

// ─── 慢日志（默认隐藏参数） ───────────────────────────────────────────────────

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct SlowLogEntry {
    pub id: i64,
    pub timestamp: i64,
    pub duration_micros: i64,
    pub arg_count: usize,
    /// 只有用户显式要求时才返回参数。
    pub args: Vec<String>,
}

fn value_to_string(v: &redis::Value, limit: usize) -> String {
    use redis::Value as V;
    match v {
        V::BulkString(b) => {
            let s = display_bytes(b);
            if s.len() > limit {
                format!("{}… ({})", s.chars().take(limit).collect::<String>(), s.len())
            } else {
                s
            }
        }
        V::SimpleString(s) => s.clone(),
        V::Int(i) => i.to_string(),
        V::Nil => "(nil)".into(),
        _ => "...".into(),
    }
}

#[tauri::command]
pub async fn slowlog_get(
    state: State<'_, RedisState>,
    scope: Scope,
    count: Option<i64>,
    include_args: Option<bool>,
) -> Result<Vec<SlowLogEntry>, String> {
    let ctx = scope.resolve(&state).await?;
    let count = count.unwrap_or(50).clamp(1, 500);
    let include = include_args.unwrap_or(false);
    let reply: redis::Value = ctx
        .conn
        .query(&redis::cmd("SLOWLOG").arg("GET").arg(count))
        .await
        .map_err(|e| friendly_redis_error(&e))?;
    let mut out = Vec::new();
    if let redis::Value::Array(items) = reply {
        for item in items {
            let redis::Value::Array(parts) = item else { continue };
            if parts.len() < 4 {
                continue;
            }
            let int = |v: &redis::Value| match v {
                redis::Value::Int(i) => *i,
                _ => 0,
            };
            let mut args = Vec::new();
            let mut arg_count = 0usize;
            if let redis::Value::Array(list) = &parts[3] {
                arg_count = list.len();
                if include {
                    args = list.iter().map(|a| value_to_string(a, 512)).collect();
                }
            }
            out.push(SlowLogEntry {
                id: int(&parts[0]),
                timestamp: int(&parts[1]),
                duration_micros: int(&parts[2]),
                arg_count,
                args,
            });
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_roundtrip_and_invalid() {
        assert_eq!(b64_encode(b""), "");
        assert_eq!(b64_encode(b"f"), "Zg==");
        assert_eq!(b64_encode(b"fo"), "Zm8=");
        assert_eq!(b64_encode(b"foo"), "Zm9v");
        for data in [&b"abc"[..], &[0u8, 0xff, 0x80, 7][..], "中文键".as_bytes(), &[0][..]] {
            assert_eq!(b64_decode(&b64_encode(data)).unwrap(), data);
        }
        assert!(b64_decode("a").is_err());
        assert!(b64_decode("!!!!").is_err());
    }

    #[test]
    fn display_rules() {
        assert_eq!(display_bytes("中文".as_bytes()), "中文");
        assert_eq!(display_bytes(&[0x41, 0xff]), "A\\xff");
        assert_eq!(display_bytes(&[0x00, 0x41]), "\\x00A");
        assert_eq!(display_bytes(b"plain"), "plain");
    }
}
