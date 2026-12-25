//! Stream 消费诊断。仅读取组信息和 PEL，不读取或确认新消息。
use super::{as_pairs, parse_groups, stream_name, val_str, val_u64, StreamGroup};
use crate::commands::scope::{b64_decode, friendly_redis_error, Scope};
use crate::redis_client::RedisState;
use redis::Value;
use serde::Serialize;
use tauri::State;

#[derive(Serialize, Debug)]
pub struct Consumer {
    name: String,
    name_b64: String,
    pending: u64,
    idle_ms: Option<u64>,
    // Redis 7.2+ 的 inactive 是距上次成功交互的时间，-1 代表尚未成功交互。
    inactive_ms: Option<i64>,
}

fn consumers(value: Value) -> Result<Vec<Consumer>, String> {
    let Value::Array(items) = value else {
        return Err("无法解析 XINFO CONSUMERS".into());
    };
    items
        .into_iter()
        .map(|row| {
            let mut name = None;
            let mut pending = None;
            let mut idle_ms = None;
            let mut inactive_ms = None;
            for (key, value) in as_pairs(row) {
                match key.as_str() {
                    "name" => name = Some(stream_name(&value)),
                    "pending" => pending = val_u64(&value),
                    "idle" => idle_ms = val_u64(&value),
                    "inactive" => inactive_ms = val_str(&value).and_then(|s| s.parse().ok()),
                    _ => {}
                }
            }
            let (name, name_b64) = name.ok_or("消费者名称缺失")?;
            Ok(Consumer {
                name,
                name_b64,
                pending: pending.ok_or("消费者 Pending 缺失")?,
                idle_ms,
                inactive_ms,
            })
        })
        .collect()
}

#[derive(Serialize, Debug)]
pub struct PendingMessage {
    id: String,
    consumer: String,
    idle_ms: u64,
    deliveries: u64,
}

#[derive(Serialize, Debug)]
pub struct PendingPage {
    rows: Vec<PendingMessage>,
    next_start: Option<String>,
}

fn pending_page(value: Value, count: usize) -> Result<PendingPage, String> {
    let Value::Array(items) = value else {
        return Err("无法解析 XPENDING".into());
    };
    let mut rows = Vec::with_capacity(count);
    let mut next_start = None;
    for item in items {
        let Value::Array(fields) = item else {
            return Err("无效的待确认消息".into());
        };
        let [id, owner, idle, deliveries] = fields.as_slice() else {
            return Err("待确认消息字段不完整".into());
        };
        let id = val_str(id).ok_or("缺少待确认消息 ID")?;
        // 下一页从尚未交付的第一个 ID 开始，兼容 Redis 5 的闭区间语法。
        if rows.len() == count {
            next_start = Some(id);
            break;
        }
        rows.push(PendingMessage {
            id,
            consumer: stream_name(owner).0,
            idle_ms: val_u64(idle).ok_or("无效的待确认时间")?,
            deliveries: val_u64(deliveries).ok_or("无效的投递次数")?,
        });
    }
    Ok(PendingPage { rows, next_start })
}

#[tauri::command]
pub async fn stream_groups_scoped(
    state: State<'_, RedisState>,
    scope: Scope,
    key_b64: String,
) -> Result<Vec<StreamGroup>, String> {
    let ctx = scope.resolve(&state).await?;
    let value: Value = ctx
        .conn
        .query(redis::cmd("XINFO").arg("GROUPS").arg(b64_decode(&key_b64)?))
        .await
        .map_err(|e| friendly_redis_error(&e))?;
    if !matches!(value, Value::Array(_)) {
        return Err("无法解析 XINFO GROUPS".into());
    }
    Ok(parse_groups(value))
}

#[tauri::command]
pub async fn stream_consumers_scoped(
    state: State<'_, RedisState>,
    scope: Scope,
    key_b64: String,
    group_b64: String,
) -> Result<Vec<Consumer>, String> {
    let ctx = scope.resolve(&state).await?;
    let value = ctx
        .conn
        .query(
            redis::cmd("XINFO")
                .arg("CONSUMERS")
                .arg(b64_decode(&key_b64)?)
                .arg(b64_decode(&group_b64)?),
        )
        .await
        .map_err(|e| friendly_redis_error(&e))?;
    consumers(value)
}

#[tauri::command]
pub async fn stream_pending_page(
    state: State<'_, RedisState>,
    scope: Scope,
    key_b64: String,
    group_b64: String,
    consumer_b64: Option<String>,
    start: Option<String>,
    min_idle_ms: u64,
    limit: usize,
) -> Result<PendingPage, String> {
    let count = limit.clamp(1, 200);
    let mut cmd = redis::cmd("XPENDING");
    cmd.arg(b64_decode(&key_b64)?).arg(b64_decode(&group_b64)?);
    if min_idle_ms > 0 {
        cmd.arg("IDLE").arg(min_idle_ms);
    }
    cmd.arg(start.as_deref().unwrap_or("-"))
        .arg("+")
        .arg(count + 1);
    if let Some(owner) = consumer_b64 {
        cmd.arg(b64_decode(&owner)?);
    }
    let ctx = scope.resolve(&state).await?;
    let value = ctx.conn.query(&cmd).await.map_err(|e| {
        let message = friendly_redis_error(&e);
        if min_idle_ms > 0 && message.to_lowercase().contains("syntax") {
            "按空闲时长筛选需要 Redis 6.2 或更高版本，请选择全部时长".to_string()
        } else {
            message
        }
    })?;
    pending_page(value, count)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(v: &str) -> Value {
        Value::BulkString(v.as_bytes().to_vec())
    }

    #[test]
    fn consumer_reply_formats() {
        let resp = Value::Array(vec![
            Value::Array(vec![
                text("name"),
                text("foo"),
                text("pending"),
                Value::Int(4),
                text("idle"),
                Value::Int(3384),
            ]),
            Value::Map(vec![
                (text("name"), Value::BulkString(vec![255])),
                (text("pending"), Value::Int(0)),
                (text("inactive"), Value::Int(-1)),
            ]),
        ]);
        let items = consumers(resp).unwrap();
        assert_eq!(items[0].idle_ms, Some(3384));
        assert_eq!(items[0].inactive_ms, None);
        assert_eq!(items[1].inactive_ms, Some(-1));
        assert_eq!(b64_decode(&items[1].name_b64).unwrap(), vec![255u8]);
    }

    #[test]
    fn pending_cursor_keeps_first_unseen_entry() {
        let item = |id| Value::Array(vec![text(id), text("foo"), Value::Int(3123), Value::Int(2)]);
        let page = pending_page(Value::Array(vec![item("1-5"), item("1-6")]), 1).unwrap();
        assert_eq!(page.rows.len(), 1);
        assert_eq!(page.rows[0].deliveries, 2);
        assert_eq!(page.next_start.as_deref(), Some("1-6"));
        assert_eq!(
            pending_page(Value::Array(vec![]), 1).unwrap().next_start,
            None
        );
    }
}
