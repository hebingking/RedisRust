//! RedisRust 隔离集成测试（真实 Redis 8.12.2，仅 127.0.0.1 临时实例）。
//!
//! 通过 `REDISRUST_TEST_URL` 传入由 `scripts/test-isolated.ps1` 创建并核实的端点；
//! 未设置时直接返回（不会触碰用户现有 Redis）。所有用例共享同一临时实例，用互斥锁串行执行，
//! 每个用例开始时 FLUSHALL 并写入确定性种子数据。

use redis::aio::MultiplexedConnection;
use serde_json::{json, Value};
use std::sync::mpsc;
use std::time::{Duration, Instant};
use tauri::ipc::{CallbackFn, InvokeBody};
use tauri::test::{mock_builder, mock_context, noop_assets, MockRuntime, INVOKE_KEY};
use tauri::webview::InvokeRequest;
use tauri::Listener;

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
fn b64(data: &[u8]) -> String {
    let mut out = String::new();
    for c in data.chunks(3) {
        let b0 = c[0] as u32;
        let b1 = *c.get(1).unwrap_or(&0) as u32;
        let b2 = *c.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(B64[((n >> 18) & 63) as usize] as char);
        out.push(B64[((n >> 12) & 63) as usize] as char);
        out.push(if c.len() > 1 { B64[((n >> 6) & 63) as usize] as char } else { '=' });
        out.push(if c.len() > 2 { B64[(n & 63) as usize] as char } else { '=' });
    }
    out
}

fn b64s(s: &str) -> String {
    b64(s.as_bytes())
}

static TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
fn lock() -> std::sync::MutexGuard<'static, ()> {
    TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner())
}

fn test_url() -> Option<String> {
    std::env::var("REDISRUST_TEST_URL").ok().filter(|v| !v.is_empty())
}

fn block_on<F: std::future::Future>(f: F) -> F::Output {
    tauri::async_runtime::block_on(f)
}

struct Ui {
    app: tauri::App<MockRuntime>,
    wv: tauri::WebviewWindow<MockRuntime>,
}

fn new_ui() -> Ui {
    let app = redisrust_lib::with_worker(mock_builder(), Some(env!("CARGO_BIN_EXE_redisrust").into())).build(mock_context(noop_assets())).expect("mock app");
    let wv = tauri::WebviewWindowBuilder::new(&app, "main", Default::default()).build().expect("mock webview");
    Ui { app, wv }
}

impl Ui {
    fn call(&self, cmd: &str, args: Value) -> Result<Value, String> {
        let req = InvokeRequest {
            cmd: cmd.into(),
            callback: CallbackFn(0),
            error: CallbackFn(1),
            url: "http://tauri.localhost".parse().unwrap(),
            body: InvokeBody::Json(args),
            headers: Default::default(),
            invoke_key: INVOKE_KEY.to_string(),
        };
        tauri::test::get_ipc_response(&self.wv, req)
            .map(|b| b.deserialize::<Value>().expect("JSON reply"))
            .map_err(|e| match e {
                Value::String(s) => s,
                other => other.to_string(),
            })
    }
    fn ok(&self, cmd: &str, args: Value) -> Value {
        self.call(cmd, args.clone()).unwrap_or_else(|e| panic!("{} {} failed: {}", cmd, args, e))
    }
    fn connect_as(&self, id: &str, url: &str, username: Option<&str>, password: Option<&str>) -> String {
        let mut args = json!({ "id": id, "name": id, "url": url, "options": {} });
        if let Some(u) = username {
            args["username"] = json!(u);
        }
        if let Some(p) = password {
            args["password"] = json!(p);
        }
        self.ok("connect_redis", args);
        self.epoch(id)
    }
    fn epoch(&self, id: &str) -> String {
        self.ok("connection_epoch", json!({ "connectionId": id })).as_str().unwrap().to_string()
    }
    fn scope(&self, id: &str, epoch: &str, db: i64) -> Value {
        json!({ "connectionId": id, "connectionEpoch": epoch, "db": db })
    }
    fn progress_rx(&self) -> mpsc::Receiver<Value> {
        let (tx, rx) = mpsc::channel();
        self.app.listen_any("analysis-progress", move |e| {
            let _ = tx.send(serde_json::from_str::<Value>(e.payload()).unwrap());
        });
        rx
    }
    fn detail(&self, sc: &Value, key: &[u8]) -> Result<Value, String> {
        self.call("get_key_detail_scoped", json!({ "scope": sc, "keyB64": b64(key), "limit": 500 }))
    }
}

fn wait_done(rx: &mpsc::Receiver<Value>, job: u64, timeout: Duration) -> Value {
    let end = Instant::now() + timeout;
    loop {
        let left = end.saturating_duration_since(Instant::now());
        let p = rx.recv_timeout(left).unwrap_or_else(|_| panic!("job {} 超时未完成", job));
        assert!(p["jobId"].is_u64() && p["seq"].is_u64(), "progress shape: {}", p);
        if p["jobId"] == job && p["done"] == true {
            return p;
        }
    }
}

// Separate, loopback-only fixture with authentication required. Unlike the
// ordinary isolated server, a connection that omitted AUTH cannot pass PING.
#[test]
#[ignore = "Requires the disposable ACL fixture on REDISRUST_AUTH_TEST_PORT"]
fn test_button_and_connect_use_the_same_typed_acl_password() {
    let port: u16 = std::env::var("REDISRUST_AUTH_TEST_PORT").unwrap().parse().unwrap();
    let ui = new_ui();
    let mut form = json!({
        "url": format!("127.0.0.1:{}", port), "username": "form-test",
        "password": "local-fixture-only", "savedId": null, "useSavedPassword": false,
        "options": { "db": 7, "readOnly": true }, "sshSecret": null, "sentinelSecret": null
    });
    assert!(ui.call("test_connection", form.clone()).unwrap().is_u64());
    form["id"] = json!("form-test");
    form["name"] = json!("form-test");
    let info = ui.call("connect_redis", form).unwrap();
    assert_eq!(info["id"], "form-test");
    ui.ok("disconnect_redis", json!({ "id": "form-test" }));
}

fn start_analysis(ui: &Ui, id: &str, epoch: &str, req: Value) -> u64 {
    let mut base = json!({
        "connectionId": id, "connectionEpoch": epoch, "dbs": [0], "mode": "memory",
        "pattern": "", "commandsPerSecond": 2000, "topN": 100, "samples": 5,
        "delimiter": ":", "maxDepth": 3, "groupIds": true, "persistIndex": true
    });
    for (k, v) in req.as_object().unwrap() {
        base[k] = v.clone();
    }
    ui.ok("start_analysis", json!({ "request": base })).as_u64().unwrap()
}

fn scope_of(ui: &Ui, rx: Option<&mpsc::Receiver<Value>>, id: &str, epoch: &str, req: Value) -> (u64, Value, Value) {
    let job = start_analysis(ui, id, epoch, req);
    let done = wait_done(rx.expect("需要事件监听"), job, Duration::from_secs(120));
    let snap = ui.ok("get_analysis", json!({ "jobId": job }));
    (job, done, snap)
}

async fn direct(url: &str, db: i64) -> MultiplexedConnection {
    let rest = url.strip_prefix("redis://").unwrap_or(url);
    let host_port = rest.split('/').next().unwrap_or(rest);
    redis::Client::open(format!("redis://{}/{}", host_port, db)).unwrap().get_multiplexed_async_connection().await.unwrap()
}

fn seed(url: &str, db: i64, cmds: &[redis::Cmd]) {
    let con = block_on(direct(url, db));
    for c in cmds {
        let mut c2 = con.clone();
        block_on(c.query_async::<redis::Value>(&mut c2)).unwrap_or_else(|e| panic!("seed 命令失败: {}", e));
    }
}

fn c(args: &[&str]) -> redis::Cmd {
    let mut cmd = redis::cmd(args[0]);
    for a in &args[1..] {
        cmd.arg(*a);
    }
    cmd
}

fn flushall(url: &str) {
    seed(url, 0, &[c(&["FLUSHALL"])]);
}

#[test]
fn stream_group_diagnostics_are_scoped_and_read_only() {
    let Some(url) = test_url() else { return };
    let _guard = lock();
    // 仅在隔离实例准备两位消费者和三条未确认消息。
    let key = "qa:pel";
    seed(&url, 1, &[
        c(&["DEL", key]),
        c(&["XADD", key, "1000-0", "k", "a"]),
        c(&["XADD", key, "1000-1", "k", "b"]),
        c(&["XADD", key, "1000-2", "k", "c"]),
        c(&["XGROUP", "CREATE", key, "g", "0"]),
        c(&["XREADGROUP", "GROUP", "g", "one", "COUNT", "2", "STREAMS", key, ">"]),
        c(&["XREADGROUP", "GROUP", "g", "two", "COUNT", "1", "STREAMS", key, ">"]),
    ]);
    let ui = new_ui();
    ui.connect_as("pel", &url, None, None);
    ui.ok("set_read_only", json!({"id":"pel", "readOnly":true}));
    let epoch = ui.epoch("pel");
    let sc = ui.scope("pel", &epoch, 1);
    let detail = ui.detail(&sc, key.as_bytes()).unwrap();
    assert_eq!(detail["value"]["data"]["group_count"], 1);
    assert_eq!(detail["value"]["data"]["groups"], json!([]));
    let args = json!({"scope": sc, "keyB64": b64s(key)});
    let before = ui.ok("stream_groups_scoped", args.clone());
    assert_eq!(before[0]["name_b64"], b64s("g"));
    assert_eq!(before[0]["pending"], 3);
    let members = ui.ok("stream_consumers_scoped", json!({
        "scope": sc, "keyB64": b64s(key), "groupB64": b64s("g")
    }));
    assert_eq!(members.as_array().unwrap().len(), 2);
    let page = |start: Option<&str>, owner: Option<&str>, idle: u64| ui.ok("stream_pending_page", json!({
        "scope": sc, "keyB64": b64s(key), "groupB64": b64s("g"),
        "start": start, "consumerB64": owner.map(b64s), "minIdleMs":idle, "limit":2
    }));
    let first = page(None, None, 0);
    assert_eq!(first["rows"][0]["id"], "1000-0");
    assert_eq!(first["rows"][1]["id"], "1000-1");
    assert_eq!(first["next_start"], "1000-2");
    let last = page(first["next_start"].as_str(), None, 0);
    assert_eq!(last["rows"].as_array().unwrap().len(), 1);
    assert_eq!(last["rows"][0]["id"], "1000-2");
    assert!(last["next_start"].is_null());
    assert_eq!(page(None, Some("two"), 0)["rows"][0]["id"], "1000-2");
    assert_eq!(page(None, None, 86_400_000)["rows"], json!([]));
    let body = ui.ok("stream_range_page", json!({
        "scope": sc, "keyB64": b64s(key), "minId":"1000-0", "maxId":"1000-0", "ascending":true, "limit":1
    }));
    assert_eq!(body["entries"][0]["fields"][0][1], "a");
    assert_eq!(page(None, None, 0)["rows"][0]["deliveries"], 1);
    assert_eq!(ui.ok("stream_groups_scoped", args), before);
    for bad in [ui.scope("pel", "expired", 1), ui.scope("pel", &epoch, 0)] {
        assert!(ui.call("stream_groups_scoped", json!({"scope":bad,"keyB64":b64s(key)})).is_err());
    }
}

fn mem_usage(url: &str, db: i64, key: &str) -> u64 {
    let con = block_on(direct(url, db));
    let mut con = con;
    let v: redis::Value = block_on(redis::cmd("MEMORY").arg("USAGE").arg(key).arg("SAMPLES").arg(5).query_async(&mut con)).unwrap();
    match v {
        redis::Value::Int(n) => n as u64,
        other => panic!("MEMORY USAGE 返回异常: {:?}", other),
    }
}

fn collect_content(ui: &Ui, req: Value) -> (Vec<Value>, Vec<Value>, bool) {
    let sid = ui.ok("start_content_search", json!({ "req": req })).as_str().unwrap().to_string();
    let mut rows = Vec::new();
    let mut batches = Vec::new();
    let mut seq = 0u64;
    loop {
        seq += 1;
        let batch = ui.ok("read_content_batch", json!({ "sessionId": sid, "seq": seq }));
        batches.push(batch.clone());
        rows.extend(batch["rows"].as_array().unwrap().iter().cloned());
        if batch["exhausted"].as_bool().unwrap() || seq > 2000 {
            break;
        }
    }
    let _ = ui.call("stop_content_search", json!({ "sessionId": sid }));
    let scanned: u64 = batches.iter().map(|b| b["scanned"].as_u64().unwrap_or(0)).sum();
    (rows.clone(), batches, scanned > 0)
}

// ─── DB01 作用域隔离 / 并行分析不串库 ────────────────────────────────────────

#[test]
fn db01_scope_isolation_and_parallel_analysis() {
    let Some(url) = test_url() else { return };
    let _g = lock();
    flushall(&url);
    let big = "x".repeat(4096);
    seed(&url, 0, &[c(&["SET", "same", "abc"])]);
    seed(&url, 2, &[c(&["SET", "same", &big])]);
    let ui = new_ui();
    let epoch = ui.connect_as("s1", &url, None, None);
    let s0 = ui.scope("s1", &epoch, 0);
    let s2 = ui.scope("s1", &epoch, 2);
    let s5 = ui.scope("s1", &epoch, 5);

    let d0 = ui.detail(&s0, b"same").unwrap();
    let d2 = ui.detail(&s2, b"same").unwrap();
    assert_eq!(d0["value"]["data"], "abc");
    assert_eq!(d0["size"], 3);
    assert_eq!(d2["value"]["data"].as_str().unwrap().len(), 4096);
    assert_eq!(d2["size"], 4096);
    assert!(ui.detail(&s5, b"same").is_err(), "db5 不应看到 same");

    // 浏览 db2 与在 db2 控制台写入，不影响 db0
    let b2 = ui.ok("browse_keys", json!({ "scope": s2, "pattern": "*", "exact": false, "cursor": "0", "count": 200 }));
    assert_eq!(b2["keys"][0]["displayName"], "same");
    ui.ok("execute_command_scoped", json!({ "scope": s2, "command": "SET console:probe yes" }));
    assert_eq!(ui.detail(&s0, b"same").unwrap()["value"]["data"], "abc");

    // 并行分析 3 个 DB，同时浏览 db2 与执行终端命令
    let rx = ui.progress_rx();
    let job = start_analysis(&ui, "s1", &epoch, json!({ "dbs": [0, 2, 5], "pattern": "same", "topN": 10 }));
    let _b = ui.ok("browse_keys", json!({ "scope": s2, "pattern": "*", "exact": false, "cursor": "0", "count": 10 }));
    ui.ok("execute_command_scoped", json!({ "scope": s2, "command": "SET console:probe2 1" }));
    ui.ok("execute_command_scoped", json!({ "scope": s0, "command": "PING" }));
    let done = wait_done(&rx, job, Duration::from_secs(60));
    assert!(done["error"].is_null(), "分析失败: {}", done);
    let snap = ui.ok("get_analysis", json!({ "jobId": job }));
    let dbs = snap["dbs"].as_array().unwrap();
    assert_eq!(dbs.len(), 3, "{}", snap);
    let r0 = &dbs[0];
    let r2 = &dbs[1];
    let r5 = &dbs[2];
    assert_eq!(r0["db"], 0);
    assert_eq!(r2["db"], 2);
    assert_eq!(r5["db"], 5);
    // 独立基准：同一实例相同 SAMPLES 的 MEMORY USAGE
    let m0 = mem_usage(&url, 0, "same");
    let m2 = mem_usage(&url, 2, "same");
    assert_eq!(r0["bytes"].as_u64(), Some(m0), "db0 内存与基准不一致: {}", r0);
    assert_eq!(r2["bytes"].as_u64(), Some(m2), "db2 内存与基准不一致: {}", r2);
    assert_eq!(r0["unique"], 1);
    assert_eq!(r2["unique"], 1);
    assert_eq!((r5["unique"].as_u64(), r5["bytes"].as_u64()), (Some(0), Some(0)));
    assert_eq!(r5["state"], "completed");
    assert_eq!(r5["totalAtStart"], 0);
}

// ─── DB02 原始字节身份 / 精确搜索 ───────────────────────────────────────────

#[test]
fn db02_binary_keys_and_exact_search() {
    let Some(url) = test_url() else { return };
    let _g = lock();
    flushall(&url);
    let con = block_on(direct(&url, 0));
    for (k, v) in [
        (&b"\xe4\xb8\xad\xe6\x96\x87\xe9\x94\xae"[..], &b"1"[..]),
        (&b""[..], &b"empty"[..]),
        (&b"nul\x00key"[..], &b"n"[..]),
        (&b"bad\xff\xfe"[..], &b"bad"[..]),
        (&b"user"[..], &b"u"[..]),
        (&b"user:42"[..], &b"42"[..]),
        (&b"a*b"[..], &b"lit"[..]),
        (&b"aXb"[..], &b"x"[..]),
    ] {
        let mut cc = con.clone();
        block_on(redis::cmd("SET").arg(k).arg(v).query_async::<()>(&mut cc)).unwrap();
    }
    let ui = new_ui();
    let epoch = ui.connect_as("s1", &url, None, None);
    let sc = ui.scope("s1", &epoch, 0);
    let all = ui.ok("browse_keys", json!({ "scope": sc, "pattern": "*", "exact": false, "cursor": "0", "count": 200 }));
    let keys = all["keys"].as_array().unwrap();
    assert_eq!(keys.len(), 8, "{:?}", keys);
    let session = ui.ok("start_browse", json!({"scope":sc, "pattern":"*", "exact":false}));
    let progress = ui.ok("append_browse", json!({"scope":sc,"sessionId":session,"count":200}));
    assert_eq!(progress["loaded"], 8);
    assert_eq!(progress["exhausted"], true);
    assert!(progress.get("keys").is_none());
    let mut args = json!({"scope":sc,"sessionId":session,"tree":true,"delimiter":":","folder":"","offset":0,"limit":50});
    let root = ui.ok("browse_window", args.clone());
    assert_eq!(root["total"],8);
    assert_eq!(root["rows"][0]["folder"],b64s("user:"));
    assert!(root["rows"].as_array().unwrap().iter().any(|r|r["keyB64"]==b64s("user")));
    args["folder"] = root["rows"][0]["folder"].clone();
    let child = ui.ok("browse_window", args.clone());
    assert_eq!(child["rows"][0]["displayName"],"user:42");
    args["tree"] = json!(false);
    let flat = ui.ok("browse_window", args.clone());
    for key in keys {
        assert!(flat["rows"].as_array().unwrap().iter().any(|r|r["keyB64"]==key["keyB64"]));
    }
    args["scope"]["db"] = json!(1);
    assert!(ui.call("browse_window",args.clone()).is_err());
    args["scope"] = sc.clone();
    ui.ok("release_browse",json!({"scope":sc,"sessionId":session}));
    assert!(ui.call("browse_window",args).is_err());
    let names: Vec<String> = keys.iter().map(|k| k["displayName"].as_str().unwrap().to_string()).collect();
    assert!(names.contains(&"中文键".to_string()));
    assert!(names.contains(&"bad\\xff\\xfe".to_string()), "非法 UTF-8 显示规则: {:?}", names);
    assert!(names.contains(&"nul\\x00key".to_string()), "NUL 显示规则: {:?}", names);
    // keyB64 可逆：把响应中的 b64 解回原始字节
    let bad = keys.iter().find(|k| k["displayName"] == "bad\\xff\\xfe").unwrap();
    let decoded = {
        let s = bad["keyB64"].as_str().unwrap();
        // 直接用内部语义验证：通过 get_key_meta_batch 按同一 b64 查询并核对 nameBytes
        s.to_string()
    };
    let bad_b64 = String::from_utf8(bad["keyB64"].as_str().unwrap().as_bytes().to_vec()).unwrap();
    let metas = ui.ok("get_key_meta_batch", json!({ "scope": sc, "keysB64": [decoded, b64s("中文键"), b64(b"nul\x00key"), b64s(""), bad_b64], "samples": 5 }));
    let metas = metas.as_array().unwrap();
    assert_eq!(metas[0]["nameBytes"], "5");
    assert_eq!(metas[0]["displayName"], "bad\\xff\\xfe");
    assert_eq!(metas[1]["nameBytes"], "9", "中文键按原始字节计 9 B");
    assert_eq!(metas[2]["keyB64"], b64(b"nul\x00key"));
    assert_eq!(metas[3]["nameBytes"], "0", "空键名合法");
    assert_eq!(metas[3]["logical"]["value"], "5");
    let empty_detail = ui.detail(&sc, b"").unwrap();
    assert_eq!(empty_detail["value"]["data"], "empty");
    let bad_detail = ui.detail(&sc, b"bad\xff\xfe").unwrap();
    assert_eq!(bad_detail["value"]["data"], "bad");

    // 精确模式：a*b 只返回字面 a*b，不解释为模式
    let exact = ui.ok("browse_keys", json!({ "scope": sc, "pattern": "a*b", "exact": true, "cursor": "0", "count": 200 }));
    let ek = exact["keys"].as_array().unwrap();
    assert_eq!(ek.len(), 1, "精确匹配应只返回字面键: {:?}", ek);
    assert_eq!(ek[0]["displayName"], "a*b");
    // Glob 模式：a*b 同时匹配 a*b 与 aXb
    let glob = ui.ok("browse_keys", json!({ "scope": sc, "pattern": "a*b", "exact": false, "cursor": "0", "count": 200 }));
    let gnames: Vec<&str> = glob["keys"].as_array().unwrap().iter().map(|k| k["displayName"].as_str().unwrap()).collect();
    assert_eq!(gnames.len(), 2, "{:?}", gnames);
    assert!(gnames.contains(&"a*b") && gnames.contains(&"aXb"));
    // user 与 user:42 分别为独立 Key，不混淆
    assert_eq!(ui.detail(&sc, b"user").unwrap()["value"]["data"], "u");
    assert_eq!(ui.detail(&sc, b"user:42").unwrap()["value"]["data"], "42");
}

// ─── DB03 类型、逻辑单位、TTL 与大 String 截断 ──────────────────────────────

#[test]
fn db03_types_ttl_preview_truncation() {
    let Some(url) = test_url() else { return };
    let _g = lock();
    flushall(&url);
    let big = "A".repeat(70_000);
    seed(
        &url,
        0,
        &[
            c(&["SET", "s", "hello", "EX", "600"]),
            c(&["HSET", "h", "f1", "v1", "f2", "v2"]),
            c(&["RPUSH", "l", "a", "b", "c"]),
            c(&["SADD", "st", "x", "y"]),
            c(&["ZADD", "z", "98765", "abc"]),
            c(&["XADD", "stream", "1000-0", "msg", "hi"]),
            c(&["XADD", "stream", "1001-0", "msg", "bye"]),
            c(&["SET", "big", &big]),
        ],
    );
    let ui = new_ui();
    let epoch = ui.connect_as("s1", &url, None, None);
    let sc = ui.scope("s1", &epoch, 0);
    let keys: Vec<String> = ["s", "h", "l", "st", "z", "stream", "big"].iter().map(|k| b64(k.as_bytes())).collect();
    let metas = ui.ok("get_key_meta_batch", json!({ "scope": sc, "keysB64": keys, "samples": 5 }));
    let m = metas.as_array().unwrap();
    let expect: [(&str, &str, &str); 7] = [
        ("string", "5", "bytes"),
        ("hash", "2", "fields"),
        ("list", "3", "elements"),
        ("set", "2", "members"),
        ("zset", "1", "members"),
        ("stream", "2", "messages"),
        ("string", "70000", "bytes"),
    ];
    for (i, (ty, logical, unit)) in expect.iter().enumerate() {
        assert_eq!(m[i]["keyType"], *ty, "类型 {}", i);
        assert_eq!(m[i]["logical"]["state"], "ok", "{}", m[i]);
        assert_eq!(m[i]["logical"]["value"], *logical, "逻辑大小 {}", i);
        assert_eq!(m[i]["unit"], *unit, "单位 {}", i);
        assert_eq!(m[i]["memoryBytes"]["state"], "ok", "内存 {}", i);
    }
    // TTL：带过期是剩余毫秒；永久为 -1
    let ttl = m[0]["pttlMs"]["value"].as_str().unwrap().parse::<i64>().unwrap();
    assert!(ttl > 0 && ttl <= 600_000, "TTL 剩余毫秒: {}", ttl);
    assert_eq!(m[1]["pttlMs"]["value"], "-1");
    assert_eq!(m[6]["pttlMs"]["value"], "-1");

    // 大 String 预览截断（前 64 KiB），不把截断片段冒充完整内容
    let db = ui.detail(&sc, b"big").unwrap();
    assert_eq!(db["truncated"], true);
    assert_eq!(db["logicalValue"], "70000");
    let shown = db["value"]["data"].as_str().unwrap();
    assert_eq!(shown.len(), 65_536, "预览应限制在 64 KiB");
    assert_eq!(db["size"], 70_000, "逻辑大小仍为完整字节数");
    assert_eq!(db["truncated"], true);
    // 列表只返回受限条目数，同时报告总长度
    let dl = ui.call("get_key_detail_scoped", json!({ "scope": sc, "keyB64": b64(b"l"), "limit": 2 })).unwrap();
    assert_eq!(dl["size"], 3, "总元素数仍为 3");
    assert_eq!(dl["value"]["data"].as_array().unwrap().len(), 2, "只加载 2 条");
    assert_eq!(dl["truncated"], true);
    // 带 TTL 的键详情保留 pttl
    let ds = ui.detail(&sc, b"s").unwrap();
    assert!(ds["pttlMs"].as_str().unwrap().parse::<i64>().unwrap() > 0);
}

// ─── DB04 基准核对 / 排序 / 筛选独立 / CSV ───────────────────────────────────

#[test]
fn db04_baseline_sort_filter_and_csv() {
    let Some(url) = test_url() else { return };
    let _g = lock();
    flushall(&url);
    let mut cmds = Vec::new();
    let mut keys: Vec<String> = Vec::new();
    for i in 0..120u32 {
        let k = format!("user:{:03}", i);
        let v = "v".repeat((i as usize % 17) * 9 + 3);
        cmds.push(c(&["SET", &k, &v]));
        keys.push(k);
    }
    for i in 0..30u32 {
        let k = format!("order:{:03}", i);
        cmds.push(c(&["HSET", &k, "a", "1", "b", "2", "c", "3"]));
        keys.push(k);
    }
    for i in 0..10u32 {
        let k = format!("=evil:{}", i);
        cmds.push(c(&["SET", &k, "x"]));
        keys.push(k);
    }
    seed(&url, 0, &cmds);
    // 独立基准：逐个 MEMORY USAGE SAMPLES 5
    let mut baseline: Vec<(String, u64)> = keys.iter().map(|k| (k.clone(), mem_usage(&url, 0, k))).collect();
    baseline.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.as_bytes().cmp(b.0.as_bytes())));
    let baseline_bytes: u64 = baseline.iter().map(|x| x.1).sum();

    let ui = new_ui();
    let epoch = ui.connect_as("s1", &url, None, None);
    let rx = ui.progress_rx();
    let (job, _done, snap) = scope_of(&ui, Some(&rx), "s1", &epoch, json!({ "mode": "full", "persistIndex": true, "topN": 100, "samples": 5 }));
    let rep = &snap["dbs"][0];
    assert_eq!(rep["state"], "completed", "{}", rep);
    assert_eq!(rep["unique"], 160);
    assert_eq!(rep["bytes"].as_u64(), Some(baseline_bytes), "DB 合计应与独立基准一致");
    assert_eq!(rep["memoryComplete"], true);
    assert_eq!(rep["detailComplete"], true);
    assert_eq!(rep["indexAvailable"], true);
    let top = rep["topKeys"].as_array().unwrap();
    assert_eq!(top.len(), 100);
    for i in 0..100 {
        assert_eq!(top[i]["key"].as_str().unwrap(), baseline[i].0, "Top 顺序 {}", i);
        assert_eq!(top[i]["bytes"].as_u64().unwrap(), baseline[i].1, "Top 字节 {}", i);
    }

    let asc = ui.ok("analysis_page", json!({"jobId":job,"db":0,"sort":"mem_asc","pageSize":8}));
    let mut sorted = baseline.clone();
    sorted.sort_by(|a,b|a.1.cmp(&b.1).then_with(||a.0.cmp(&b.0)));
    for (i, row) in asc["rows"].as_array().unwrap().iter().enumerate() {
        assert_eq!(row["displayName"],sorted[i].0);
    }
    let next = &asc["nextToken"];
    let second = ui.ok("analysis_page",json!({"jobId":job,"db":0,"sort":"mem_asc","pageToken":next,"pageSize":4}));
    assert_eq!(second["rows"][0]["displayName"],sorted[8].0);
    assert_eq!(second["totalBytes"],asc["totalBytes"]);
    assert!(ui.call("analysis_page",json!({"jobId":job,"db":0,"sort":"key_asc","pageToken":next})).is_err());
    assert!(ui.call("analysis_page",json!({"jobId":job,"db":0,"sort":"mem_asc","minBytes":1,"pageToken":next})).is_err());

    // 分页（内存降序）：用上一页令牌稳定翻页，无重漏，且与基准顺序一致
    let mut all_rows = Vec::new();
    let mut token: Option<String> = None;
    let mut pages = 0;
    loop {
        let mut args = json!({ "jobId": job, "db": 0, "sort": "mem_desc", "pageSize": 13 });
        if let Some(t) = &token {
            args["pageToken"] = json!(t);
        }
        let page = ui.ok("analysis_page", args);
        let rows = page["rows"].as_array().unwrap();
        all_rows.extend(rows.iter().cloned());
        pages += 1;
        token = page["nextToken"].as_str().map(|s| s.to_string());
        if token.is_none() {
            assert_eq!(page["totalMatched"], 160);
            assert_eq!(page["totalBytes"].as_u64(), Some(baseline_bytes));
            break;
        }
        assert!(pages < 100);
    }
    assert_eq!(all_rows.len(), 160);
    for (i, r) in all_rows.iter().enumerate() {
        assert_eq!(r["displayName"], baseline[i].0, "分页顺序第 {} 项", i);
        assert_eq!(r["memoryBytes"].as_str().unwrap().parse::<u64>().unwrap(), baseline[i].1);
    }
    // key_asc 排序
    let page = ui.ok("analysis_page", json!({ "jobId": job, "db": 0, "sort": "key_asc", "pageSize": 500 }));
    let names: Vec<String> = page["rows"].as_array().unwrap().iter().map(|r| r["displayName"].as_str().unwrap().to_string()).collect();
    let mut sorted = keys.clone();
    sorted.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
    assert_eq!(names, sorted, "按原始 Key 字节排序");

    // 筛选（最小大小 / 类型）不改变原始合计
    let min = baseline[40].1;
    let expected_filtered: Vec<&(String, u64)> = baseline.iter().filter(|x| x.1 >= min).collect();
    let filtered = ui.ok("analysis_page", json!({ "jobId": job, "db": 0, "sort": "mem_desc", "minBytes": min, "pageSize": 500 }));
    assert_eq!(filtered["totalMatched"].as_u64(), Some(expected_filtered.len() as u64));
    let exp_bytes: u64 = expected_filtered.iter().map(|x| x.1).sum();
    assert_eq!(filtered["totalBytes"].as_u64(), Some(exp_bytes));
    let hash_only = ui.ok("analysis_page", json!({ "jobId": job, "db": 0, "sort": "mem_desc", "keyType": "hash", "pageSize": 500 }));
    assert_eq!(hash_only["totalMatched"], 30);
    let rep2 = ui.ok("get_analysis", json!({ "jobId": job }));
    assert_eq!(rep2["dbs"][0]["bytes"].as_u64(), Some(baseline_bytes), "筛选快捷查询不得改动原始合计");

    // 导出 CSV：UTF-8 BOM、可逆 key_b64、公式注入防护、范围与筛选
    let csv_path = std::env::temp_dir().join(format!("redisrust-it-{}.csv", std::process::id()));
    let path_str = csv_path.to_string_lossy().to_string();
    let exp = ui.ok("export_analysis", json!({ "jobId": job, "db": 0, "path": path_str }));
    assert_eq!(exp["rows"], 160);
    let bytes = std::fs::read(&csv_path).unwrap();
    assert!(bytes.starts_with(&[0xEF, 0xBB, 0xBF]), "CSV 应以 UTF-8 BOM 开头");
    let text = String::from_utf8_lossy(&bytes[3..]).to_string();
    assert_eq!(text.lines().count(), 161);
    assert!(text.lines().next().unwrap().contains("key_b64"));
    // =evil:0 的可见文本被防公式注入处理为 '=evil:0（CSV 字段内）
    let evil_line = text.lines().find(|l| l.contains(&b64(b"=evil:0"))).expect("存在可逆 key_b64 行");
    assert!(evil_line.starts_with("'="), "公式注入防护: {}", evil_line);
    // 导出类型筛选：只导出 hash 30 行 + 表头
    let exp_hash = ui.ok("export_analysis", json!({ "jobId": job, "db": 0, "path": path_str, "keyType": "hash" }));
    assert_eq!(exp_hash["rows"], 30);
    let _ = std::fs::remove_file(&csv_path);
    ui.ok("release_analysis", json!({ "jobId": job }));
    assert!(ui.call("get_analysis", json!({ "jobId": job })).is_err(), "释放后快照不可再查询");
}

// ─── DB06 ACL 降级 / 已知 Key 精确查询 / 缺失状态 ────────────────────────────

#[test]
fn db06_acl_denials_and_missing_status() {
    let Some(url) = test_url() else { return };
    let _g = lock();
    flushall(&url);
    seed(
        &url,
        0,
        &[
            c(&["SET", "k1", "hello"]),
            c(&["HSET", "h1", "a", "1"]),
            // 受限用户：无 MEMORY / CONFIG / INFO
            c(&["ACL", "SETUSER", "u_nomem", "reset", "on", ">pw", "~*", "+ping", "+hello", "+auth", "+client", "+select", "+type", "+pttl", "+strlen", "+hlen", "+llen", "+scard", "+zcard", "+xlen", "+getrange", "+lrange", "+scan", "+dbsize", "+slowlog"]),
            // 受限用户：无 SCAN / KEYS / HSCAN 等
            c(&["ACL", "SETUSER", "u_noscan", "reset", "on", ">pw", "~*", "+ping", "+hello", "+auth", "+client", "+select", "+type", "+pttl", "+strlen", "+hlen", "+getrange", "+memory", "+config", "+info", "+dbsize"]),
            // 受限用户：无 CONFIG / INFO
            c(&["ACL", "SETUSER", "u_nocfg", "reset", "on", ">pw", "~*", "+ping", "+hello", "+auth", "+client", "+select", "+type", "+pttl", "+strlen", "+hlen", "+scard", "+zcard", "+xlen", "+lrange", "+scan", "+memory", "+dbsize"]),
        ],
    );
    let ui = new_ui();

    // 无 MEMORY：元数据显式 denied（不是 0），逻辑长度仍可用
    let e1 = ui.connect_as("nomem", &url, Some("u_nomem"), Some("pw"));
    let sc = ui.scope("nomem", &e1, 0);
    let m = ui.ok("get_key_meta_batch", json!({ "scope": sc, "keysB64": [b64(b"k1"), b64(b"no-such-key")], "samples": 5 }));
    let m = m.as_array().unwrap();
    assert_eq!(m[0]["memoryBytes"]["state"], "denied", "{}", m[0]);
    assert_eq!(m[0]["logical"]["value"], "5");
    assert_eq!(m[1]["memoryBytes"]["state"], "missing", "{}", m[1]);
    assert_eq!(m[1]["logical"]["state"], "missing");
    assert!(ui.detail(&sc, b"no-such-key").is_err());
    // 分析：缺少 MEMORY 权限 → 内存完整性 false，不把失败折成 0 且 state 非 completed
    let rx = ui.progress_rx();
    let job = start_analysis(&ui, "nomem", &e1, json!({ "dbs": [0], "pattern": "*" }));
    let done = wait_done(&rx, job, Duration::from_secs(30));
    let snap = ui.ok("get_analysis", json!({ "jobId": job }));
    let rep = &snap["dbs"][0];
    assert_eq!(rep["memoryComplete"], false, "{}", rep);
    assert_ne!(rep["state"], "completed", "{}", rep);
    assert!(done["error"].is_null() || done["error"].as_str().is_some_and(|s| !s.is_empty()));
    assert!(rep["scanned"].as_u64().unwrap_or(0) >= 1, "至少扫描到 Key 数量");
    ui.ok("release_analysis", json!({ "jobId": job }));

    // 无 CONFIG/INFO：DB 范围不硬编码 16；概览报可理解错误
    let e3 = ui.connect_as("nocfg", &url, Some("u_nocfg"), Some("pw"));
    let sc3 = ui.scope("nocfg", &e3, 0);
    let dbs = ui.ok("list_databases", json!({ "scope": sc3 }));
    assert!(dbs["configured"].is_null(), "无 CONFIG 权限时不得假造 configured: {}", dbs);
    let disc = dbs["discovered"].as_array().unwrap();
    assert!(disc.iter().any(|d| d["db"] == 0 && d["keys"].as_u64().unwrap() >= 2), "keyspace 已发现的库: {}", dbs);
    assert!(ui.call("get_instance_overview", json!({ "scope": sc3 })).is_err(), "无 INFO 权限应返回错误");
    // 元数据仍可用
    let meta3 = ui.ok("get_key_meta_batch", json!({ "scope": sc3, "keysB64": [b64(b"k1")], "samples": 5 }));
    assert_eq!(meta3[0]["logical"]["value"], "5");

    // 无 SCAN：普通扫描报错；精确查已知 Key 仍可用
    let e2 = ui.connect_as("noscan", &url, Some("u_noscan"), Some("pw"));
    let sc2 = ui.scope("noscan", &e2, 0);
    let scan = ui.call("browse_keys", json!({ "scope": sc2, "pattern": "*", "exact": false, "cursor": "0", "count": 10 }));
    assert!(scan.is_err(), "SCAN 被拒绝时应返回错误而不是空结果");
    let exact = ui.ok("browse_keys", json!({ "scope": sc2, "pattern": "k1", "exact": true, "cursor": "0", "count": 10 }));
    assert_eq!(exact["keys"].as_array().unwrap().len(), 1);
    assert_eq!(exact["keys"][0]["displayName"], "k1");
    let dm = ui.ok("get_key_meta_batch", json!({ "scope": sc2, "keysB64": [b64(b"k1")], "samples": 5 }));
    assert_eq!(dm[0]["logical"]["value"], "5");
    assert_eq!(dm[0]["memoryBytes"]["state"], "ok");
    // 分析在 SCAN 被拒绝时显式标记扫描失败
    let rx2 = ui.progress_rx();
    let job = start_analysis(&ui, "noscan", &e2, json!({ "dbs": [0], "pattern": "*" }));
    wait_done(&rx2, job, Duration::from_secs(30));
    let snap = ui.ok("get_analysis", json!({ "jobId": job }));
    let rep = &snap["dbs"][0];
    assert_ne!(rep["state"], "completed");
    assert_eq!(rep["countComplete"], false, "{}", rep);
    assert!(!rep["errors"].as_array().unwrap().is_empty(), "{}", rep);
    ui.ok("release_analysis", json!({ "jobId": job }));
}

// ─── DB07 / E 多 DB 队列、暂停、恢复、取消、保留已完成 DB ─────────────────────

#[test]
fn db07_multidb_pause_resume_cancel_and_retain_completed() {
    let Some(url) = test_url() else { return };
    let _g = lock();
    flushall(&url);
    // db0 很小（很快完成），db2 较大（会被暂停/取消），db3 未开始
    let mut cmds = Vec::new();
    for i in 0..5 {
        cmds.push(c(&["SET", &format!("big:tiny{}", i), "x"]));
    }
    seed(&url, 0, &cmds);
    let lua = "for i=0,14999 do redis.call('SET', 'big:'..i, 'v') end return 1";
    seed(&url, 2, &[c(&["EVAL", lua, "0"])]);
    seed(&url, 3, &[c(&["SET", "last:1", "x"])]);

    let ui = new_ui();
    let epoch = ui.connect_as("s1", &url, None, None);
    let rx = ui.progress_rx();
    let job = start_analysis(&ui, "s1", &epoch, json!({ "dbs": [0, 2, 3], "mode": "full", "pattern": "big:*", "commandsPerSecond": 1200 }));
    // 等 db0 完成、db2 已产生首批进度
    let t0 = Instant::now();
    let db2_scanned = |snap: &Value| -> Option<u64> {
        snap["dbs"].as_array()?.iter().find(|r| r["db"] == 2).and_then(|r| r["scanned"].as_u64()).filter(|n| *n > 0)
    };
    loop {
        let snap = ui.ok("get_analysis", json!({ "jobId": job }));
        let db0_done = snap["dbs"].as_array().unwrap().iter().any(|r| r["db"] == 0 && r["state"] == "completed");
        if snap["currentDb"] == 2 && db0_done && db2_scanned(&snap).is_some() {
            break;
        }
        if t0.elapsed() > Duration::from_secs(40) {
            panic!("等待 db2 首批进度超时: {}", snap);
        }
        std::thread::sleep(Duration::from_millis(80));
    }
    assert_eq!(ui.ok("control_analysis", json!({ "jobId": job, "action": "pause" })), "paused");
    // 暂停允许当前在途小块收尾；等待计数稳定后再断言不再派发新批次
    let tp = Instant::now();
    let mut last = 0u64;
    let mut stable = 0u32;
    loop {
        let snap = ui.ok("get_analysis", json!({ "jobId": job }));
        let cur = snap["dbs"].as_array().unwrap().iter().find(|r| r["db"] == 2).unwrap()["scanned"].as_u64().unwrap();
        if cur == last && cur > 0 {
            stable += 1;
            if stable >= 4 {
                break;
            }
        } else {
            stable = 0;
            last = cur;
        }
        if tp.elapsed() > Duration::from_secs(8) {
            panic!("暂停后在途小块未在 8s 内收敛: last={} cur={}", last, cur);
        }
        std::thread::sleep(Duration::from_millis(120));
    }
    let s1 = ui.ok("get_analysis", json!({ "jobId": job }));
    let scanned1 = s1["dbs"].as_array().unwrap().iter().find(|r| r["db"] == 2).unwrap()["scanned"].as_u64().unwrap();
    std::thread::sleep(Duration::from_millis(700));
    let s2 = ui.ok("get_analysis", json!({ "jobId": job }));
    let scanned2 = s2["dbs"].as_array().unwrap().iter().find(|r| r["db"] == 2).unwrap()["scanned"].as_u64().unwrap();
    assert_eq!(scanned1, scanned2, "暂停后不得继续派发新批次: s1={} s2={}", scanned1, scanned2);

    assert_eq!(ui.ok("control_analysis", json!({ "jobId": job, "action": "resume" })), "running");
    let t1 = Instant::now();
    let mut scanned3 = scanned2;
    loop {
        let s3 = ui.ok("get_analysis", json!({ "jobId": job }));
        scanned3 = s3["dbs"].as_array().unwrap().iter().find(|r| r["db"] == 2).unwrap()["scanned"].as_u64().unwrap();
        if scanned3 > scanned2 {
            break;
        }
        if t1.elapsed() > Duration::from_secs(25) {
            panic!("恢复后应继续推进: {} -> {}", scanned2, scanned3);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(scanned3 > scanned2);
    assert_eq!(ui.ok("control_analysis", json!({ "jobId": job, "action": "cancel" })), "cancelled");
    let done = wait_done(&rx, job, Duration::from_secs(15));
    assert_eq!(done["state"], "cancelled");
    let snap = ui.ok("get_analysis", json!({ "jobId": job }));
    assert_eq!(snap["state"], "cancelled");
    let dbs = snap["dbs"].as_array().unwrap();
    let r0 = dbs.iter().find(|r| r["db"] == 0).expect("已完成 DB0 应保留");
    assert_eq!(r0["state"], "completed");
    assert_eq!(r0["unique"], 5);
    let r2 = dbs.iter().find(|r| r["db"] == 2).expect("DB2 部分结果应保留");
    assert_eq!(r2["state"], "cancelled");
    assert!(r2["unique"].as_u64().unwrap() > 0 && r2["unique"].as_u64().unwrap() < 15000);
    assert!(dbs.iter().all(|r| r["db"] != 3), "取消后不应再开始 db3");

    // 新任务与旧任务互不覆盖：取消旧任务后再启动新任务并完成
    let job2 = start_analysis(&ui, "s1", &epoch, json!({ "dbs": [3], "pattern": "*", "commandsPerSecond": 2000 }));
    let done2 = wait_done(&rx, job2, Duration::from_secs(20));
    assert!(done2["error"].is_null(), "{}", done2);
    let snap_old = ui.ok("get_analysis", json!({ "jobId": job }));
    let snap_new = ui.ok("get_analysis", json!({ "jobId": job2 }));
    assert_eq!(snap_old["state"], "cancelled");
    assert_eq!(snap_new["dbs"][0]["db"], 3);
    assert_eq!(snap_new["dbs"][0]["unique"], 1);
    assert_ne!(job, job2);
    ui.ok("release_analysis", json!({ "jobId": job }));
    ui.ok("release_analysis", json!({ "jobId": job2 }));
}

// ─── DB09 稳定翻页 / 关闭落盘 / 预算不足暂停 ──────────────────────────────────

#[test]
fn db09_stable_paging_memory_index_and_budget_pause() {
    let Some(url) = test_url() else { return };
    let _g = lock();
    flushall(&url);
    let mut cmds = Vec::new();
    for i in 0..20u32 {
        cmds.push(c(&["SET", &format!("eq:{:02}", i), "same-value"]));
    }
    cmds.push(c(&["SET", "eq:00x", "different"]));
    cmds.push(c(&["HSET", "early:hash", "f", "v"]));
    seed(&url, 0, &cmds);
    let ui = new_ui();
    let epoch = ui.connect_as("s1", &url, None, None);
    let rx = ui.progress_rx();

    // 关闭索引落盘（persistIndex=false）：完整明细仍可在内存中排序分页
    let (job, _d, snap) = scope_of(&ui, Some(&rx), "s1", &epoch, json!({ "mode": "full", "persistIndex": false, "pattern": "eq:*", "commandsPerSecond": 2000 }));
    let rep = &snap["dbs"][0];
    assert_eq!(rep["state"], "completed", "{}", rep);
    assert_eq!(rep["unique"], 21);
    assert_eq!(rep["indexAvailable"], true, "内存索引可用: {}", rep);
    // 等值内存的多条记录：按 (bytes desc, raw key asc) 稳定翻页，页大小变化结果不变
    for page_size in [4usize, 7] {
        let mut seen = Vec::new();
        let mut token: Option<String> = None;
        loop {
            let mut args = json!({ "jobId": job, "db": 0, "sort": "mem_desc", "pageSize": page_size });
            if let Some(t) = &token {
                args["pageToken"] = json!(t);
            }
            let page = ui.ok("analysis_page", args);
            for r in page["rows"].as_array().unwrap() {
                seen.push(r["displayName"].as_str().unwrap().to_string());
            }
            token = page["nextToken"].as_str().map(|s| s.to_string());
            if token.is_none() {
                break;
            }
        }
        assert_eq!(seen.len(), 21, "无重漏（pageSize={}）", page_size);
        let mut uniq = seen.clone();
        uniq.sort();
        uniq.dedup();
        assert_eq!(uniq.len(), 21);
    }
    ui.ok("release_analysis", json!({ "jobId": job }));

    // 内存去重预算不足：明确暂停并说明原因，保留部分结果
    let job2 = start_analysis(
        &ui,
        "s1",
        &epoch,
        json!({ "mode": "memory", "persistIndex": false, "pattern": "*", "memoryBudgetBytes": 1, "commandsPerSecond": 2000 }),
    );
    let done2 = wait_done(&rx, job2, Duration::from_secs(30));
    let snap2 = ui.ok("get_analysis", json!({ "jobId": job2 }));
    assert_eq!(snap2["state"], "paused", "预算不足应暂停: {}", snap2);
    let rep2 = &snap2["dbs"][0];
    assert_eq!(rep2["state"], "paused");
    assert!(rep2["note"].as_str().is_some_and(|n| n.contains("预算")), "暂停原因应明确: {}", rep2["note"]);
    assert_eq!(done2["state"], "paused");
    ui.ok("release_analysis", json!({ "jobId": job2 }));
}

// ─── C 内容搜索：Hash S02 / Set & ZSet S04 / List S03 / Stream S05 / Array S06 / S08 ─

#[test]
fn content_search_all_containers() {
    let Some(url) = test_url() else { return };
    let _g = lock();
    flushall(&url);
    let mut cmds = Vec::new();
    // S02 Hash
    cmds.push(c(&["HSET", "h", "misc", "order:42", "order:1", "xyz"]));
    // S04 Set / ZSet
    cmds.push(c(&["SADD", "st", "a*b", "a12b", "zzz"]));
    cmds.push(c(&["ZADD", "z", "98765", "abc"]));
    // S03 List：前 2000 条不匹配 + 205 条相同命中 + 末尾 2 条不匹配
    for chunk in 0..20 {
        let mut args: Vec<String> = vec!["RPUSH".into(), "lst".into()];
        for i in 0..100 {
            args.push(format!("miss-{}", chunk * 100 + i));
        }
        let refs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
        cmds.push(c(&refs));
    }
    {
        let mut args: Vec<String> = vec!["RPUSH".into(), "lst".into()];
        for _ in 0..205 {
            args.push("needle".into());
        }
        args.push("tail-1".into());
        args.push("tail-2".into());
        let refs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
        cmds.push(c(&refs));
    }
    // S05 Stream：405 条消息，含嵌套 JSON
    for i in 0..405u32 {
        let id = format!("1000-{}", i);
        let payload = if i % 50 == 0 { "{\"uid\":9,\"meta\":{\"id\":7}}" } else { "{\"msg\":\"plain\"}" };
        cmds.push(c(&["XADD", "strm", &id, "payload", payload, "seq", &i.to_string()]));
    }
    // S06 Array：稀疏索引 0, 8, 1000 命中 + 尾部未命中
    cmds.push(c(&["ARMSET", "arr", "0", "hit-zero", "8", "hit-eight", "1000", "hit-thousand", "1001", "tail"]));
    // S08：超大单行（>512 KiB）
    let huge = "Z".repeat(600_000);
    cmds.push(c(&["RPUSH", "huge", "small-hit", &huge]));
    seed(&url, 0, &cmds);

    let ui = new_ui();
    let epoch = ui.connect_as("s1", &url, None, None);
    let base = |kind: &str, key: &str, mode: &str, query: &str| {
        json!({
            "connectionId": "s1", "connectionEpoch": epoch, "db": 0, "tabId": "t1", "generation": 1,
            "keyB64": b64(key.as_bytes()), "kind": kind, "mode": mode, "query": query
        })
    };

    // S02：Hash 文本命中第二行；正则在 Rust 匹配 field 或 value
    let (rows, batches, _) = collect_content(&ui, base("hash", "h", "text", "order:"));
    assert_eq!(rows.len(), 1, "文本只应命中 field 含 order: 的行: {:?}", rows);
    assert_eq!(rows[0]["field"], "order:1");
    assert_eq!(batches[0]["serverPrefilter"], true);
    let (rows, batches, _) = collect_content(&ui, {
        let mut r = base("hash", "h", "regex", "/^order:/");
        r["scanPrefix"] = json!("");
        r
    });
    assert_eq!(rows.len(), 2, "正则必须返回两行（value 命中不能漏）: {:?}", rows);
    assert_eq!(batches[0]["serverPrefilter"], false);

    // S04：Set 文本 a*b 按 Redis Glob 命中两项
    let (rows, batches, _) = collect_content(&ui, base("set", "st", "text", "a*b"));
    let members: Vec<&str> = rows.iter().map(|r| r["member"].as_str().unwrap()).collect();
    assert_eq!(members.len(), 2, "Set 文本 Glob 应命中两项: {:?}", members);
    assert!(members.contains(&"a*b") && members.contains(&"a12b"));
    assert_eq!(batches[0]["serverPrefilter"], true);
    // ZSet：分值不参与文本匹配
    let (rows, _, _) = collect_content(&ui, base("zset", "z", "text", "98765"));
    assert!(rows.is_empty(), "ZSet 搜索 98765 不应命中仅分值相等的成员: {:?}", rows);
    let (rows, _, _) = collect_content(&ui, base("zset", "z", "regex", "/^abc$/"));
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["member"], "abc");
    assert_eq!(rows[0]["score"], "98765");

    // S03：List 分段读取，保留真实下标；命中索引 2000..=2204
    let (rows, batches, _) = collect_content(&ui, base("list", "lst", "text", "needle"));
    assert_eq!(batches.iter().map(|b| b["scanned"].as_u64().unwrap()).sum::<u64>(), 2207);
    assert_eq!(rows.len(), 205, "仅命中行通过 IPC");
    assert_eq!(batches[0]["serverPrefilter"], false);
    assert!(batches.len() >= 2, "应分批读取");
    let mut indexes: Vec<i64> = rows.iter().map(|r| r["index"].as_i64().unwrap()).collect();
    assert_eq!(indexes[0], 2000);
    assert_eq!(*indexes.last().unwrap(), 2204);
    indexes.sort();
    indexes.dedup();
    assert_eq!(indexes.len(), 205, "下标不重不漏");
    let hits: Vec<i64> = rows
        .iter()
        .filter(|r| r["value"] == "needle")
        .map(|r| r["index"].as_i64().unwrap())
        .collect();
    assert_eq!(hits.len(), 205);
    assert_eq!(hits.first(), Some(&2000));
    assert_eq!(hits.last(), Some(&2204));
    for w in hits.windows(2) {
        assert_eq!(w[1], w[0] + 1);
    }
    // 批次大小自适应不影响结果：首两批合计应覆盖 >2000 条之前的位置
    assert_eq!(batches[0]["scanned"], 2000);
    assert_eq!(batches[0]["rows"], json!([]));
    // 主动停止：保留已读批次，后续读取报错
    let sid = ui.ok("start_content_search", json!({ "req": base("list", "lst", "text", "needle") })).as_str().unwrap().to_string();
    let first = ui.ok("read_content_batch", json!({ "sessionId": sid, "seq": 1 }));
    assert_eq!(first["rows"], json!([]));
    ui.ok("stop_content_search", json!({ "sessionId": sid }));
    assert!(ui.call("read_content_batch", json!({ "sessionId": sid, "seq": 2 })).is_err(), "停止后不可继续取批");

    // S05：Stream 倒序、无重漏；范围边界；ID 不进入正文
    let (rows, batches, _) = collect_content(&ui, base("stream", "strm", "json", "payload"));
    assert_eq!(rows.len(), 405);
    let ids: Vec<&str> = rows.iter().map(|r| r["id"].as_str().unwrap()).collect();
    let mut uniq = ids.clone();
    uniq.sort();
    uniq.dedup();
    assert_eq!(uniq.len(), 405, "ID 不重不漏: 批次数 {}", batches.len());
    assert_eq!(ids.first(), Some(&"1000-404"));
    assert_eq!(ids.last(), Some(&"1000-0"));
    let seqs: Vec<u64> = ids.iter().map(|id| id.split('-').nth(1).unwrap().parse::<u64>().unwrap()).collect();
    assert!(seqs.windows(2).all(|w| w[0] > w[1]), "倒序按数值序号递减: {:?}", seqs);
    let nested = rows.iter().find(|r| r["id"] == "1000-0").unwrap();
    let fields = nested["fields"].as_array().unwrap();
    assert_eq!(fields[0][0], "payload");
    assert!(fields[0][1].as_str().unwrap().contains("\"uid\":9"));
    // ID 范围 [1000-100, 1000-200] 共 101 条
    let (nested, _, _) = collect_content(&ui, base("stream", "strm", "json", "id=7"));
    assert_eq!(nested.len(), 9);
    let mut ranged = base("stream", "strm", "text", "plain");
    ranged["minId"] = json!("1000-100");
    ranged["maxId"] = json!("1000-200");
    let (rows, _, _) = collect_content(&ui, ranged);
    assert_eq!(rows.len(), 98, "区间内有 3 个不匹配的消息");
    let range_ids: Vec<&str> = rows.iter().map(|r| r["id"].as_str().unwrap()).collect();
    assert!(range_ids.iter().all(|id| *id >= "1000-100" && *id <= "1000-200"));
    // ID 本身不加入匹配对象
    let (rows, _, _) = collect_content(&ui, base("stream", "strm", "text", "1000-1"));
    assert!(rows.is_empty());
    let sid = ui.ok("start_content_search", json!({"req":base("stream", "strm", "text", "payload")}));
    let mut collected = Vec::new();
    let mut scanned = 0;
    for seq in 1..=41 {
        let batch = ui.ok("read_content_batch", json!({"sessionId":sid, "seq":seq, "limit":10}));
        assert_eq!(batch["serverPrefilter"], false);
        assert_eq!(batch["exhausted"], seq == 41);
        assert_eq!(batch["rows"].as_array().unwrap().len(), if seq == 41 {5} else {10});
        scanned += batch["scanned"].as_u64().unwrap();
        collected.extend(batch["rows"].as_array().unwrap().iter().map(|r| r["id"].as_str().unwrap().to_owned()));
    }
    assert_eq!(scanned, 405);
    assert_eq!(collected, ids);
    ui.ok("stop_content_search", json!({"sessionId":sid}));
    // 同一毫秒的 405 条消息，正向搜索和无关键词翻页都必须保留完整序号。
    let mut forward = base("stream", "strm", "text", "payload");
    forward["ascending"] = json!(true);
    let (rows, _, _) = collect_content(&ui, forward);
    assert_eq!(rows.len(), 405);
    assert!(rows.iter().zip(ids.iter().rev()).all(|(r, id)| r["id"].as_str() == Some(*id)));
    let window = |ascending: bool, after: Option<&str>| json!({
        "scope":ui.scope("s1", &epoch, 0), "keyB64":b64s("strm"), "minId":"1000-2",
        "maxId":"1000-402", "ascending":ascending, "afterId":after, "limit":500
    });
    for ascending in [false, true] {
        let mut page_ids: Vec<String> = Vec::new();
        for _ in 0..3 {
            let page = ui.ok("stream_range_page", window(ascending, page_ids.last().map(String::as_str)));
            let entries = page["entries"].as_array().unwrap();
            assert!(entries.len() <= 200);
            page_ids.extend(entries.iter().map(|r| r["id"].as_str().unwrap().to_owned()));
            assert_eq!(page["hasMore"], json!(page_ids.len() < 401));
        }
        if ascending { page_ids.reverse(); }
        assert_eq!(page_ids.len(), 401);
        assert!(page_ids.iter().map(String::as_str).eq(ids[2..403].iter().copied()));
    }
    assert!(ui.call("stream_range_page", window(true, Some("1000-0"))).is_err());
    let mut bad = base("stream","strm","text","payload");
    bad["minId"] = json!("1000-2");
    bad["maxId"] = json!("1000-1");
    assert!(ui.call("start_content_search", json!({"req":bad})).is_err());

    // S06：Array 稀疏索引按真实索引推进
    let (rows, batches, _) = collect_content(&ui, base("array", "arr", "text", "hit"));
    let idx: Vec<i64> = rows.iter().map(|r| r["index"].as_i64().unwrap()).collect();
    assert_eq!(idx, vec![0, 8, 1000], "ARGREP 命中稀疏索引: {:?}", rows);
    assert_eq!(batches[0]["serverPrefilter"], true);
    let vals: Vec<&str> = rows.iter().map(|r| r["value"].as_str().unwrap()).collect();
    assert_eq!(vals, vec!["hit-zero", "hit-eight", "hit-thousand"]);
    // Array 正则带安全前缀（scanPrefix="hit"）→ 服务端预筛候选
    let mut rx_req = base("array", "arr", "regex", "/^hit-/");
    rx_req["scanPrefix"] = json!("hit");
    let (rows, _, _) = collect_content(&ui, rx_req);
    let idx: Vec<i64> = rows.iter().map(|r| r["index"].as_i64().unwrap()).collect();
    assert_eq!(idx, vec![0, 8, 1000]);
    // Array 正则（无前缀）→ ARSCAN 按索引遍历，保留稀疏索引
    let (rows, batches, _) = collect_content(&ui, base("array", "arr", "regex", "/.+/"));
    let mut idx: Vec<i64> = rows.iter().map(|r| r["index"].as_i64().unwrap()).collect();
    idx.sort();
    assert_eq!(idx, vec![0, 8, 1000, 1001], "ARSCAN 遍历保留稀疏索引: {:?}", rows);
    assert_eq!(batches[0]["serverPrefilter"], false);

    // S08：超大单行不静默截断判未命中，显式计入 unchecked
    let (rows, batches, _) = collect_content(&ui, base("list", "huge", "text", "small-hit"));
    let big_flag: u64 = batches.iter().map(|b| b["unchecked"].as_u64().unwrap_or(0)).sum();
    assert_eq!(big_flag, 1, "超大单行应显式记为未完整检查: {:?}", batches);
    assert!(rows.iter().any(|r| r["value"] == "small-hit"), "其余行仍正常返回");
    assert!(rows.iter().all(|r| r["value"].as_str() != Some(&"Z".repeat(600_000))), "超大行未被静默截断返回");

    // 空查询被拒绝；未知类型被拒绝
    let mut empty = base("list", "lst", "text", "   ");
    empty["query"] = json!("   ");
    assert!(ui.call("start_content_search", json!({ "req": empty })).is_err());
    assert!(ui.call("start_content_search", json!({ "req": base("weird", "lst", "text", "x") })).is_err());
}

// ─── 概览 / 慢日志 / 只读后端复核 / 旧版兼容上下文 ───────────────────────────

#[test]
fn overview_slowlog_readonly_and_legacy_context() {
    let Some(url) = test_url() else { return };
    let _g = lock();
    flushall(&url);
    seed(
        &url,
        0,
        &[
            c(&["SET", "ro:key", "v"]),
            c(&["CONFIG", "SET", "slowlog-log-slower-than", "0"]),
            c(&["SLOWLOG", "RESET"]),
            c(&["SET", "slow:secret", "topsecret"]),
        ],
    );
    let ui = new_ui();
    // 只读连接
    ui.ok("connect_redis", json!({ "id": "ro", "name": "ro", "url": url, "options": { "readOnly": true } }));
    let e = ui.epoch("ro");
    let sc = ui.scope("ro", &e, 0);
    let write = ui.call("set_key_value_scoped", json!({ "scope": sc, "keyB64": b64(b"ro:key"), "value": "changed" }));
    assert!(write.is_err(), "只读连接的作用域写操作必须由后端拒绝");
    assert!(write.as_ref().unwrap_err().contains("read-only") || write.as_ref().unwrap_err().contains("只读"));
    let del = ui.call("delete_keys_scoped", json!({ "scope": sc, "keysB64": [b64(b"ro:key")] }));
    assert!(del.is_err());
    assert!(ui.call("execute_command_scoped", json!({ "scope": sc, "command": "SET ro:key x" })).is_err());
    assert!(ui.call("execute_command_scoped", json!({ "scope": sc, "command": "SELECT 1" })).is_err(), "终端不允许切换连接目标");
    let out = ui.ok("execute_command_scoped", json!({ "scope": sc, "command": "GET ro:key" }));
    assert_eq!(out, "\"v\"");
    // 实例概览
    let ov = ui.ok("get_instance_overview", json!({ "scope": sc }));
    assert!(ov["version"].as_str().unwrap().starts_with("8."), "{}", ov);
    assert_eq!(ov["mode"], "standalone");
    assert!(ov["usedMemory"].as_i64().unwrap() > 0);
    assert_eq!(ov["nodes"], 1);
    // 慢日志：默认隐藏参数；显式请求才返回
    let sl = ui.ok("slowlog_get", json!({ "scope": sc, "count": 50, "includeArgs": false }));
    let sl = sl.as_array().unwrap();
    assert!(!sl.is_empty(), "已把 slowlog-log-slower-than 设为 0 并重置");
    assert!(sl[0]["args"].as_array().unwrap().is_empty(), "默认不得返回参数: {}", sl[0]);
    let sl2 = ui.ok("slowlog_get", json!({ "scope": sc, "count": 50, "includeArgs": true }));
    assert!(!sl2[0]["args"].as_array().unwrap().is_empty(), "显式请求后返回参数");
    // 恢复阈值
    seed(&url, 0, &[c(&["CONFIG", "SET", "slowlog-log-slower-than", "10000"])]);

    // 只读连接不能写入，但写连接可在指定 DB 操作；旧版上下文不改变作用域代次
    let e_rw = ui.connect_as("rw", &url, None, None);
    let sc2 = ui.scope("rw", &e_rw, 2);
    ui.ok("set_key_value_scoped", json!({ "scope": sc2, "keyB64": b64(b"rw:key"), "value": "v2", "ttl": 100 }));
    let d = ui.detail(&sc2, b"rw:key").unwrap();
    assert_eq!(d["value"]["data"], "v2");
    assert!(d["pttlMs"].as_str().unwrap().parse::<i64>().unwrap() > 0);
    ui.ok("rename_key_scoped", json!({ "scope": sc2, "oldKeyB64": b64(b"rw:key"), "newKey": "rw:key2" }));
    assert_eq!(ui.detail(&sc2, b"rw:key2").unwrap()["value"]["data"], "v2");
    assert!(ui.detail(&sc2, b"rw:key").is_err());
    ui.ok("delete_keys_scoped", json!({ "scope": sc2, "keysB64": [b64(b"rw:key2")] }));
    // 切旧版队列上下文（DB2）不影响作用域 tab 的代次与数据
    ui.ok("set_legacy_context", json!({ "id": "rw", "db": 2 }));
    assert_eq!(ui.epoch("rw"), e_rw, "旧版兼容上下文不应使作用域化标签代次失效");
    assert_eq!(ui.detail(&sc, b"ro:key").unwrap()["value"]["data"], "v");
}

#[test]
fn db07_estimate_and_fast_scan_without_type_ttl_or_value_permissions() {
    let Some(url) = test_url() else { return };
    let _g = lock();
    flushall(&url);
    seed(&url, 0, &[c(&["SET", "outside", "db0"])]);
    seed(&url, 7, &[
        c(&["SET", "only", "db7"]),
        c(&["ACL", "SETUSER", "measure", "reset", "on", ">local", "~*", "+ping", "+hello",
            "+auth", "+client", "+select", "+dbsize", "+scan", "+memory|usage", "+randomkey"]),
    ]);
    let ui = new_ui();
    let epoch = ui.connect_as("measure", &url, Some("measure"), Some("local"));
    let estimate = ui.ok("estimate_db_memory", json!({
        "scope": ui.scope("measure", &epoch, 7), "protected": true
    }));
    assert_eq!(estimate["samples"], 1);
    assert_eq!(estimate["total"], 1);
    assert!(estimate["bytes"].as_u64().unwrap() > 0);
    let rx = ui.progress_rx();
    let (job, done, snap) = scope_of(&ui, Some(&rx), "measure", &epoch,
        json!({"dbs":[7], "persistIndex":false, "commandsPerSecond":80000}));
    assert_eq!(done["state"], "completed");
    let row = &snap["dbs"][0];
    assert_eq!(row["bytes"], estimate["bytes"]);
    assert_eq!(row["topKeys"][0]["key"], "only");
    assert_eq!(row["indexAvailable"], false);
    ui.ok("release_analysis", json!({"jobId":job}));
}

/// 自行启动独立、空的回环 Redis，明确指定 REDISRUST_TEST_URL 后单独运行。
#[test]
#[ignore = "仅在一次性本地空库生成百万个测试键"]
fn million_key_browse() {
    let url = test_url().unwrap();
    let addr: std::net::SocketAddr = url.strip_prefix("redis://").unwrap().parse().unwrap();
    assert!(addr.ip().is_loopback());
    let _g = lock();
    let mut con = block_on(direct(&url, 0));
    assert_eq!(block_on(redis::cmd("DBSIZE").query_async::<u64>(&mut con)).unwrap(), 0);
    for group in 0..1000 {
        let mut p = redis::pipe();
        for i in 0..1000 {
            p.cmd("SET").arg(format!("group{group}:key{i}")).arg("x").arg("NX").ignore();
        }
        block_on(p.query_async::<()>(&mut con)).unwrap();
    }
    let ui = new_ui();
    let epoch = ui.connect_as("local", &url, None, None);
    let sc = ui.scope("local", &epoch, 0);
    let session = ui.ok("start_browse",json!({"scope":sc,"pattern":"*","exact":false}));
    let started=Instant::now();
    let mut calls=0;
    let mut args=json!({"scope":sc,"sessionId":session,"tree":true,"delimiter":":","folder":"","offset":0,"limit":48});
    loop {
        let p = ui.ok("append_browse",json!({"scope":sc,"sessionId":session,"count":4000}));
        calls+=1;
        let root=ui.ok("browse_window",args.clone());
        assert!(root["rows"].as_array().unwrap().len()<=48);
        if p["exhausted"]==true {
            assert_eq!(p["loaded"],1000000);
            assert_eq!(root["total"],1000);
            break;
        }
    }
    println!("SCAN + incremental tree: {calls} batches in {:?}",started.elapsed());
    args["folder"]=json!(b64s("group31:"));
    let started=Instant::now();
    let child=ui.ok("browse_window",args.clone());
    assert_eq!(child["count"],1000);
    assert_eq!(child["rows"][10]["displayName"],"group31:key10");
    println!("cold folder {:?}",started.elapsed());
    let started=Instant::now();
    for i in 0..100 {
        args["offset"]=json!(i*9);
        let page=ui.ok("browse_window",args.clone());
        assert_eq!(page["rows"].as_array().unwrap().len(),48);
    }
    println!("100 warm folder windows {:?}",started.elapsed());
    args["tree"]=json!(false);
    args["offset"]=json!(999952);
    let last=ui.ok("browse_window",args);
    assert_eq!(last["rows"].as_array().unwrap().len(),48);
    assert_eq!(last["total"],1000000);
    ui.ok("release_browse",json!({"scope":sc,"sessionId":session}));
}
