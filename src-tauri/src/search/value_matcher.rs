//! 三模式值匹配器：对应旧版 `valueMatcher.ts` 的 `buildMatcher`。
//!
//! 与旧版一致，一次提交只编译一次匹配器，之后可对任意多行复用（无跨调用状态）。
//! 与旧版 UI 的衔接差异：旧版在 `startContentSearch` 中把 `query.trim()` 后再传给
//! `buildMatcher`；Rust 端 [`ValueMatcher::build`] 直接完成 trim，因此空查询（trim 后为空）
//! 会得到 `active = false` 且 `error = Some("搜索内容不能为空")`，`matches` 恒为 false。

use super::js_json::js_trim;
use super::json_matcher::JsonMatcher;
use super::regex_engine::{
    build_regex_matcher, RegexBuildError, RegexMatcher, ERR_INVALID_REGEX, ERR_UNSUPPORTED_REGEX,
};

/// 空查询（trim 后为空）的错误文案；对应旧版 UI 的“空串清除搜索 / 后端拒绝空查询”。
pub const ERR_EMPTY_QUERY: &str = "搜索内容不能为空";

/// 搜索模式：文本 / 正则 / JSON（与旧版 `'text' | 'regex' | 'json'` 一致）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SearchMode {
    Text,
    Regex,
    Json,
}

impl SearchMode {
    /// 解析模式字符串；未知值返回 `None`（区分大小写）。
    pub fn parse(value: &str) -> Option<SearchMode> {
        match value {
            "text" => Some(SearchMode::Text),
            "regex" => Some(SearchMode::Regex),
            "json" => Some(SearchMode::Json),
            _ => None,
        }
    }

    /// 模式的标准字符串形式（`"text"` / `"regex"` / `"json"`）。
    pub fn as_str(self) -> &'static str {
        match self {
            SearchMode::Text => "text",
            SearchMode::Regex => "regex",
            SearchMode::Json => "json",
        }
    }
}

#[derive(Debug, Clone)]
enum MatcherKind {
    /// 空查询或无效正则：不激活，`matches` 恒为 false。
    Inactive,
    /// 文本模式：区分大小写字面子串（`a*b` 按字面星号匹配）。
    Text,
    Json(JsonMatcher),
    Regex(RegexMatcher),
}

/// 编译完成的三模式匹配器。`Clone` 开销很低（正则/JSON 规则可共享克隆）。
#[derive(Debug, Clone)]
pub struct ValueMatcher {
    mode: SearchMode,
    /// 已按 JS `String.prototype.trim` 去除首尾空白的查询。
    query: String,
    active: bool,
    error: Option<&'static str>,
    /// 仅正则模式且可证明安全时存在：可下推给 Redis SCAN/ARGREP 的固定前缀。
    scan_prefix: Option<String>,
    /// 服务端 Glob 预筛模式：文本为 `*查询*`，正则前缀时 `前缀*`，否则 `*`。
    glob_pattern: String,
    kind: MatcherKind,
}

impl ValueMatcher {
    /// 构建匹配器。永不 panic；非法正则/空查询通过 [`ValueMatcher::error`] 报告。
    ///
    /// - `mode`：三种模式之一。
    /// - `query`：原始查询；这里会像旧版提交路径一样先 trim。
    pub fn build(mode: SearchMode, query: &str) -> ValueMatcher {
        let query = js_trim(query).to_string();
        let mut matcher = ValueMatcher {
            mode,
            query,
            active: false,
            error: None,
            scan_prefix: None,
            glob_pattern: "*".to_string(),
            kind: MatcherKind::Inactive,
        };

        if matcher.query.is_empty() {
            matcher.error = Some(ERR_EMPTY_QUERY);
            return matcher;
        }

        match mode {
            SearchMode::Text => {
                matcher.active = true;
                matcher.glob_pattern = format!("*{}*", matcher.query);
                matcher.kind = MatcherKind::Text;
            }
            SearchMode::Json => {
                matcher.active = true;
                matcher.kind = MatcherKind::Json(JsonMatcher::build(&matcher.query));
            }
            SearchMode::Regex => match build_regex_matcher(&matcher.query) {
                Ok(regex) => {
                    matcher.active = true;
                    if let Some(prefix) = regex.scan_prefix() {
                        matcher.glob_pattern = format!("{}*", prefix);
                        matcher.scan_prefix = Some(prefix.to_string());
                    }
                    matcher.kind = MatcherKind::Regex(regex);
                }
                Err(RegexBuildError::Invalid) => matcher.error = Some(ERR_INVALID_REGEX),
                Err(RegexBuildError::Unsupported) => matcher.error = Some(ERR_UNSUPPORTED_REGEX),
            },
        }

        matcher
    }

    /// 搜索模式。
    pub fn mode(&self) -> SearchMode {
        self.mode
    }

    /// trim 后的查询原文。
    pub fn query(&self) -> &str {
        &self.query
    }

    /// 匹配器是否可用；空查询、非法正则时为 false。调用方必须先检查此值（或 `error`）。
    pub fn is_active(&self) -> bool {
        self.active
    }

    /// 错误文案：空查询、无效正则、或当前引擎不支持的正则语法；可用时为 `None`。
    pub fn error(&self) -> Option<&str> {
        self.error
    }

    /// 嵌套量词导致的灾难性回溯风险提示（规则与旧版 `RISKY_REGEX_RE` 一致）。
    pub fn is_risky(&self) -> bool {
        match &self.kind {
            MatcherKind::Regex(regex) => regex.is_risky(),
            _ => false,
        }
    }

    /// 可安全下推给 Redis 的固定前缀（仅正则模式、以 `^` 开头且无 `i`/`m`、无顶层分支
    /// 且前缀不含可选字符时返回）。无法证明安全时返回 `None`。
    pub fn scan_prefix(&self) -> Option<String> {
        self.scan_prefix.clone()
    }

    /// 服务端 Glob 预筛模式（文本 `*查询*`；正则 `前缀*` 或 `*`；其他 `*`）。
    pub fn glob_pattern(&self) -> &str {
        &self.glob_pattern
    }

    /// 对单个文本/值执行匹配。未激活（空查询/错误）时恒为 false。
    pub fn matches(&self, value: &str) -> bool {
        match &self.kind {
            MatcherKind::Inactive => false,
            MatcherKind::Text => value.contains(self.query.as_str()),
            MatcherKind::Json(json) => json.matches(value),
            MatcherKind::Regex(regex) => regex.matches(value),
        }
    }

    /// Hash 行（field/value 对）的匹配，对应旧版：
    /// - JSON 模式：`testPair(field, value)`（见 [`JsonMatcher::matches_pair`]）；
    /// - 正则模式：`test(field) || test(value)`（TS `buildRowTester` 的 hash 分支）；
    /// - 文本模式：旧版行级规则是“只匹配 field 且由 HSCAN MATCH 预筛”（见 `RowTester`），
    ///   直接调用本方法时退化为 `matches(field) || matches(value)`，与正则分支对称。
    ///
    /// 未激活时恒为 false。
    pub fn matches_pair(&self, field: &str, value: &str) -> bool {
        match &self.kind {
            MatcherKind::Inactive => false,
            MatcherKind::Text => self.matches(field) || self.matches(value),
            MatcherKind::Json(json) => {
                if json.has_field_terms() {
                    json.matches_pair(field, value)
                } else {
                    // 旧版 JSON 模式无字段条件时不定义 testPair，Hash 行退化为 test(field) || test(value)
                    self.matches(field) || self.matches(value)
                }
            }
            MatcherKind::Regex(_) => self.matches(field) || self.matches(value),
        }
    }
}
