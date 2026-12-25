//! 与 JavaScript `JSON.parse` / `JSON.stringify` 对齐的最小 JSON 实现。
//!
//! 旧版匹配器直接依赖 JS 的 JSON 行为，`serde_json` 与它有若干可观察差异，因此这里
//! 单独实现（仅服务于内容搜索，不用于外部协议）：
//! - 对象属性顺序遵循 JS `Object.keys`：数组下标键（`0`～`4294967294` 的规范十进制）
//!   按数值升序排在最前，其余键保持插入顺序；重复键保留首次位置、取最后一次的值。
//! - 数字按 IEEE-754 double 解析（大整数会舍入，溢出为 `Infinity`），转字符串使用
//!   ECMAScript `Number::toString` 的规则（`1.0` → `1`、`1e21` → `1e+21` 等）。
//! - `JSON.stringify` 输出紧凑格式，只转义 `"`、`\` 和控制字符，不转义非 ASCII 与 `/`；
//!   非有限数字序列化为 `null`。
//! - `trim` 按 JS `String.prototype.trim` 的空白集合（含 U+FEFF，不含 U+0085）。
//!
//! 已知限制：Rust 字符串不能保存孤立代理项，`\uD800` 这类未配对转义会解码为 U+FFFD。

/// 解析嵌套 JSON 的最大深度，超过按解析失败处理（防止恶意深嵌套导致栈溢出）。
/// 正常数据远低于此值；分析阶段另有 6 层业务上限。
const MAX_PARSE_DEPTH: usize = 512;

/// 与 JS JSON 值对应的最小数据模型。`Object` 的 `Vec` 始终按 JS 属性顺序保存。
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum JsValue {
    Null,
    Bool(bool),
    Number(f64),
    Str(String),
    Array(Vec<JsValue>),
    Object(Vec<(String, JsValue)>),
}

impl JsValue {
    /// 取对象自有属性；键名区分大小写。非对象或缺少该键返回 `None`。
    pub(crate) fn object_get(&self, key: &str) -> Option<&JsValue> {
        match self {
            JsValue::Object(entries) => entries.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }
}

/// JS 空白字符集合：WhiteSpace + LineTerminator（与 `String.prototype.trim` 一致）。
/// 注意：包含 U+FEFF，不包含 U+0085。
pub(crate) fn is_js_ws(c: char) -> bool {
    matches!(
        c,
        '\u{0009}'
            | '\u{000A}'
            | '\u{000B}'
            | '\u{000C}'
            | '\u{000D}'
            | '\u{0020}'
            | '\u{00A0}'
            | '\u{1680}'
            | '\u{2000}'
            ..='\u{200A}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202F}'
                | '\u{205F}'
                | '\u{3000}'
                | '\u{FEFF}'
    )
}

/// 等价于 JS `str.trim()`。
pub(crate) fn js_trim(s: &str) -> &str {
    s.trim_matches(is_js_ws)
}

/// 等价于 JS `String(number)`（ECMAScript `Number::toString(10)`）。
pub(crate) fn js_number_to_string(x: f64) -> String {
    if x.is_nan() {
        return "NaN".to_string();
    }
    if x == 0.0 {
        // 同时覆盖 -0（JS `String(-0) === "0"`）
        return "0".to_string();
    }
    if x < 0.0 {
        return format!("-{}", js_number_to_string(-x));
    }
    if x.is_infinite() {
        return "Infinity".to_string();
    }

    // Rust 的 `{:e}` 使用最短可往返有效数字，例如 1.0 → "1e0"、1.5e-7 → "1.5e-7"。
    let sci = format!("{:e}", x);
    let (mantissa, exp_str) = sci.split_once('e').expect("LowerExp 输出必含 e");
    let exp: i32 = exp_str.parse().expect("LowerExp 指数可解析");
    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    let k = digits.len() as i32;
    // ECMAScript 记号：值 = digits × 10^(n-k)
    let n = exp + 1;

    if k <= n && n <= 21 {
        let mut out = digits;
        for _ in 0..(n - k) {
            out.push('0');
        }
        out
    } else if 0 < n && n <= 21 {
        let (head, tail) = digits.split_at(n as usize);
        format!("{}.{}", head, tail)
    } else if -6 < n && n <= 0 {
        format!("0.{}{}", "0".repeat((-n) as usize), digits)
    } else {
        let mut out = String::new();
        out.push_str(&digits[..1]);
        if k > 1 {
            out.push('.');
            out.push_str(&digits[1..]);
        }
        out.push('e');
        let e = n - 1;
        if e >= 0 {
            out.push('+');
        }
        out.push_str(&e.to_string());
        out
    }
}

/// 规范化数组下标键：JS 中只有 "0" 或非零开头且 ≤ 4294967294 的十进制串才算数组下标。
fn array_index_key(key: &str) -> Option<u32> {
    let bytes = key.as_bytes();
    if bytes.is_empty() {
        return None;
    }
    if bytes.len() > 1 && bytes[0] == b'0' {
        return None;
    }
    let mut value: u64 = 0;
    for &b in bytes {
        if !b.is_ascii_digit() {
            return None;
        }
        value = value * 10 + (b - b'0') as u64;
        if value > 4_294_967_294 {
            return None;
        }
    }
    Some(value as u32)
}

/// 把对象条目重排为 JS 属性顺序：数组下标键升序在前，其余保持插入顺序。
/// 供 JSON 解析与 Stream 紧凑 JSON 共用。
pub(crate) fn reorder_js_keys(entries: &mut Vec<(String, JsValue)>) {
    let mut indexed: Vec<(u32, (String, JsValue))> = Vec::new();
    let mut others: Vec<(String, JsValue)> = Vec::new();
    for entry in entries.drain(..) {
        match array_index_key(&entry.0) {
            Some(idx) => indexed.push((idx, entry)),
            None => others.push(entry),
        }
    }
    indexed.sort_by_key(|a| a.0);
    entries.extend(indexed.into_iter().map(|(_, entry)| entry));
    entries.extend(others);
}

/// 按 JS `JSON.parse` 语义解析文本；语法错误（或极端深嵌套）返回 `Err(())`。
pub(crate) fn parse_js_json(text: &str) -> Result<JsValue, ()> {
    let mut parser = Parser {
        text,
        bytes: text.as_bytes(),
        pos: 0,
    };
    let value = parser.parse_value(0)?;
    parser.skip_ws();
    if parser.pos != parser.bytes.len() {
        return Err(());
    }
    Ok(value)
}

struct Parser<'a> {
    text: &'a str,
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    /// JSON 只允许这四种空白（其他空白如 U+00A0 在 JSON.parse 中非法）。
    fn skip_ws(&mut self) {
        while let Some(c) = self.peek() {
            if matches!(c, b' ' | b'\t' | b'\n' | b'\r') {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn parse_value(&mut self, depth: usize) -> Result<JsValue, ()> {
        if depth > MAX_PARSE_DEPTH {
            return Err(());
        }
        self.skip_ws();
        match self.peek() {
            Some(b'{') => self.parse_object(depth),
            Some(b'[') => self.parse_array(depth),
            Some(b'"') => self.parse_string().map(JsValue::Str),
            Some(b't') => {
                self.expect_literal("true")?;
                Ok(JsValue::Bool(true))
            }
            Some(b'f') => {
                self.expect_literal("false")?;
                Ok(JsValue::Bool(false))
            }
            Some(b'n') => {
                self.expect_literal("null")?;
                Ok(JsValue::Null)
            }
            Some(b'-') | Some(b'0'..=b'9') => self.parse_number().map(JsValue::Number),
            _ => Err(()),
        }
    }

    fn expect_literal(&mut self, literal: &str) -> Result<(), ()> {
        if self.bytes[self.pos..].starts_with(literal.as_bytes()) {
            self.pos += literal.len();
            Ok(())
        } else {
            Err(())
        }
    }

    fn parse_object(&mut self, depth: usize) -> Result<JsValue, ()> {
        self.pos += 1; // '{'
        let mut entries: Vec<(String, JsValue)> = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(JsValue::Object(entries));
        }
        loop {
            self.skip_ws();
            if self.peek() != Some(b'"') {
                return Err(());
            }
            let key = self.parse_string()?;
            self.skip_ws();
            if self.peek() != Some(b':') {
                return Err(());
            }
            self.pos += 1;
            let value = self.parse_value(depth + 1)?;
            // 重复键：值取最后一次，位置保持首次插入的位置（随后统一重排下标键）。
            if let Some(slot) = entries.iter_mut().find(|(k, _)| *k == key) {
                slot.1 = value;
            } else {
                entries.push((key, value));
            }
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    break;
                }
                _ => return Err(()),
            }
        }
        reorder_js_keys(&mut entries);
        Ok(JsValue::Object(entries))
    }

    fn parse_array(&mut self, depth: usize) -> Result<JsValue, ()> {
        self.pos += 1; // '['
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(JsValue::Array(items));
        }
        loop {
            let value = self.parse_value(depth + 1)?;
            items.push(value);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    break;
                }
                _ => return Err(()),
            }
        }
        Ok(JsValue::Array(items))
    }

    fn parse_string(&mut self) -> Result<String, ()> {
        // 调用方已确认当前位置是 '"'
        self.pos += 1;
        let mut out = String::new();
        loop {
            let byte = self.peek().ok_or(())?;
            if byte == b'"' {
                self.pos += 1;
                return Ok(out);
            }
            if byte == b'\\' {
                self.pos += 1;
                let esc = self.peek().ok_or(())?;
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\u{0008}'),
                    b'f' => out.push('\u{000C}'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => self.parse_unicode_escape(&mut out)?,
                    _ => return Err(()),
                }
                continue;
            }
            // 未转义控制字符（U+0000..U+001F）在 JSON 字符串中非法
            if byte < 0x20 {
                return Err(());
            }
            // 输入本身是合法 UTF-8，pos 始终位于字符边界，按完整字符拷贝。
            let ch = self.text[self.pos..].chars().next().ok_or(())?;
            out.push(ch);
            self.pos += ch.len_utf8();
        }
    }

    fn parse_unicode_escape(&mut self, out: &mut String) -> Result<(), ()> {
        let hi = self.read_hex4()?;
        if (0xD800..=0xDBFF).contains(&hi) {
            // 高位代理：紧跟 `\u` 低位代理时合并为增补平面字符，否则按 U+FFFD 处理。
            if self.bytes[self.pos..].starts_with(b"\\u") {
                let saved = self.pos;
                self.pos += 2;
                match self.read_hex4() {
                    Ok(lo) if (0xDC00..=0xDFFF).contains(&lo) => {
                        let cp = 0x10000 + (((hi - 0xD800) as u32) << 10) + ((lo - 0xDC00) as u32);
                        out.push(char::from_u32(cp).unwrap_or('\u{FFFD}'));
                    }
                    _ => {
                        self.pos = saved;
                        out.push('\u{FFFD}');
                    }
                }
            } else {
                out.push('\u{FFFD}');
            }
        } else if (0xDC00..=0xDFFF).contains(&hi) {
            // 孤立低位代理：Rust 字符串无法保存，替换为 U+FFFD
            out.push('\u{FFFD}');
        } else {
            out.push(char::from_u32(hi as u32).unwrap_or('\u{FFFD}'));
        }
        Ok(())
    }

    fn read_hex4(&mut self) -> Result<u16, ()> {
        let mut value: u16 = 0;
        for _ in 0..4 {
            let c = self.peek().ok_or(())?;
            let digit = match c {
                b'0'..=b'9' => (c - b'0') as u16,
                b'a'..=b'f' => (c - b'a' + 10) as u16,
                b'A'..=b'F' => (c - b'A' + 10) as u16,
                _ => return Err(()),
            };
            value = value * 16 + digit;
            self.pos += 1;
        }
        Ok(value)
    }

    fn parse_number(&mut self) -> Result<f64, ()> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        match self.peek() {
            Some(b'0') => self.pos += 1,
            Some(b'1'..=b'9') => {
                self.pos += 1;
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.pos += 1;
                }
            }
            _ => return Err(()),
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(());
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        if matches!(self.peek(), Some(b'e') | Some(b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+') | Some(b'-')) {
                self.pos += 1;
            }
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(());
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        let slice = std::str::from_utf8(&self.bytes[start..self.pos]).map_err(|_| ())?;
        slice.parse::<f64>().map_err(|_| ())
    }
}

/// 等价于 JS `JSON.stringify(value)`（紧凑格式）。
pub(crate) fn js_stringify(value: &JsValue) -> String {
    let mut out = String::new();
    write_js_value(value, &mut out);
    out
}

fn write_js_value(value: &JsValue, out: &mut String) {
    match value {
        JsValue::Null => out.push_str("null"),
        JsValue::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        JsValue::Number(n) => {
            // JSON.stringify 将 NaN / ±Infinity 输出为 null
            if n.is_finite() {
                out.push_str(&js_number_to_string(*n));
            } else {
                out.push_str("null");
            }
        }
        JsValue::Str(s) => write_js_string(s, out),
        JsValue::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_js_value(item, out);
            }
            out.push(']');
        }
        JsValue::Object(entries) => {
            out.push('{');
            for (i, (key, val)) in entries.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_js_string(key, out);
                out.push(':');
                write_js_value(val, out);
            }
            out.push('}');
        }
    }
}

/// JS `JSON.stringify` 的字符串转义：`"`、`\`、控制字符；非 ASCII 与 `/` 原样输出。
/// （Rust 字符串不含孤立代理项，因此无需 JS 的 `\ud800` 转义分支。）
fn write_js_string(s: &str, out: &mut String) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{0008}' => out.push_str("\\b"),
            '\u{000C}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}
