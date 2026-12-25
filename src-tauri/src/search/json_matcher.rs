//! JSON 模式匹配：忠实移植旧版 `valueMatcher.ts` 的
//! `tryParseJsonObject` / `pushJsonText` / `collectJsonObjects` / `analyzeJsonValue` /
//! `parseSearchTerms` / `matchFieldTerm` 与 `testPair`。
//!
//! 语义要点：
//! - 搜索范围 = 原始文本 + 解析后的键名、叶子值、数组成员、可解码的嵌套 JSON 字符串；
//!   递归深度上限 6（根为 0），超过部分不参与结构化匹配（原文仍在搜索范围内）。
//! - 查询按空格/Tab/换行拆词，双引号保护内部空格；第一个未加引号的 `=` 且左右非空才是
//!   字段条件，全部字段条件与普通关键词按 AND 组合。
//! - 无字段条件时，整段查询（忽略大小写）作为连续子串在分析后的 haystack 中查找。
//! - 字段名区分大小写；标量值转成字符串后忽略大小写整值比较（null / true / false /
//!   数字）；数组和对象不参与标量比较。
//! - 字段存在于任一对象但值不匹配时，禁止回退到全文子串；只有所有对象都没有该字段时
//!   才按 `字段=值` 整词做不区分大小写子串回退。
//! - Hash 的 `testPair`：关键词可分别出现在 field 或 value 两侧；字段条件要求
//!   field 与 value 分别整值相等，否则在两侧查找 `term.text` 整词。

use super::js_json::{js_number_to_string, js_stringify, js_trim, parse_js_json, JsValue};

/// JSON 结构化分析的最大递归深度（根为 0）。
pub(crate) const MAX_JSON_DEPTH: usize = 6;

/// 对一行文本做 JSON 分析，返回（haystack, 收集到的对象列表）。
pub(crate) fn analyze_json_value(text: &str, with_objects: bool) -> (String, Vec<JsValue>) {
    let raw = text;
    let trimmed = js_trim(raw);
    let first = trimmed.chars().next();
    if !matches!(first, Some('{') | Some('[') | Some('"')) {
        return (raw.to_string(), Vec::new());
    }

    let parsed = match parse_js_json(trimmed) {
        Ok(value) => value,
        Err(()) => return (raw.to_string(), Vec::new()),
    };
    if matches!(parsed, JsValue::Null) {
        return (raw.to_string(), Vec::new());
    }

    let mut parts: Vec<String> = vec![raw.to_string()];
    let mut objects: Vec<JsValue> = Vec::new();

    if let JsValue::Str(s) = &parsed {
        if with_objects {
            if let Some(nested) = try_parse_json_object(s) {
                collect_json_objects(&nested, &mut objects, 0);
            }
        }
        push_json_text(&parsed, &mut parts, 0);
    } else {
        if with_objects {
            collect_json_objects(&parsed, &mut objects, 0);
        }
        push_json_text(&parsed, &mut parts, 0);
    }

    (parts.join("\n"), objects)
}

/// 对应旧版 `decodeJsonText`：只生成用于子串匹配的 haystack，不收集对象。
pub fn decode_json_text(text: &str) -> String {
    analyze_json_value(text, false).0
}

/// 对应 JS `tryParseJsonObject`：trim 后必须以 `{` 或 `[` 开头且解析为对象/数组。
fn try_parse_json_object(text: &str) -> Option<JsValue> {
    let trimmed = js_trim(text);
    let first = trimmed.chars().next()?;
    if first != '{' && first != '[' {
        return None;
    }
    match parse_js_json(trimmed) {
        Ok(value @ JsValue::Object(_)) | Ok(value @ JsValue::Array(_)) => Some(value),
        _ => None,
    }
}

/// 对应 JS `pushJsonText`：把原始文本、键名、叶子值、数组元素及嵌套字符串 JSON
/// 依次追加到 haystack 片段列表。null 会被跳过（与 JS 一致）。
fn push_json_text(value: &JsValue, parts: &mut Vec<String>, depth: usize) {
    if depth > MAX_JSON_DEPTH {
        return;
    }
    match value {
        JsValue::Null => {}
        JsValue::Str(s) => {
            parts.push(s.clone());
            if let Some(nested) = try_parse_json_object(s) {
                parts.push(js_stringify(&nested));
                push_json_text(&nested, parts, depth + 1);
            }
        }
        JsValue::Bool(b) => parts.push(if *b {
            "true".to_string()
        } else {
            "false".to_string()
        }),
        JsValue::Number(n) => parts.push(js_number_to_string(*n)),
        JsValue::Array(items) => {
            for item in items {
                push_json_text(item, parts, depth + 1);
            }
        }
        JsValue::Object(entries) => {
            for (key, val) in entries {
                parts.push(key.clone());
                push_json_text(val, parts, depth + 1);
            }
        }
    }
}

/// 对应 JS `collectJsonObjects`：按属性顺序收集根及嵌套对象，字符串值若是可解析的
/// JSON 对象/数组也会展开。深度超过 [`MAX_JSON_DEPTH`] 的分支不再收集。
fn collect_json_objects(value: &JsValue, out: &mut Vec<JsValue>, depth: usize) {
    if depth > MAX_JSON_DEPTH {
        return;
    }
    match value {
        JsValue::Array(items) => {
            for item in items {
                collect_json_objects(item, out, depth + 1);
            }
        }
        JsValue::Object(entries) => {
            out.push(value.clone());
            for (_, child) in entries {
                if let JsValue::Str(s) = child {
                    if let Some(nested) = try_parse_json_object(s) {
                        collect_json_objects(&nested, out, depth + 1);
                    }
                } else {
                    collect_json_objects(child, out, depth + 1);
                }
            }
        }
        _ => {}
    }
}

#[derive(Debug, Clone)]
struct TermChunk {
    text: String,
    quoted: bool,
}

#[derive(Debug, Clone)]
struct SearchTerm {
    is_field: bool,
    field: String,
    value: String,
    text: String,
}

/// 对应 JS `splitSearchTerms`：按空格/Tab/换行拆分（`\r` 不是分隔符，与旧版一致），
/// 双引号内的空白不拆词，引号本身不进入文本。
fn split_search_terms(query: &str) -> Vec<Vec<TermChunk>> {
    let mut terms: Vec<Vec<TermChunk>> = Vec::new();
    let mut chunks: Vec<TermChunk> = Vec::new();
    let mut text = String::new();
    let mut quoted = false;
    let mut in_quotes = false;

    for ch in query.chars() {
        if ch == '"' {
            if !text.is_empty() {
                chunks.push(TermChunk {
                    text: std::mem::take(&mut text),
                    quoted,
                });
            }
            in_quotes = !in_quotes;
            quoted = in_quotes;
        } else if !in_quotes && matches!(ch, ' ' | '\t' | '\n') {
            if !text.is_empty() {
                chunks.push(TermChunk {
                    text: std::mem::take(&mut text),
                    quoted,
                });
            }
            if !chunks.is_empty() {
                terms.push(std::mem::take(&mut chunks));
            }
            quoted = false;
        } else {
            if text.is_empty() {
                quoted = in_quotes;
            }
            text.push(ch);
        }
    }

    if !text.is_empty() {
        chunks.push(TermChunk { text, quoted });
    }
    if !chunks.is_empty() {
        terms.push(chunks);
    }
    terms
}

/// 对应 JS `parseSearchTerms`：每个词取第一个未加引号 chunk 中的 `=` 切分字段；
/// 字段名或值任一为空时不算字段条件（且不再向后寻找等号，与旧版循环一致）。
fn parse_search_terms(query: &str) -> Vec<SearchTerm> {
    split_search_terms(query)
        .into_iter()
        .map(|chunks| {
            let mut term = SearchTerm {
                is_field: false,
                field: String::new(),
                value: String::new(),
                text: chunks.iter().map(|c| c.text.as_str()).collect::<String>(),
            };

            let mut found = false;
            for i in 0..chunks.len() {
                if found {
                    break;
                }
                if chunks[i].quoted {
                    continue;
                }
                if let Some(pos) = chunks[i].text.find('=') {
                    found = true;
                    let mut field: String = chunks[..i].iter().map(|c| c.text.as_str()).collect();
                    field.push_str(&chunks[i].text[..pos]);
                    let mut value = chunks[i].text[pos + 1..].to_string();
                    for chunk in &chunks[i + 1..] {
                        value.push_str(&chunk.text);
                    }
                    if !field.is_empty() && !value.is_empty() {
                        term.is_field = true;
                        term.field = field;
                        term.value = value;
                    }
                }
            }

            term
        })
        .collect()
}

#[derive(Debug, Clone)]
struct FieldTerm {
    /// 字段名（区分大小写）
    field: String,
    field_lower: String,
    /// `term.value.toLowerCase()`
    wanted: String,
    /// `term.text.toLowerCase()`
    text_lower: String,
}

/// JSON 模式匹配器（编译一次，可跨行复用）。
#[derive(Debug, Clone)]
pub(crate) struct JsonMatcher {
    field_terms: Vec<FieldTerm>,
    keywords: Vec<String>,
    needle_lower: String,
}

impl JsonMatcher {
    pub(crate) fn build(query: &str) -> Self {
        let mut field_terms = Vec::new();
        let mut keywords = Vec::new();
        for term in parse_search_terms(query) {
            if term.is_field {
                let field_lower = term.field.to_lowercase();
                field_terms.push(FieldTerm {
                    field: term.field,
                    field_lower,
                    wanted: term.value.to_lowercase(),
                    text_lower: term.text.to_lowercase(),
                });
            } else {
                keywords.push(term.text.to_lowercase());
            }
        }
        Self {
            field_terms,
            keywords,
            needle_lower: query.to_lowercase(),
        }
    }

    /// 是否存在字段条件（旧版只有在存在字段条件时才定义 `testPair`）。
    pub(crate) fn has_field_terms(&self) -> bool {
        !self.field_terms.is_empty()
    }

    /// 对单个值/行文本执行 JSON 模式匹配。
    pub(crate) fn matches(&self, text: &str) -> bool {
        if self.field_terms.is_empty() {
            let haystack = decode_json_text(text);
            return haystack.to_lowercase().contains(&self.needle_lower);
        }

        let (haystack, objects) = analyze_json_value(text, true);
        let lower = haystack.to_lowercase();
        if !self
            .keywords
            .iter()
            .all(|keyword| lower.contains(keyword.as_str()))
        {
            return false;
        }

        self.field_terms.iter().all(|term| {
            let (hit, known) = match_field_term(term, &objects);
            if hit {
                return true;
            }
            !known && lower.contains(term.text_lower.as_str())
        })
    }

    /// Hash 行的 `testPair(field, value)` 语义：分别把 field 与 value 小写后比较。
    pub(crate) fn matches_pair(&self, field: &str, value: &str) -> bool {
        let field_lower = field.to_lowercase();
        let value_lower = value.to_lowercase();

        if !self.keywords.iter().all(|keyword| {
            field_lower.contains(keyword.as_str()) || value_lower.contains(keyword.as_str())
        }) {
            return false;
        }

        self.field_terms.iter().all(|term| {
            if field_lower == term.field_lower && value_lower == term.wanted {
                return true;
            }
            field_lower.contains(term.text_lower.as_str())
                || value_lower.contains(term.text_lower.as_str())
        })
    }
}

/// 对应 JS `matchFieldTerm`：在所有已收集对象中查找字段。返回 `(hit, known)`。
fn match_field_term(term: &FieldTerm, objects: &[JsValue]) -> (bool, bool) {
    let mut known = false;
    let mut hit = false;

    for object in objects {
        let Some(actual) = object.object_get(&term.field) else {
            continue;
        };
        known = true;
        match actual {
            JsValue::Null => {
                if term.wanted == "null" {
                    hit = true;
                }
            }
            JsValue::Str(s) => {
                if s.to_lowercase() == term.wanted {
                    hit = true;
                }
            }
            JsValue::Number(n) => {
                if js_number_to_string(*n).to_lowercase() == term.wanted {
                    hit = true;
                }
            }
            JsValue::Bool(b) => {
                let text = if *b { "true" } else { "false" };
                if text == term.wanted {
                    hit = true;
                }
            }
            // 数组 / 对象不做标量比较
            JsValue::Array(_) | JsValue::Object(_) => {}
        }
        if hit {
            break;
        }
    }

    (hit, known)
}
