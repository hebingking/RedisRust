//! 正则模式：移植旧版 `parseRegexLiteral` / `extractScanPrefix` / `extractLeadingLiteral` /
//! `hasTopLevelAlternation` / `RISKY_REGEX_RE` / `buildMatcher` 的正则分支。
//!
//! 引擎使用 [`regress`]（ECMAScript 语法、回溯语义，支持反向引用与前后查找）。
//! 与 JS 引擎的差异处理：
//! - 非 `u`/`v` 模式下的 `\u{...}`：JS 把 `\u` 当恒等转义 `u`，后面按量词/字面花括号解析
//!   （如 `/\u{41}/` 等价于 `u{41}`）。这里在编译前改写为 `u{...}`，与 JS 结果一致。
//! - 非 `u`/`v` 模式下出现增补平面字面字符、代理对转义 `\uD800`–`\uDFFF`，或忽略大小写
//!   时的 `ı`(U+0131) / `ſ`(U+017F)：JS 按 UTF-16 code unit 与旧式大写折叠处理，回溯引擎
//!   按 Unicode 码点处理，无法等价；这里返回明确的“不支持”错误，绝不静默换语义。
//! - `v` 模式：regress 需要同时设置 `u` 才启用 Unicode 大小写折叠，这里自动补上；
//!   类外恒等转义（如 `\q`、`\-`）按 JS 白名单显式拒绝。
//! - 断言后直接跟量词（`\b+`、`^*` 等）在 JS 为语法错误，这里显式拒绝（regress 较宽松）。
//! - 仍无法消除的差异（输入相关或引擎内部，见交付报告与 ignored 测试的最小样例）：
//!   非 `u` 模式输入含增补平面字符时按码点而非 UTF-16 code unit 匹配（如 `/^.$/` 对
//!   `"😀"`）；非 `u` 模式 `i` 标志下输入含 `ı`/`ſ` 时的折叠；`v` 模式字符类内 `\b`
//!   未按退格符匹配。

use regress::Regex;

/// 正则源码长度上限，按 UTF-16 code unit 计数（对应 JS `source.length` 与旧版
/// `MAX_REGEX_LENGTH = 500`）。
pub const MAX_REGEX_LENGTH: usize = 500;

/// 正则语法无效、标志非法或源码超长时的错误文案。
pub const ERR_INVALID_REGEX: &str = "无效的正则表达式";
/// 旧版 JS 有效，但当前 Rust 引擎无法等价执行时的错误文案。
pub const ERR_UNSUPPORTED_REGEX: &str = "正则表达式使用了当前引擎不支持的语法";

/// 正则元字符（对应旧版 `REGEX_META`，同时覆盖 Redis Glob 元字符）。
const REGEX_META: &str = "\\^$.*+?()[]{}|";

/// 编译失败原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RegexBuildError {
    /// 语法错误 / 非法标志 / 超长（旧版 error = 'invalid'）
    Invalid,
    /// JS 有效但当前引擎无法等价执行
    Unsupported,
}

/// 编译完成的正则匹配器（可跨行、跨线程复用）。
#[derive(Debug, Clone)]
pub(crate) struct RegexMatcher {
    regex: Regex,
    /// 源码开头可提取的字面量，用于快速排除（仅性能优化，不改变结果）。
    hint: String,
    hint_lower: String,
    /// hint 非空且全部字符在可打印 ASCII（0x20..=0x7E）范围内。
    hint_is_ascii: bool,
    case_insensitive: bool,
    /// 可安全下推给 Redis 的固定前缀（空表示无法证明安全）。
    scan_prefix: String,
    /// 嵌套量词风险提示（与旧版 RISKY_REGEX_RE 一致）。
    risky: bool,
}

impl RegexMatcher {
    pub(crate) fn scan_prefix(&self) -> Option<&str> {
        if self.scan_prefix.is_empty() {
            None
        } else {
            Some(&self.scan_prefix)
        }
    }

    pub(crate) fn is_risky(&self) -> bool {
        self.risky
    }

    /// 对应旧版 `matcher.test(text)`：先用 hint 快速排除，再执行 JS 语义正则匹配。
    pub(crate) fn matches(&self, value: &str) -> bool {
        if !self.hint.is_empty() {
            if self.case_insensitive {
                // 仅当 value 全为可打印 ASCII 时才做小写折叠预筛（与 TS 相同）
                if self.hint_is_ascii
                    && value.chars().all(|c| (' '..='~').contains(&c))
                    && !value.to_lowercase().contains(&self.hint_lower)
                {
                    return false;
                }
            } else if !value.contains(&self.hint) {
                return false;
            }
        }
        self.regex.find(value).is_some()
    }
}

/// 正则字面量形式：`/pattern/flags`。
/// 对应旧版 `parseRegexLiteral`：从末尾找最后一个前面有偶数个反斜杠的 `/`；
/// 模式非空且标志只含 `dgimsuvy` 时才算字面量，否则返回 `None`（调用方回退为裸表达式）。
fn parse_regex_literal(query: &str) -> Option<(String, String)> {
    let chars: Vec<char> = query.chars().collect();
    if chars.first() != Some(&'/') {
        return None;
    }

    let mut end: Option<usize> = None;
    let mut i = chars.len();
    while i > 1 {
        i -= 1;
        if chars[i] == '/' {
            let mut backslashes = 0usize;
            let mut j = i;
            while j > 0 && chars[j - 1] == '\\' {
                backslashes += 1;
                j -= 1;
            }
            if backslashes % 2 == 0 {
                end = Some(i);
                break;
            }
        }
    }

    let end = end?;
    if end == 0 {
        return None;
    }
    let pattern: String = chars[1..end].iter().collect();
    let flags: String = chars[end + 1..].iter().collect();
    if pattern.is_empty()
        || !flags
            .chars()
            .all(|c| matches!(c, 'd' | 'g' | 'i' | 'm' | 's' | 'u' | 'v' | 'y'))
    {
        return None;
    }
    Some((pattern, flags))
}

/// 对应 JS `hasTopLevelAlternation`：括号/字符类之外是否存在 `|`。
fn has_top_level_alternation(source: &str) -> bool {
    let mut depth: usize = 0;
    let mut in_class = false;
    let mut skip_next = false;

    for ch in source.chars() {
        if skip_next {
            skip_next = false;
            continue;
        }
        if ch == '\\' {
            skip_next = true;
        } else if in_class {
            if ch == ']' {
                in_class = false;
            }
        } else if ch == '[' {
            in_class = true;
        } else if ch == '(' {
            depth += 1;
        } else if ch == ')' {
            depth = depth.saturating_sub(1);
        } else if ch == '|' && depth == 0 {
            return true;
        }
    }

    false
}

/// 对应 JS `extractLeadingLiteral`：提取模式开头（跳过 `^`）的连续字面量前缀，
/// 遇到元字符停止；若紧随其后的是 `*` / `?` / `{`，则去掉最后一个可能可选的字符。
/// 顶层存在分支时返回空串（无法证明前缀必现）。
fn extract_leading_literal(source: &str) -> String {
    if has_top_level_alternation(source) {
        return String::new();
    }

    let chars: Vec<char> = source.chars().collect();
    let start = if chars.first() == Some(&'^') { 1 } else { 0 };
    let mut literal = String::new();
    let mut i = start;
    while i < chars.len() {
        let ch = chars[i];
        if REGEX_META.contains(ch) {
            break;
        }
        literal.push(ch);
        i += 1;
    }

    // `i` 指向字面量之后的第一个字符（等价于 JS 的 source.charAt(literal.length + start)）
    let stopper = chars.get(i).copied();
    if matches!(stopper, Some('*') | Some('?') | Some('{')) {
        // 去掉最后一个字符：在 JS 中是 UTF-16 slice(0, -1)；若最后一个是增补字符，
        // 这里整体移除，得到仍是“所有命中都必须以之开头”的安全前缀（甚至更保守）。
        literal.pop();
    }

    literal
}

/// 对应 JS `extractScanPrefix`：仅当 `^` 开头且没有 `i`/`m` 标志时，返回可安全下推给
/// Redis SCAN/ARGREP 的固定前缀；无法证明安全时返回空串。
fn extract_scan_prefix(source: &str, flags: &str) -> String {
    if !source.starts_with('^') || flags.contains('i') || flags.contains('m') {
        return String::new();
    }
    extract_leading_literal(source)
}

/// 对应 JS `RISKY_REGEX_RE = /\([^()]*[+*][^()]*\)\s*[+*{]/`：检测嵌套量词。
pub(crate) fn is_risky_regex_source(source: &str) -> bool {
    let chars: Vec<char> = source.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] != '(' {
            i += 1;
            continue;
        }
        // `[^()]*` 直到下一个 '(' 或 ')'
        let mut j = i + 1;
        while j < chars.len() && chars[j] != '(' && chars[j] != ')' {
            j += 1;
        }
        if j >= chars.len() || chars[j] != ')' {
            i += 1;
            continue;
        }
        let inside = &chars[i + 1..j];
        if !inside.iter().any(|c| *c == '+' || *c == '*') {
            i += 1;
            continue;
        }
        let mut k = j + 1;
        while k < chars.len() && super::js_json::is_js_ws(chars[k]) {
            k += 1;
        }
        if k < chars.len() && matches!(chars[k], '+' | '*' | '{') {
            return true;
        }
        i += 1;
    }
    false
}

/// 非 `u`/`v` 模式的兼容层：
/// - 把 `\u{...}` 改写为 `u{...}`（JS 非 Unicode 模式下 `\u` 是恒等转义 `u`）；
/// - 遇到增补平面字面字符、代理对转义、以及忽略大小写时的 `ı`/`ſ` 返回
///   [`RegexBuildError::Unsupported`]（JS 的 UTF-16 code unit 语义与旧式折叠无法在
///   回溯引擎中等价表达）。
fn prepare_non_unicode_source(
    source: &str,
    case_insensitive: bool,
) -> Result<String, RegexBuildError> {
    let chars: Vec<char> = source.chars().collect();
    let mut out = String::with_capacity(source.len());
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if ch == '\\' {
            let Some(&next) = chars.get(i + 1) else {
                // 末尾反斜杠：原样交给引擎报语法错误
                out.push(ch);
                i += 1;
                continue;
            };
            if next == 'u' {
                if chars.get(i + 2) == Some(&'{') {
                    // JS 非 u 模式：`\u` 恒等转义为 `u`，后续 `{...}` 按量词/字面解析
                    out.push('u');
                    i += 2;
                    continue;
                }
                // 检查是否为 4 位十六进制转义
                let hex_start = i + 2;
                let hex_end = hex_start + 4;
                if hex_end <= chars.len() {
                    let mut value: Option<u32> = Some(0);
                    for &c in &chars[hex_start..hex_end] {
                        let digit = match c {
                            '0'..='9' => c as u32 - '0' as u32,
                            'a'..='f' => c as u32 - 'a' as u32 + 10,
                            'A'..='F' => c as u32 - 'A' as u32 + 10,
                            _ => {
                                value = None;
                                break;
                            }
                        };
                        if let Some(v) = value.as_mut() {
                            *v = *v * 16 + digit;
                        }
                    }
                    if let Some(code) = value {
                        if (0xD800..=0xDFFF).contains(&code) {
                            // 代理项转义在 JS 非 u 模式下匹配单个 UTF-16 code unit
                            return Err(RegexBuildError::Unsupported);
                        }
                        if case_insensitive && (code == 0x0131 || code == 0x017F) {
                            // JS 非 u 模式 Canonicalize 规则 (b)：非 ASCII 大写后为 ASCII 时不折叠
                            return Err(RegexBuildError::Unsupported);
                        }
                        for &c in &chars[i..hex_end] {
                            out.push(c);
                        }
                        i = hex_end;
                        continue;
                    }
                }
                // 不足 4 位十六进制：\u 是恒等转义，原样交给引擎（与 JS 一致）
                out.push(ch);
                out.push(next);
                i += 2;
                continue;
            }
            // 恒等转义后若直接跟增补平面字符或大小写折叠特例，同样无法用码点语义等价
            if (next as u32) > 0xFFFF {
                return Err(RegexBuildError::Unsupported);
            }
            if case_insensitive && (next == '\u{0131}' || next == '\u{017F}') {
                return Err(RegexBuildError::Unsupported);
            }
            // 其余转义（含 `\\`、`\x..`、`\c..`、反向引用、字符类简写等）原样保留
            out.push(ch);
            out.push(next);
            i += 2;
            continue;
        }

        if (ch as u32) > 0xFFFF {
            // 增补平面字面字符在 JS 非 u 模式下拆成两个 code unit，量词/字符类/锚点语义不同
            return Err(RegexBuildError::Unsupported);
        }
        if case_insensitive && (ch == '\u{0131}' || ch == '\u{017F}') {
            return Err(RegexBuildError::Unsupported);
        }
        out.push(ch);
        i += 1;
    }
    Ok(out)
}

/// 判断 `chars[at..]` 是否以量词（`*`、`+`、`?`、`{m}`、`{m,}`、`{m,n}`）开头。
fn starts_quantifier(chars: &[char], at: usize) -> bool {
    match chars.get(at) {
        Some('*') | Some('+') | Some('?') => true,
        Some('{') => {
            let mut j = at + 1;
            let first = j;
            while matches!(chars.get(j), Some('0'..='9')) {
                j += 1;
            }
            if j == first {
                return false;
            }
            if chars.get(j) == Some(&',') {
                j += 1;
                while matches!(chars.get(j), Some('0'..='9')) {
                    j += 1;
                }
            }
            chars.get(j) == Some(&'}')
        }
        _ => false,
    }
}

/// 对应 JS 语法限制：`^`、`$`、`\b`、`\B` 这些断言后面不能直接跟量词
/// （如 `\b+`、`^*`、`$+`、`\b{2}` 在 JS 均为 SyntaxError）。regress 对此较宽松，
/// 这里在编译前显式拒绝，避免把旧版会报错的表达式当作可用规则执行。
fn has_quantified_assertion(source: &str) -> bool {
    let chars: Vec<char> = source.chars().collect();
    let mut i = 0;
    let mut in_class = false;
    while i < chars.len() {
        let ch = chars[i];
        if ch == '\\' {
            if !in_class
                && matches!(chars.get(i + 1), Some('b') | Some('B'))
                && starts_quantifier(&chars, i + 2)
            {
                return true;
            }
            i += 2;
            continue;
        }
        if in_class {
            if ch == ']' {
                in_class = false;
            }
            i += 1;
            continue;
        }
        if ch == '[' {
            in_class = true;
            i += 1;
            continue;
        }
        if (ch == '^' || ch == '$') && starts_quantifier(&chars, i + 1) {
            return true;
        }
        i += 1;
    }
    false
}

/// `v` 模式下 regress 对字符类外的恒等转义（`\q`、`\a`、`\-` 等）比 JS 宽松；JS 在
/// Unicode 模式只允许语法字符、`/` 以及预定义转义。这里在编译前对类外转义做白名单校验
/// （类内 `\-`、`\q{...}` 等 v 模式合法写法保持由引擎校验）。
fn validate_v_mode_escapes(source: &str) -> Result<(), RegexBuildError> {
    let chars: Vec<char> = source.chars().collect();
    let mut i = 0;
    let mut class_depth: usize = 0;
    while i < chars.len() {
        let ch = chars[i];
        if ch == '\\' {
            let Some(&next) = chars.get(i + 1) else {
                // 末尾反斜杠交给引擎报错
                i += 1;
                continue;
            };
            if class_depth == 0 {
                let allowed = match next {
                    'b' | 'B' | 'd' | 'D' | 's' | 'S' | 'w' | 'W' | 'f' | 'n' | 'r' | 't' | 'v' => {
                        true
                    }
                    'c' => matches!(chars.get(i + 2), Some('a'..='z') | Some('A'..='Z')),
                    'x' => {
                        matches!(chars.get(i + 2), Some(c) if c.is_ascii_hexdigit())
                            && matches!(chars.get(i + 3), Some(c) if c.is_ascii_hexdigit())
                    }
                    'u' => {
                        if chars.get(i + 2) == Some(&'{') {
                            true
                        } else {
                            (i + 6 <= chars.len())
                                && chars[i + 2..i + 6].iter().all(|c| c.is_ascii_hexdigit())
                        }
                    }
                    'p' | 'P' => chars.get(i + 2) == Some(&'{'),
                    'k' => chars.get(i + 2) == Some(&'<'),
                    '0'..='9' => true,
                    '^' | '$' | '\\' | '.' | '*' | '+' | '?' | '(' | ')' | '[' | ']' | '{'
                    | '}' | '|' | '/' => true,
                    _ => false,
                };
                if !allowed {
                    return Err(RegexBuildError::Invalid);
                }
            }
            // 跳过转义符与被转义字符；v 模式类内嵌套类由 '[' / ']' 计数处理
            i += 2;
            continue;
        }
        if ch == '[' {
            class_depth += 1;
        } else if ch == ']' && class_depth > 0 {
            class_depth -= 1;
        }
        i += 1;
    }
    Ok(())
}

/// 编译一条正则查询（已 trim 的非空字符串）。
pub(crate) fn build_regex_matcher(query: &str) -> Result<RegexMatcher, RegexBuildError> {
    let literal = parse_regex_literal(query);
    let (source, flags_raw): (&str, &str) = match &literal {
        Some((pattern, flags)) => (pattern.as_str(), flags.as_str()),
        None => (query, "i"),
    };
    // 移除 g/y（状态标志，单次 test 无状态）；与旧版 `.replace(/[gy]/g, '')` 一致
    let flags: String = flags_raw
        .chars()
        .filter(|c| *c != 'g' && *c != 'y')
        .collect();

    // JS RegExp 构造器语义：标志不允许重复，u 与 v 互斥
    let mut seen = [false; 128];
    for ch in flags.chars() {
        let idx = ch as usize;
        if idx >= seen.len() || seen[idx] {
            return Err(RegexBuildError::Invalid);
        }
        seen[idx] = true;
    }
    if flags.contains('u') && flags.contains('v') {
        return Err(RegexBuildError::Invalid);
    }

    // 长度上限按 UTF-16 code unit（JS source.length）
    if source.encode_utf16().count() > MAX_REGEX_LENGTH {
        return Err(RegexBuildError::Invalid);
    }

    // 断言后直接跟量词在 JS 中恒为语法错误
    if has_quantified_assertion(source) {
        return Err(RegexBuildError::Invalid);
    }
    // v 模式类外恒等转义白名单校验（regress 过宽）
    if flags.contains('v') {
        validate_v_mode_escapes(source)?;
    }

    let unicode_mode = flags.contains('u') || flags.contains('v');
    let compile_source = if unicode_mode {
        source.to_string()
    } else {
        prepare_non_unicode_source(source, flags.contains('i'))?
    };

    // regress 只识别 i/m/s/u/v；d 不参与匹配。v 模式需要同时启用 u 才能得到
    // 与 JS 一致的 Unicode 大小写折叠（已在探针中验证 `k`/`iv` 对 Kelvin 符号）。
    let mut regress_flags: String = flags
        .chars()
        .filter(|c| matches!(c, 'i' | 'm' | 's' | 'u' | 'v'))
        .collect();
    if regress_flags.contains('v') && !regress_flags.contains('u') {
        regress_flags.push('u');
    }
    let regex = Regex::with_flags(&compile_source, regress_flags.as_str())
        .map_err(|_| RegexBuildError::Invalid)?;

    // 快速预筛、风险提示与扫描前缀都基于旧版原始 source（不是改写后的源码）
    let hint = extract_leading_literal(source);
    let hint_lower = hint.to_lowercase();
    let hint_is_ascii = !hint.is_empty() && hint.chars().all(|c| (' '..='~').contains(&c));
    let scan_prefix = extract_scan_prefix(source, &flags);
    let risky = is_risky_regex_source(source);

    Ok(RegexMatcher {
        regex,
        hint,
        hint_lower,
        hint_is_ascii,
        case_insensitive: flags.contains('i'),
        scan_prefix,
        risky,
    })
}
