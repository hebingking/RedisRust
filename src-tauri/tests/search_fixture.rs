//! 旧版纯匹配器夹具（tests/fixtures/value-search.json）逐条断言、附录 B 边界断言，
//! 以及文本 / JSON / API 行为的补充单测。
//!
//! 期望值来自旧版 `src/lib/search/valueMatcher.ts`（已用 Node v26.15.1 直接导入该 TS
//! 模块核对）。

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use redisrust_lib::search::{
    decode_json_text, SearchMode, ValueMatcher, ERR_EMPTY_QUERY, ERR_INVALID_REGEX,
    ERR_UNSUPPORTED_REGEX,
};
use serde_json::Value as Json;

fn fixture_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../tests/fixtures/value-search.json")
}

/// 夹具逐条断言：每行 `[mode, query, input, expected]`，`pair` 表示调用
/// `ValueMatcher::build(Json, query).matches_pair(field, value)`；其余调用 `matches`。
/// 每行连续检查两次（复用同一个匹配器），确保无跨调用状态泄漏。
#[test]
fn fixture_every_case_from_file() {
    let text = fs::read_to_string(fixture_path()).expect("读取 tests/fixtures/value-search.json");
    let data: Json = serde_json::from_str(&text).expect("夹具必须是合法 JSON");
    let cases = data.as_array().expect("夹具顶层必须是数组");
    assert!(!cases.is_empty(), "夹具不能为空");

    let mut counts: BTreeMap<String, usize> = BTreeMap::new();

    for (idx, case) in cases.iter().enumerate() {
        let cols = case
            .as_array()
            .unwrap_or_else(|| panic!("夹具第 {} 行必须是数组", idx));
        assert_eq!(cols.len(), 4, "夹具第 {} 行应有 4 列", idx);
        let mode_str = cols[0].as_str().expect("mode 必须是字符串");
        let query = cols[1].as_str().expect("query 必须是字符串");
        let expected = cols[3].as_bool().expect("expected 必须是布尔值");
        *counts.entry(mode_str.to_string()).or_default() += 1;

        let mode = if mode_str == "pair" {
            SearchMode::Json
        } else {
            SearchMode::parse(mode_str).unwrap_or_else(|| panic!("未知夹具模式: {}", mode_str))
        };
        let matcher = ValueMatcher::build(mode, query);
        assert!(
            matcher.is_active(),
            "夹具第 {} 行 {:?} 应处于激活状态，error={:?}",
            idx,
            cols,
            matcher.error()
        );
        assert!(matcher.error().is_none(), "夹具第 {} 行不应报错", idx);

        let check = || -> bool {
            if mode_str == "pair" {
                let pair = cols[2]
                    .as_array()
                    .unwrap_or_else(|| panic!("pair 输入必须是 [field, value]"));
                let field = pair[0].as_str().expect("field 必须是字符串");
                let value = pair[1].as_str().expect("value 必须是字符串");
                matcher.matches_pair(field, value)
            } else {
                let input = cols[2].as_str().expect("text/regex/json 输入必须是字符串");
                matcher.matches(input)
            }
        };

        let first = check();
        assert_eq!(first, expected, "夹具第 {} 行 {:?}", idx, cols);
        let second = check();
        assert_eq!(
            second, expected,
            "复用同一匹配器时结果变化：夹具第 {} 行 {:?}",
            idx, cols
        );
    }

    // 条数以实际读到的文件为准，不硬编码；确认四种标记都存在即可。
    let total: usize = counts.values().sum();
    assert_eq!(total, cases.len());
    for required in ["text", "regex", "json", "pair"] {
        assert!(counts.contains_key(required), "夹具缺少 {} 样例", required);
    }
    eprintln!("value-search.json 实际条数 {}：{:?}", total, counts);
}

/// 旧版附录 B 的边界断言（11 项）。
#[test]
fn appendix_b_boundaries() {
    assert_eq!(
        ValueMatcher::build(SearchMode::Regex, "[").error(),
        Some(ERR_INVALID_REGEX)
    );
    assert_eq!(
        ValueMatcher::build(SearchMode::Regex, "[").error(),
        Some("无效的正则表达式")
    );
    assert_eq!(
        ValueMatcher::build(SearchMode::Regex, &"a".repeat(501)).error(),
        Some(ERR_INVALID_REGEX)
    );
    let max_len = ValueMatcher::build(SearchMode::Regex, &"a".repeat(500));
    assert!(max_len.is_active());
    assert!(max_len.error().is_none());
    assert!(ValueMatcher::build(SearchMode::Regex, "(a+)+$").is_risky());
    let empty_json = ValueMatcher::build(SearchMode::Json, "");
    assert!(!empty_json.is_active());

    let prefixes: [(&str, Option<&str>); 6] = [
        ("/^ab|c/", None),
        ("/^ab?d/", Some("a")),
        ("/^foo/i", None),
        ("/^foo/m", None),
        ("/^order:.+/", Some("order:")),
        ("^foo", None),
    ];
    for (query, expected) in prefixes {
        let matcher = ValueMatcher::build(SearchMode::Regex, query);
        assert_eq!(
            matcher.scan_prefix().as_deref(),
            expected,
            "scanPrefix 错误: {}",
            query
        );
    }
}

#[test]
fn invalid_regex_and_empty_query_are_inactive_and_match_nothing() {
    for query in [
        "[", "(", "*", "a**", "\\", "/a/ii", "/a/uv", "[z-a]", "a{2,1}", "/a{2,1}/",
    ] {
        let matcher = ValueMatcher::build(SearchMode::Regex, query);
        assert!(!matcher.is_active(), "{} 不应激活", query);
        assert_eq!(matcher.error(), Some(ERR_INVALID_REGEX), "{}", query);
        assert!(!matcher.is_risky(), "{}", query);
        assert_eq!(matcher.scan_prefix(), None, "{}", query);
        assert_eq!(matcher.glob_pattern(), "*", "{}", query);
        assert!(!matcher.matches("anything"), "无效正则不应命中: {}", query);
        assert!(
            !matcher.matches_pair("a", "b"),
            "无效正则不应命中 Hash: {}",
            query
        );
    }

    for mode in [SearchMode::Text, SearchMode::Regex, SearchMode::Json] {
        for query in ["", "   ", "\t\n", "\u{00A0}\u{FEFF}"] {
            let matcher = ValueMatcher::build(mode, query);
            assert!(!matcher.is_active(), "{:?} {:?} 不应激活", mode, query);
            assert_eq!(
                matcher.error(),
                Some(ERR_EMPTY_QUERY),
                "{:?} {:?}",
                mode,
                query
            );
            assert!(!matcher.matches("anything"), "{:?} {:?}", mode, query);
            assert!(!matcher.matches_pair("a", "b"), "{:?} {:?}", mode, query);
            assert_eq!(matcher.glob_pattern(), "*");
            assert_eq!(matcher.scan_prefix(), None);
            assert!(!matcher.is_risky());
        }
    }

    // 文本 "a*b" 是字面子串，仍然激活
    let star = ValueMatcher::build(SearchMode::Text, "a*b");
    assert!(star.is_active());
    assert!(star.error().is_none());
    assert!(star.matches("xa*by"));
    assert!(!star.matches("xa12by"));
    assert_eq!(star.glob_pattern(), "*a*b*");
}

#[test]
fn search_mode_parse_and_glob_patterns() {
    assert_eq!(SearchMode::parse("text"), Some(SearchMode::Text));
    assert_eq!(SearchMode::parse("regex"), Some(SearchMode::Regex));
    assert_eq!(SearchMode::parse("json"), Some(SearchMode::Json));
    assert_eq!(SearchMode::parse(""), None);
    assert_eq!(SearchMode::parse("TEXT"), None);
    assert_eq!(SearchMode::parse("glob"), None);
    assert_eq!(SearchMode::Text.as_str(), "text");
    assert_eq!(SearchMode::Regex.as_str(), "regex");
    assert_eq!(SearchMode::Json.as_str(), "json");

    assert_eq!(
        ValueMatcher::build(SearchMode::Text, "a*b").glob_pattern(),
        "*a*b*"
    );
    assert_eq!(
        ValueMatcher::build(SearchMode::Regex, "/^order:.+/").glob_pattern(),
        "order:*"
    );
    assert_eq!(
        ValueMatcher::build(SearchMode::Regex, "/^ab?d/").glob_pattern(),
        "a*"
    );
    // 文本模式查询会像旧版提交路径一样 trim（旧版在 startContentSearch 中 trim）
    let trimmed = ValueMatcher::build(SearchMode::Text, "  padded  ");
    assert_eq!(trimmed.query(), "padded");
    assert_eq!(trimmed.glob_pattern(), "*padded*");
    assert!(trimmed.matches("padded"));
}

#[test]
fn matcher_is_clone_send_sync() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<ValueMatcher>();
    let original = ValueMatcher::build(SearchMode::Json, "id=7");
    let cloned = original.clone();
    assert!(cloned.matches(r#"{"id":7}"#));
    assert!(original.matches(r#"{"id":7}"#));
}

#[test]
fn text_mode_literal_and_case_sensitive() {
    let m = ValueMatcher::build(SearchMode::Text, "Ping");
    assert!(m.matches("Ping"));
    assert!(!m.matches("ping"));
    assert_eq!(m.mode(), SearchMode::Text);

    let star = ValueMatcher::build(SearchMode::Text, "a*b");
    assert!(star.matches("xa*by"));
    assert!(!star.matches("xa12by"));
}

#[test]
fn json_field_scalar_compare_rules() {
    let matches =
        |query: &str, value: &str| ValueMatcher::build(SearchMode::Json, query).matches(value);

    // 整值比较：12 不匹配 123
    assert!(!matches("id=12", r#"{"id":123}"#));
    assert!(matches("id=12", r#"{"id":12}"#));
    assert!(matches("id=12", r#"{"id":"12"}"#));
    assert!(matches("id=12", r#"{"id":12.0}"#));
    assert!(!matches("id=12", r#"{"id":" 12"}"#));
    assert!(!matches("id=2", r#"{"id":12}"#));

    // 字段名区分大小写，值不区分大小写
    assert!(!matches("ID=12", r#"{"id":12}"#));
    assert!(!matches("id=12", r#"{"ID":12}"#));
    assert!(matches("id=12", r#"{"id":12}"#));
    assert!(matches("msg=hello", r#"{"msg":"HELLO"}"#));

    // 数组 / 对象不做标量比较，但字段“存在”时禁止回退全文
    assert!(!matches("id=7", r#"{"id":[7]}"#));
    assert!(!matches("id=7", r#"{"id":{"x":7}}"#));
    assert!(!matches("id=7", r#"{"id":8,"msg":"id=7"}"#));
    // 字段不存在时才回退到 `字段=值` 整词子串
    assert!(matches("id=7", "xxx id=7 yyy"));
    assert!(matches("id=7", "plain id=7 text"));
    assert!(matches("id=7", r#"{"other":"id=7"}"#));
    assert!(!matches("id=7", r#"{"id":8,"other":"id=7"}"#));

    // null / bool / 数字
    assert!(matches("paid=true tag=null", r#"{"paid":true,"tag":null}"#));
    assert!(matches("ok=TRUE", r#"{"ok":true}"#));
    assert!(matches("ok=false", r#"{"ok":false}"#));
    assert!(!matches("ok=false", r#"{"ok":true}"#));
    assert!(matches("tag=NULL", r#"{"tag":null}"#));
    assert!(!matches("tag=null", r#"{"tag":"none"}"#));
    assert!(matches(r#"msg=null"#, r#"{"msg":"null"}"#));

    // 数字按 JS Number::toString 规则比较（期望值由 Node v26.15.1 核对）
    assert!(matches("id=1", r#"{"id":1.0}"#));
    assert!(matches("id=1e+21", r#"{"id":1e21}"#));
    assert!(matches("id=100000000000000000000", r#"{"id":1e20}"#));
    assert!(matches(
        "id=0.30000000000000004",
        r#"{"id":0.30000000000000004}"#
    ));
    assert!(matches("id=9007199254740992", r#"{"id":9007199254740993}"#));
    assert!(!matches(
        "id=9007199254740993",
        r#"{"id":9007199254740993}"#
    ));
    assert!(matches("id=infinity", r#"{"id":1e400}"#));
    assert!(matches("id=5e-324", r#"{"id":5e-324}"#));
    assert!(matches(
        "id=1.7976931348623157e+308",
        r#"{"id":1.7976931348623157e308}"#
    ));
    assert!(matches("id=0", r#"{"id":-0}"#));
    assert!(!matches("id=-0", r#"{"id":-0}"#));
}

#[test]
fn json_terms_quotes_equals_and_unicode() {
    let matches =
        |query: &str, value: &str| ValueMatcher::build(SearchMode::Json, query).matches(value);

    // 引号保护内部空格
    assert!(matches(
        r#"msg="hello world" OK"#,
        r#"{"msg":"HELLO WORLD","status":"ok"}"#
    ));
    assert!(!matches(
        r#"msg="hello world" OK"#,
        r#"{"msg":"HELLO","status":"WORLD ok"}"#
    ));

    // 引号内的等号不是字段分隔符
    assert!(matches(r#""a=b""#, r#"{"x":"a=b"}"#));
    assert!(!matches(r#""a=b""#, r#"{"a":"b"}"#));
    assert!(matches("a=b", r#"{"a":"b"}"#));
    assert!(matches(r#"msg="a=b""#, r#"{"msg":"a=b"}"#));
    assert!(matches(r#"id=7 "a=b""#, r#"{"id":"7","msg":"a=b"}"#));

    // 第一个未加引号的等号切字段；后续 chunk 拼到字段值
    assert!(matches(r#"id=7"x""#, r#"{"id":"7x"}"#));
    assert!(!matches(r#"id="a=b""#, r#"{"id":"a"}"#));
    assert!(matches(r#"id="a=b""#, r#"{"id":"a=b"}"#));

    // 字段名或值为空时不算字段条件，整段查询按连续子串匹配
    assert!(matches("=abc", r#"{"x":"=abc"}"#));
    assert!(matches("id=", r#"{"x":"id="}"#));

    // 双引号本身不进入查询文本
    let quoted = ValueMatcher::build(SearchMode::Json, r#""pay OK""#);
    assert!(quoted.matches(r#"{"msg":"PAY ok"}"#));

    // 转义中文解码后可命中
    assert!(matches("中文", r#"{"msg":"\u4e2d\u6587"}"#));
    assert!(matches("msg=中文", r#"{"msg":"\u4e2d\u6587"}"#));
    assert!(matches("用户=张三", r#"{"用户":"\u5f20\u4e09"}"#));
    assert!(matches("用户=张三", r#"{"用户":"张三"}"#));
    assert!(!matches("中文", r#"{"msg":"\u4e2d"}"#));

    // 无字段条件：整段查询做连续子串（不自动拆词）
    assert!(matches("pay OK", r#"{"msg":"PAY ok"}"#));
    assert!(!matches("pay OK", r#"{"msg":"PAY later ok"}"#));
    assert!(matches("pay  OK", r#"{"msg":"PAY  ok"}"#));
    assert!(!matches("hello world", r#"{"msg":"hello\nworld"}"#));

    // 解析失败保留原文：原文含 `id=7` 整词时回退命中；原文只有 `"id":7` 时不会命中
    assert!(matches("id=12", "not json but id=12 here"));
    assert!(matches("id=7", r#"broken {"id":7 id=7"#));
    assert!(!matches("id=7", r#"{"id":7"#));
}

#[test]
fn json_cross_object_and_depth_and_nested() {
    let matches =
        |query: &str, value: &str| ValueMatcher::build(SearchMode::Json, query).matches(value);

    // 同一行不同对象可分别满足不同条件（AND）
    assert!(matches(
        "user=Alice paid=true",
        r#"[{"user":"ALICE"},{"paid":true}]"#
    ));
    assert!(matches("a=1 b=2", r#"[{"a":1},{"b":2}]"#));
    assert!(!matches("a=1 b=2", r#"[{"a":1},{"b":3}]"#));
    assert!(!matches("a=1 b=2", r#"{"a":1}"#));
    // 字段缺失时才回退到整词子串；字段存在但值不符（"{missing":"missing=2"}）禁止回退
    assert!(matches("a=1 missing=2", r#"{"a":1,"other":"missing=2"}"#));
    assert!(!matches(
        "a=1 missing=2",
        r#"{"a":1,"missing":"missing=2"}"#
    ));

    // 嵌套字符串 JSON（单层、双层编码）与顶层 JSON 字符串
    assert!(matches("uid=9", r#"{"data":"{\"uid\":9}"}"#));
    assert!(matches("uid=9", r#""{\"uid\":9}""#));
    assert!(matches("id=7", r#"{"a":"{\"id\":7}"}"#));
    assert!(matches("id=7", r#""{\"id\":7}""#));
    // 嵌套字符串若不可解析为对象/数组，不展开为字段，但整词仍可回退
    assert!(matches("id=7", r#"{"a":"see id=7"}"#));

    // 深度上限 6：根为 0，`a` 对象为 1 ... `f` 对象为 6，`g` 对象为 7 不参与结构化匹配
    let depth6 = r#"{"a":{"b":{"c":{"d":{"e":{"f":{"id":9}}}}}}}"#;
    let depth7 = r#"{"a":{"b":{"c":{"d":{"e":{"f":{"g":{"id":9}}}}}}}}"#;
    assert!(matches("id=9", depth6));
    assert!(!matches("id=9", depth7));
    // 深层字段未收集时，字段缺失才允许回退；原文里没有 id=9 整词，所以不命中
    assert!(!matches("id=9", depth7));

    // 嵌套对象的值也参与 haystack（键名和叶子值）
    assert!(matches("f=inner", r#"{"a":{"f":"inner"}}"#));
    assert!(matches("inner", r#"{"a":{"f":"inner"}}"#));
}

#[test]
fn json_decode_text_order_matches_js() {
    // 以下期望字符串均由 Node v26.15.1 直接导入旧版 valueMatcher.ts 的 decodeJsonText 得到。
    let raw = r#"{"b":1,"2":2,"a":3,"1":4,"01":5,"4294967295":6,"4294967294":7,"0":8}"#;
    assert_eq!(
        decode_json_text(raw),
        format!(
            "{}\n0\n8\n1\n4\n2\n2\n4294967294\n7\nb\n1\na\n3\n01\n5\n4294967295\n6",
            raw
        )
    );

    let raw = r#"{"data":"{\"b\":2,\"a\":1}","x":{"z":true,"a":null}}"#;
    assert_eq!(
        decode_json_text(raw),
        format!(
            "{}\ndata\n{{\"b\":2,\"a\":1}}\n{{\"b\":2,\"a\":1}}\nb\n2\na\n1\nx\nz\ntrue\na",
            raw
        )
    );

    let raw = r#""{\"uid\":9}""#;
    assert_eq!(
        decode_json_text(raw),
        format!("{}\n{{\"uid\":9}}\n{{\"uid\":9}}\nuid\n9", raw)
    );

    let raw = r#"[{"a":1},{"b":"[1,2]"}]"#;
    assert_eq!(
        decode_json_text(raw),
        format!("{}\na\n1\nb\n[1,2]\n[1,2]\n1\n2", raw)
    );

    let raw = r#"{"msg":"\u4e2d\u6587","n":1.0,"e":1e21,"big":9007199254740993,"inf":1e400}"#;
    assert_eq!(
        decode_json_text(raw),
        format!(
            "{}\nmsg\n中文\nn\n1\ne\n1e+21\nbig\n9007199254740992\ninf\nInfinity",
            raw
        )
    );

    let raw = r#"{"a":1,"b":2,"a":3}"#;
    assert_eq!(decode_json_text(raw), format!("{}\na\n3\nb\n2", raw));

    let raw = r#"{"s":"\u0001\b\f\n\r\t\"\\/中"}"#;
    assert_eq!(
        decode_json_text(raw),
        format!("{}\ns\n\u{1}\u{8}\u{c}\n\r\t\"\\/中", raw)
    );

    let raw = "  {\"x\":1}  ";
    assert_eq!(decode_json_text(raw), format!("{}\nx\n1", raw));

    assert_eq!(decode_json_text("not json"), "not json");
    assert_eq!(decode_json_text("[1,]"), "[1,]");
    assert_eq!(decode_json_text(r#"{"a":01}"#), r#"{"a":01}"#);

    // trim 空白集合：U+FEFF / U+00A0 会被 trim，U+0085 不会（与 JS String.trim 一致）
    let matches =
        |query: &str, value: &str| ValueMatcher::build(SearchMode::Json, query).matches(value);
    assert!(matches("a=1", "\u{FEFF}  {\"a\":1}  \u{00A0}"));
    assert!(!matches("a=1", "\u{0085}{\"a\":1}\u{0085}"));
}

#[test]
fn json_surrogate_pairs_are_decoded() {
    // 合法代理对按 UTF-16 规则合并为增补平面字符
    let m = ValueMatcher::build(SearchMode::Json, "msg=😀");
    assert!(m.matches(r#"{"msg":"\uD83D\uDE00"}"#));
    assert!(m.matches("{\"msg\":\"😀\"}"));
    assert!(!m.matches(r#"{"msg":"\uD83D"}"#));
}

#[test]
fn json_pair_fallback_when_no_field_terms() {
    // 旧版：JSON 模式没有字段条件时不定义 testPair，Hash 行退化为 test(field) || test(value)。
    let m = ValueMatcher::build(SearchMode::Json, "ali bob");
    assert!(m.is_active());
    // 整段查询是连续子串：分别看 field / value 都不包含 "ali bob"，不能跨两侧拼词
    assert!(!m.matches_pair("alice", "bob"));
    assert!(m.matches_pair("x", "say ali bob now"));
    // 有字段条件时才走 testPair 逻辑
    let with_field = ValueMatcher::build(SearchMode::Json, "user=alice ali");
    assert!(with_field.matches_pair("USER", "Alice"));
    assert!(!with_field.matches_pair("user", "Alice2"));
}

#[test]
fn json_pair_matches_ts_probe() {
    let pair = |query: &str, field: &str, value: &str| {
        ValueMatcher::build(SearchMode::Json, query).matches_pair(field, value)
    };
    assert!(pair("user=alice", "USER", "Alice"));
    assert!(!pair("user=alice", "user", "Alice2"));
    assert!(!pair("id=7", "payload", r#"{"id":7}"#));
    assert!(pair("id=7", "payload", "see id=7"));
    assert!(!pair("id=7 paid=true", "id", "7"));
    assert!(pair("user=alice ali", "USER", "Alice"));
    assert!(pair("id=7", "id", "7"));
    assert!(pair("id=7", "ID", "7"));
    assert!(!pair("id=7", "id ", " 7"));
    assert!(pair("x=y", "x", "y"));
    assert!(!pair("x=y", "x", "y "));
    assert!(pair("id=7", "ID", "7")); // 字段和值都忽略大小写做整值比较
    assert!(pair("empty=null", "empty", "NULL"));
}

#[test]
fn matches_pair_per_mode_value_only_behavior() {
    // 文本模式：matches_pair 退化为 field/value 任一包含（行级 Hash 文本预筛规则见 RowTester）
    let t = ValueMatcher::build(SearchMode::Text, "order:");
    assert!(t.matches_pair("order:1", "x"));
    assert!(t.matches_pair("misc", "x order:42"));
    assert!(!t.matches_pair("misc", "nothing"));

    // 正则模式：field 或 value 任一命中即可（仅 value 命中也能找到）
    let r = ValueMatcher::build(SearchMode::Regex, "/^order:/");
    assert!(r.matches_pair("order:1", "x"));
    assert!(r.matches_pair("misc", "order:42"));
    assert!(!r.matches_pair("misc", "nothing"));

    // JSON 模式：走 testPair；字段存在但值不符时只允许整词子串回退
    let j = ValueMatcher::build(SearchMode::Json, "id=7");
    assert!(j.matches_pair("id", "7"));
    assert!(j.matches_pair("payload", "see id=7"));
    assert!(!j.matches_pair("payload", r#"{"id":7}"#));
    assert!(!j.matches_pair("id", "8"));
    // 关键词可以分布在 field / value 两侧
    let kw = ValueMatcher::build(SearchMode::Json, "user=alice ali");
    assert!(kw.matches_pair("USER", "Alice"));
    assert!(kw.matches_pair("user", "alice"));
    assert!(!kw.matches_pair("user", "bob"));
}

#[test]
fn regex_utf16_length_limit() {
    // ASCII：500 允许，501 拒绝
    assert!(ValueMatcher::build(SearchMode::Regex, &"a".repeat(500)).is_active());
    assert_eq!(
        ValueMatcher::build(SearchMode::Regex, &"a".repeat(501)).error(),
        Some(ERR_INVALID_REGEX)
    );

    // 一个 emoji = 2 个 UTF-16 code unit：250 个 emoji（500 code unit）允许（配合 u 标志）
    let ok = format!("/{}/u", "😀".repeat(250));
    assert!(ValueMatcher::build(SearchMode::Regex, &ok).is_active());
    let too_long = format!("/{}/u", "😀".repeat(251));
    assert_eq!(
        ValueMatcher::build(SearchMode::Regex, &too_long).error(),
        Some(ERR_INVALID_REGEX)
    );

    // 500 个 emoji = 1000 code unit > 500 → 拒绝
    assert_eq!(
        ValueMatcher::build(SearchMode::Regex, &"😀".repeat(500)).error(),
        Some(ERR_INVALID_REGEX)
    );
    assert_eq!(
        ValueMatcher::build(SearchMode::Regex, &"😀".repeat(251)).error(),
        Some(ERR_INVALID_REGEX)
    );

    // 250 个 emoji 裸表达式长度合法（500 unit），但非 u 模式的增补字符语义无法等价，
    // 返回明确的不支持错误而不是静默按另一语义执行
    let bare = ValueMatcher::build(SearchMode::Regex, &"😀".repeat(250));
    assert_eq!(bare.error(), Some(ERR_UNSUPPORTED_REGEX));
    assert!(!bare.matches("😀"));
}

#[test]
fn regex_compat_unicode_escape_without_u_flag() {
    // JS 非 u 模式：`\u{41}` 等价于 `u{41}`（41 个 u），不是字符 'A'
    let m = ValueMatcher::build(SearchMode::Regex, r"\u{41}");
    assert!(m.is_active());
    assert!(!m.matches("A"));
    assert!(m.matches(&"u".repeat(41)));
    // 裸表达式默认 i：大写 U 也命中
    assert!(m.matches(&"U".repeat(41)));

    let cls = ValueMatcher::build(SearchMode::Regex, r"[\u{41}]");
    assert!(cls.is_active());
    assert!(!cls.matches("A"));
    assert!(cls.matches("u"));
    assert!(cls.matches("4"));

    let big = ValueMatcher::build(SearchMode::Regex, r"\u{1F600}");
    assert!(big.is_active());
    assert!(!big.matches("😀"));
    assert!(big.matches("u{1F600}"));

    // 有 u 标志时按码点转义处理
    let u = ValueMatcher::build(SearchMode::Regex, r"/\u{41}/u");
    assert!(u.is_active());
    assert!(u.matches("A"));
}
