//! Keep one killable process per regex session. No Redis connection or webview in the child.
use super::{match_rows, SearchMode, SearchRow, ValueMatcher};
use std::io::{BufRead, Write};
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

pub fn run_match_worker() -> i32 {
    let stdin = std::io::stdin();
    let mut lines = stdin.lock().lines();
    let mut stdout = std::io::BufWriter::new(std::io::stdout().lock());
    let Some(Ok(header)) = lines.next() else {
        return 1;
    };
    let Ok((kind, query)) = serde_json::from_str::<(String, String)>(&header) else {
        return 1;
    };
    let matcher = ValueMatcher::build(SearchMode::Regex, &query);
    if matcher.error().is_some() {
        return 1;
    }
    for line in lines {
        let Ok(line) = line else { return 1 };
        let Ok(rows) = serde_json::from_str::<Vec<SearchRow>>(&line) else {
            return 1;
        };
        let hits = match_rows(&kind, &matcher, &rows);
        if serde_json::to_writer(&mut stdout, &hits).is_err()
            || stdout.write_all(b"\n").is_err()
            || stdout.flush().is_err()
        {
            return 1;
        }
    }
    0
}

pub(crate) struct Worker {
    _child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}

impl Worker {
    async fn start(exe: &Path, kind: &str, query: &str) -> Result<Self, String> {
        let mut cmd = Command::new(exe);
        cmd.arg("--match-worker")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000);
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("启动正则匹配进程失败：{e}"))?;
        let mut input = child.stdin.take().ok_or("匹配进程输入不可用")?;
        let output = BufReader::new(child.stdout.take().ok_or("匹配进程输出不可用")?);
        let header = serde_json::to_string(&(kind, query)).map_err(|e| e.to_string())? + "\n";
        input
            .write_all(header.as_bytes())
            .await
            .map_err(|e| e.to_string())?;
        Ok(Self {
            _child: child,
            input,
            output,
        })
    }

    async fn send(&mut self, payload: &[u8]) -> Result<Vec<usize>, String> {
        self.input
            .write_all(payload)
            .await
            .map_err(|e| e.to_string())?;
        let mut line = String::new();
        self.output
            .read_line(&mut line)
            .await
            .map_err(|e| e.to_string())?;
        serde_json::from_str(&line).map_err(|_| "正则匹配进程未返回有效结果".into())
    }
}

pub(crate) async fn regex_hits(
    worker: &mut Option<Worker>,
    exe: &Path,
    kind: &str,
    query: &str,
    rows: &[SearchRow],
) -> Result<Vec<usize>, String> {
    let mut payload = serde_json::to_vec(rows).map_err(|e| e.to_string())?;
    payload.push(b'\n');
    for _ in 0..2 {
        if worker.is_none() {
            *worker = Some(Worker::start(exe, kind, query).await?);
        }
        if let Ok(result) = tokio::time::timeout(
            Duration::from_secs(1),
            worker.as_mut().unwrap().send(&payload),
        )
        .await
        {
            return result;
        }
        *worker = None;
    }
    Err("正则匹配超时，已停止并保留已确认的命中".into())
}
