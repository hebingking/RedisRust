//! 增强内容搜索的纯 Rust 匹配器（从旧版 Web Worker 迁移，与原生分支共用匹配语义）。
//!
//! # 来源与许可
//!
//! 本模块的匹配语义移植自 RedisRust 旧版前端的纯匹配逻辑：
//! - `src/lib/search/valueMatcher.ts`
//! - `src/lib/search/rowMatcher.ts`
//!
//! 其中 `valueMatcher.ts` 文件头注明："移植自 AnotherRedisDesktopManager
//! src/mixins/valueSearch.js（MIT）的纯匹配逻辑，供 Web Worker 与单元测试共用；
//! 不包含 Vue 组件状态。" 本 Rust 实现保留该上游来源与 MIT 许可归属：文本/正则/JSON
//! 三模式匹配、正则字面量与扫描前缀推导、JSON 分词与字段匹配、行级容器规则均忠实
//! 移植自上述 MIT 代码及 RedisRust 的 TypeScript 改写；不包含 Vue / Svelte / Worker
//! 状态与 Redis I/O。
//!
//! # 模式
//! - **文本**：区分大小写子串；`a*b` 等按字面子串处理（服务端 Glob 预筛由
//!   [`ValueMatcher::glob_pattern`] 单独给出，不改变纯匹配语义）。
//! - **正则**：裸表达式默认 `i`；支持 `/pattern/flags`（转义斜线、去掉有状态的
//!   `g`/`y`）；长度上限 500 个 UTF-16 code unit；使用 `regress`（ECMAScript 兼容）。
//! - **JSON**：保留原文并提取键名、叶子值、数组成员与嵌套 JSON 字符串；深度上限 6；
//!   字段条件按首个未加引号的 `=` 切分并全部 AND；键名区分大小写，标量值忽略大小写
//!   整值比较；字段存在但值不符时不回退全文。
//!
//! # 典型用法
//! ```
//! use redisrust_lib::search::{build_row_tester, SearchMode, SearchRow, ValueMatcher};
//!
//! let matcher = ValueMatcher::build(SearchMode::Json, "id=7");
//! assert!(matcher.error().is_none());
//! assert!(matcher.matches(r#"{"id":7}"#));
//! let tester = build_row_tester("hash", &matcher);
//! assert!(tester.matches(&SearchRow {
//!     field: Some("payload".into()),
//!     value: Some("see id=7".into()),
//!     ..Default::default()
//! }));
//! ```

mod js_json;
mod json_matcher;
mod regex_engine;
mod row;
mod value_matcher;
pub(crate) mod worker;

pub use json_matcher::decode_json_text;
pub use regex_engine::{ERR_INVALID_REGEX, ERR_UNSUPPORTED_REGEX, MAX_REGEX_LENGTH};
pub use row::{
    build_row_tester, byte_includes, match_rows, row_matches, stream_entry_json, RowTester,
    SearchRow,
};
pub use value_matcher::{SearchMode, ValueMatcher, ERR_EMPTY_QUERY};
