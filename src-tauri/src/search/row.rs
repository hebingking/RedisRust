//! 行级匹配：对应旧版 `rowMatcher.ts`（`byteIncludes` / `streamEntryJson` /
//! `buildRowTester` / `matchRows`）。
//!
//! 六类容器加 String 的行结构与旧版 `ContentRow` 一致；这里用 [`SearchRow`] 作为解耦的
//! 输入视图（也可由 `commands::content_search::ContentRow` 转换而来），保持匹配逻辑与
//! Redis/IPC 结构无关、可单测。

use std::collections::HashMap;

use super::js_json::{js_stringify, reorder_js_keys, JsValue};
use super::value_matcher::{SearchMode, ValueMatcher};

/// 文本模式原始 UTF-8 字节子串匹配（区分大小写），对应旧版 `byteIncludes`。
///
/// JS 用 `TextEncoder` 把字符串编码为 UTF-8 后逐字节比较；Rust 的 `&str` 本身即合法
/// UTF-8，因此直接按字节比较等价。注意空 `needle` 恒命中；由于入参是合法 UTF-8，
/// 不可能出现非法字节，且合法 UTF-8 的自同步性保证字节匹配不会跨越码点边界误命中
/// （例如预组合 `é` 与分解 `e` + 组合尖音符在字节层不同，不会被当成相同）。
pub fn byte_includes(haystack: &str, needle: &str) -> bool {
    memchr::memmem::find(haystack.as_bytes(), needle.as_bytes()).is_some()
}

/// 把 Stream 条目的字段序列序列化为紧凑 JSON，对应旧版 `streamEntryJson`：
/// 等价于 JS `const obj = {}; for (const [f, v] of fields) obj[f] = v; JSON.stringify(obj)`。
///
/// - 重复字段：最后一次的值生效，位置保持首次插入的位置；
/// - 属性顺序遵循 JS `Object.keys`：数组下标键（`"0"`、`"1"`…`"4294967294"`）按数值
///   升序排在前面，其余保持插入顺序；
/// - 字符串转义遵循 `JSON.stringify`（`"`、`\`、控制字符；非 ASCII 与 `/` 原样保留）；
/// - 与 JS `obj["__proto__"] = v` 一致：`__proto__` 字段会触发原型 setter 而不会成为
///   自有属性，因此不出现在输出中（值为字符串时被忽略）。
///
/// 入参是任意可 `AsRef<str>` 的字段对切片（如 `&[(&str, &str)]` 或
/// `&[(String, String)]`），保持 Redis 返回的字段顺序。
pub fn stream_entry_json<S: AsRef<str>>(fields: &[(S, S)]) -> String {
    // Webhook 常见单字段消息无需分配哈希表和重排属性。
    if let [(k, v)] = fields {
        if k.as_ref() == "__proto__" {
            return "{}".into();
        }
        let mut bytes = Vec::with_capacity(k.as_ref().len() + v.as_ref().len() + 8);
        bytes.push(b'{');
        serde_json::to_writer(&mut bytes, k.as_ref()).unwrap();
        bytes.push(b':');
        serde_json::to_writer(&mut bytes, v.as_ref()).unwrap();
        bytes.push(b'}');
        return String::from_utf8(bytes).unwrap();
    }
    let mut entries: Vec<(String, JsValue)> = Vec::with_capacity(fields.len());
    let mut positions: HashMap<String, usize> = HashMap::with_capacity(fields.len());
    for (field, value) in fields {
        let key = field.as_ref().to_string();
        // JS 普通对象对 "__proto__" 的赋值走原型 setter，值为字符串时不会创建自有属性
        if key == "__proto__" {
            continue;
        }
        let val = JsValue::Str(value.as_ref().to_string());
        if let Some(&idx) = positions.get(&key) {
            entries[idx].1 = val;
        } else {
            positions.insert(key.clone(), entries.len());
            entries.push((key, val));
        }
    }
    reorder_js_keys(&mut entries);
    js_stringify(&JsValue::Object(entries))
}

/// 候选行视图（对应旧版 `ContentRow`）。字段均为可选，缺省按空串/空列表处理。
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SearchRow {
    /// List / Array 的原始下标
    #[serde(skip_serializing_if = "Option::is_none")]
    pub index: Option<i64>,
    /// Stream 条目 ID（仅用于边界与定位，不参与正文匹配）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Hash 字段名
    #[serde(skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    /// List / Array / String 元素值，或 Hash 字段值
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    /// Set / ZSet 成员
    #[serde(skip_serializing_if = "Option::is_none")]
    pub member: Option<String>,
    /// ZSet 分值（仅展示，不参与匹配）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub score: Option<String>,
    /// Stream 条目的字段序列（保持原始顺序）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fields: Option<Vec<(String, String)>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RowKind {
    Hash,
    Set,
    Zset,
    List,
    Stream,
    Array,
    StringValue,
    Unknown,
}

impl RowKind {
    fn parse(kind: &str) -> RowKind {
        match kind {
            "hash" => RowKind::Hash,
            "set" => RowKind::Set,
            "zset" => RowKind::Zset,
            "list" => RowKind::List,
            "stream" => RowKind::Stream,
            "array" => RowKind::Array,
            "string" => RowKind::StringValue,
            _ => RowKind::Unknown,
        }
    }
}

/// 行测试器：绑定容器类型与匹配器，可对一批行复用。对应旧版 `buildRowTester` 返回的
/// 闭包。
///
/// 与旧版一致：若匹配器未激活（空查询 / 无效正则），`matches` 恒为 true；调用方必须
/// 先检查 [`ValueMatcher::is_active`] / [`ValueMatcher::error`]（旧版 UI 在启动扫描前
/// 即拦截错误匹配器）。
#[derive(Debug, Clone, Copy)]
pub struct RowTester<'a> {
    kind: RowKind,
    matcher: &'a ValueMatcher,
}

impl<'a> RowTester<'a> {
    /// 判断一行是否命中。行内缺失字段按空串处理。
    pub fn matches(&self, row: &SearchRow) -> bool {
        let matcher = self.matcher;
        if !matcher.is_active() {
            return true;
        }
        let text_mode = matcher.mode() == SearchMode::Text;

        match self.kind {
            RowKind::Hash => {
                if text_mode {
                    // 文本模式只匹配 field，且由 Redis HSCAN MATCH 完成预筛
                    true
                } else {
                    let field = row.field.as_deref().unwrap_or("");
                    let value = row.value.as_deref().unwrap_or("");
                    // JSON 走 testPair；正则走 test(field) || test(value)（不能只用 field 排除）
                    matcher.matches_pair(field, value)
                }
            }
            RowKind::Set | RowKind::Zset => {
                if text_mode {
                    // 文本模式交由 SSCAN / ZSCAN MATCH 判定
                    true
                } else {
                    // ZSet 只匹配 member，score 不参与
                    matcher.matches(row.member.as_deref().unwrap_or(""))
                }
            }
            RowKind::List | RowKind::StringValue => {
                let value = row.value.as_deref().unwrap_or("");
                if text_mode {
                    byte_includes(value, matcher.query())
                } else {
                    matcher.matches(value)
                }
            }
            RowKind::Stream => {
                let fields = row.fields.as_deref().unwrap_or(&[]);
                let json = stream_entry_json(fields);
                if text_mode {
                    byte_includes(&json, matcher.query())
                } else {
                    // ID 不进入正文
                    matcher.matches(&json)
                }
            }
            RowKind::Array => {
                if text_mode {
                    // 文本模式交由 ARGREP MATCH 预筛
                    true
                } else {
                    matcher.matches(row.value.as_deref().unwrap_or(""))
                }
            }
            RowKind::Unknown => false,
        }
    }
}

/// 按容器类型构建行测试器（对应旧版 `buildRowTester`）。
///
/// 支持的 `kind`：`hash`、`set`、`zset`、`list`、`stream`、`array`、`string`；
/// 其他值恒不命中（未激活匹配器除外，见 [`RowTester`]）。
pub fn build_row_tester<'a>(kind: &str, matcher: &'a ValueMatcher) -> RowTester<'a> {
    RowTester {
        kind: RowKind::parse(kind),
        matcher,
    }
}

/// 单行匹配便捷函数：等价于 `build_row_tester(kind, matcher).matches(row)`。
pub fn row_matches(kind: &str, matcher: &ValueMatcher, row: &SearchRow) -> bool {
    build_row_tester(kind, matcher).matches(row)
}

/// 返回命中行在本批中的下标（对应旧版 `matchRows`）。
pub fn match_rows(kind: &str, matcher: &ValueMatcher, rows: &[SearchRow]) -> Vec<usize> {
    let tester = build_row_tester(kind, matcher);
    rows.iter()
        .enumerate()
        .filter(|(_, row)| tester.matches(row))
        .map(|(i, _)| i)
        .collect()
}
