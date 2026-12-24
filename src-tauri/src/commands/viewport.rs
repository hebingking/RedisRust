//! 浏览会话只保存原始字节，按需生成当前窗口的可显示名称和 Base64 标识。
use super::browse::browse_raw;
use super::scope::{b64_decode, b64_encode, display_bytes, Scope};
use crate::redis_client::RedisState;
use serde::Serialize;
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{
    atomic::{AtomicU64, Ordering as AtomicOrdering},
    Arc, Mutex,
};
use tauri::State;
use tokio::sync::Mutex as AsyncMutex;

const BLOCK: usize = 512;
const MAX_LEVELS: usize = 12;
const MAX_WINDOW: usize = 192;

#[derive(Default)]
pub(crate) struct Registry {
    next: AtomicU64,
    sessions: AsyncMutex<HashMap<u64, Arc<Session>>>,
}

struct Session {
    scope: Scope,
    pattern: String,
    exact: bool,
    filter: Option<String>,
    // 网络等待只串行化同一会话的 SCAN，滚动可以继续访问已有行。
    cursor: AsyncMutex<String>,
    data: Mutex<Dataset>,
}

impl Registry {
    pub async fn invalidate(&self, connection: &str) {
        let mut sessions = self.sessions.lock().await;
        let ids: Vec<_> = sessions
            .iter()
            .filter(|(_, s)| s.scope.connection_id == connection)
            .map(|(&id, _)| id)
            .collect();
        for id in ids {
            let old = sessions.remove(&id);
            tauri::async_runtime::spawn_blocking(move || drop(old));
        }
    }
    async fn get(&self, id: u64, scope: &Scope) -> Result<Arc<Session>, String> {
        self.sessions
            .lock()
            .await
            .get(&id)
            .filter(|s| {
                s.scope.connection_id == scope.connection_id
                    && s.scope.db == scope.db
                    && s.scope.connection_epoch == scope.connection_epoch
            })
            .cloned()
            .ok_or_else(|| "浏览会话已结束或作用域不匹配，请刷新".into())
    }
}

#[derive(Default)]
struct Dataset {
    keys: Vec<Arc<[u8]>>,
    seen: HashSet<Arc<[u8]>>,
    levels: VecDeque<Level>,
    delimiter: Vec<u8>,
    scanned: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    loaded: usize,
    scanned: u64,
    exhausted: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Window {
    total: usize,
    count: usize,
    rows: Vec<Row>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Row {
    display_name: String,
    key_b64: Option<String>,
    folder: Option<String>,
    count: usize,
}

// 目录用代表键的字节区间表示。同名叶子独立存在，空段和非 UTF-8 段也能进入。
#[derive(Clone, Copy)]
struct Entry {
    id: u32,
    end: usize,
    count: usize,
}
impl Entry {
    fn row(self, keys: &[Arc<[u8]>], start: usize, delimiter: usize) -> Row {
        let key = &keys[self.id as usize];
        if self.count > 0 {
            Row {
                display_name: display_bytes(&key[start..self.end]),
                folder: Some(b64_encode(&key[..self.end + delimiter])),
                key_b64: None,
                count: self.count,
            }
        } else {
            Row {
                display_name: display_bytes(key),
                folder: None,
                key_b64: Some(b64_encode(key)),
                count: 0,
            }
        }
    }
}

fn natural(mut a: &[u8], mut b: &[u8]) -> Ordering {
    let (original_a, original_b) = (a, b);
    while let (Some(&x), Some(&y)) = (a.first(), b.first()) {
        if x.is_ascii_digit() && y.is_ascii_digit() {
            let na = a.iter().take_while(|c| c.is_ascii_digit()).count();
            let nb = b.iter().take_while(|c| c.is_ascii_digit()).count();
            let da = &a[a[..na].iter().take_while(|&&v| v == b'0').count()..na];
            let db = &b[b[..nb].iter().take_while(|&&v| v == b'0').count()..nb];
            let cmp = da.len().cmp(&db.len()).then_with(|| da.cmp(db));
            if cmp != Ordering::Equal {
                return cmp;
            }
            a = &a[na..];
            b = &b[nb..];
        } else if x != y {
            return x.cmp(&y);
        } else {
            a = &a[1..];
            b = &b[1..]
        }
    }
    a.len()
        .cmp(&b.len())
        .then_with(|| original_a.cmp(original_b))
}

// 分块有序索引，追加只移动一个小块。每个曾访问的层记录已消费的尾部位置。
#[derive(Default)]
struct Level {
    prefix: Vec<u8>,
    processed: usize,
    count: usize,
    total: usize,
    blocks: Vec<Vec<Entry>>,
    // 缓存常用目录的成员行号，限制高基数或超长前缀带来的额外开销。
    members: HashMap<Vec<u8>, Vec<u32>>,
}
impl Level {
    fn update(&mut self, keys: &[Arc<[u8]>], delimiter: &[u8], parent: Option<(&[u32], usize)>) {
        if self.processed == keys.len() {
            return;
        }
        // 父层可能尚未消费最近几批，先读已索引成员，再补齐未处理的尾部。
        let (members, covered) = parent.unwrap_or((&[], 0));
        let first = members.partition_point(|&id| (id as usize) < self.processed);
        let pending = members[first..]
            .iter()
            .map(|&id| id as usize)
            .chain(self.processed.max(covered)..keys.len());
        let start = self.prefix.len();
        for id in pending {
            let Some(suffix) = keys[id].strip_prefix(self.prefix.as_slice()) else {
                continue;
            };
            self.count += 1;
            let split = if delimiter.is_empty() {
                None
            } else {
                suffix.windows(delimiter.len()).position(|s| s == delimiter)
            };
            let end = start + split.unwrap_or(suffix.len());
            let folder = split.is_some();
            if folder && end + delimiter.len() <= 256 {
                let path = &keys[id][..end + delimiter.len()];
                if let Some(ids) = self.members.get_mut(path) {
                    ids.push(id as u32);
                    continue;
                }
                if self.members.len() < 16384 {
                    self.members.insert(path.to_vec(), vec![id as u32]);
                }
            }
            let cmp = |entry: &Entry| {
                folder.cmp(&(entry.count > 0)).then_with(|| {
                    natural(
                        &keys[entry.id as usize][start..entry.end],
                        &keys[id][start..end],
                    )
                })
            };
            if self.blocks.is_empty() {
                self.blocks.push(vec![]);
            }
            let ix = self
                .blocks
                .partition_point(|b| b.last().is_some_and(|e| cmp(e) == Ordering::Less))
                .min(self.blocks.len() - 1);
            let block = &mut self.blocks[ix];
            match block.binary_search_by(cmp) {
                Ok(i) => block[i].count += 1,
                Err(i) => {
                    block.insert(
                        i,
                        Entry {
                            id: id as u32,
                            end,
                            count: usize::from(folder),
                        },
                    );
                    self.total += 1;
                    if block.len() > 2 * BLOCK {
                        let right = block.split_off(BLOCK);
                        self.blocks.insert(ix + 1, right);
                    }
                }
            }
        }
        self.processed = keys.len();
    }

    fn window(
        &self,
        keys: &[Arc<[u8]>],
        delimiter: usize,
        mut offset: usize,
        limit: usize,
    ) -> Window {
        let mut rows = Vec::with_capacity(limit);
        for block in &self.blocks {
            if offset >= block.len() {
                offset -= block.len();
                continue;
            }
            rows.extend(block[offset..].iter().take(limit - rows.len()).map(|e| {
                let mut row = e.row(keys, self.prefix.len(), delimiter);
                if e.count > 0 {
                    let path = &keys[e.id as usize][..e.end + delimiter];
                    if let Some(ids) = self.members.get(path) {
                        row.count = ids.len();
                    }
                }
                row
            }));
            if rows.len() == limit {
                break;
            }
            offset = 0;
        }
        Window {
            total: self.total,
            count: self.count,
            rows,
        }
    }
}

impl Dataset {
    fn append(&mut self, entries: impl IntoIterator<Item = Vec<u8>>) {
        for raw in entries {
            let key: Arc<[u8]> = raw.into();
            if self.seen.insert(key.clone()) {
                self.keys.push(key)
            }
        }
    }
    fn window(
        &mut self,
        tree: bool,
        delimiter: &[u8],
        prefix: Vec<u8>,
        offset: usize,
        limit: usize,
    ) -> Window {
        let limit = limit.clamp(1, MAX_WINDOW);
        if !tree {
            let total = self.keys.len();
            let rows = self
                .keys
                .iter()
                .enumerate()
                .skip(offset)
                .take(limit)
                .map(|(id, k)| {
                    Entry {
                        id: id as u32,
                        end: k.len(),
                        count: 0,
                    }
                    .row(&self.keys, 0, 0)
                })
                .collect();
            return Window {
                total,
                count: total,
                rows,
            };
        }
        if self.delimiter != delimiter {
            self.levels.clear();
            self.delimiter = delimiter.to_vec()
        }
        let mut level = self
            .levels
            .iter()
            .position(|l| l.prefix == prefix)
            .and_then(|i| self.levels.remove(i))
            .unwrap_or_else(|| Level {
                prefix,
                ..Default::default()
            });
        let parent = self.levels.iter().find_map(|p| {
            p.members
                .get(&level.prefix)
                .map(|ids| (ids.as_slice(), p.processed))
        });
        level.update(&self.keys, delimiter, parent);
        let page = level.window(&self.keys, delimiter.len(), offset, limit);
        self.levels.push_front(level);
        self.levels.truncate(MAX_LEVELS);
        page
    }
}

#[tauri::command]
pub async fn start_browse(
    state: State<'_, RedisState>,
    scope: Scope,
    pattern: String,
    exact: bool,
    key_type: Option<String>,
) -> Result<u64, String> {
    scope.resolve(&state).await?;
    let connections = state.connections.lock().await;
    if !connections
        .get(&scope.connection_id)
        .is_some_and(|c| c.epoch == scope.connection_epoch)
    {
        return Err("连接代次已变化".into());
    }
    let id = state.browse.next.fetch_add(1, AtomicOrdering::Relaxed) + 1;
    state.browse.sessions.lock().await.insert(
        id,
        Arc::new(Session {
            scope,
            pattern,
            exact,
            filter: key_type,
            cursor: AsyncMutex::new("0".into()),
            data: Default::default(),
        }),
    );
    Ok(id)
}

#[tauri::command]
pub async fn append_browse(
    state: State<'_, RedisState>,
    scope: Scope,
    session_id: u64,
    count: u64,
) -> Result<Progress, String> {
    let session = state.browse.get(session_id, &scope).await?;
    let mut cursor = session
        .cursor
        .try_lock()
        .map_err(|_| "该浏览会话正在加载")?;
    let ctx = scope.resolve(&state).await?;
    if cursor.is_empty() {
        return Err("游标已结束".into());
    }
    let page = browse_raw(
        &ctx,
        Some(session.pattern.clone()),
        Some(session.exact),
        Some(cursor.clone()),
        Some(count),
        session.filter.clone(),
        false,
    )
    .await?;
    let current = state.browse.get(session_id, &scope).await?;
    let next = if page.exhausted {
        String::new()
    } else {
        page.cursor
    };
    let progress = tauri::async_runtime::spawn_blocking(move || {
        let mut data = current.data.lock().map_err(|_| "浏览索引锁异常")?;
        if data.keys.len().saturating_add(page.keys.len()) > u32::MAX as usize {
            return Err("浏览行数超过限制，请缩小搜索范围");
        }
        data.append(page.keys.into_iter().map(|(k, _)| k));
        data.scanned += page.scanned;
        // 游标结束后再无追加，不继续持有去重集合。
        if page.exhausted {
            data.seen = HashSet::new();
        }
        Ok(Progress {
            loaded: data.keys.len(),
            scanned: data.scanned,
            exhausted: page.exhausted,
        })
    })
    .await
    .map_err(|e| e.to_string())??;
    *cursor = next;
    Ok(progress)
}

#[tauri::command]
pub async fn browse_window(
    state: State<'_, RedisState>,
    scope: Scope,
    session_id: u64,
    tree: bool,
    delimiter: String,
    folder: String,
    offset: usize,
    limit: usize,
) -> Result<Window, String> {
    let session = state.browse.get(session_id, &scope).await?;
    let prefix = b64_decode(&folder)?;
    let page = tauri::async_runtime::spawn_blocking(move || {
        let mut data = session.data.lock().map_err(|_| "浏览索引锁异常")?;
        Ok::<_, String>(data.window(tree, delimiter.as_bytes(), prefix, offset, limit))
    })
    .await
    .map_err(|e| e.to_string())??;
    state.browse.get(session_id, &scope).await?;
    Ok(page)
}

#[tauri::command]
pub async fn release_browse(
    state: State<'_, RedisState>,
    scope: Scope,
    session_id: u64,
) -> Result<(), String> {
    state.browse.get(session_id, &scope).await?;
    let old = state.browse.sessions.lock().await.remove(&session_id);
    tauri::async_runtime::spawn_blocking(move || drop(old));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_only_process_new_keys_and_preserve_raw_prefixes() {
        let mut data = Dataset::default();
        data.append([
            b"a".to_vec(),
            b"a::10".to_vec(),
            b"a::2".to_vec(),
            b"a::2".to_vec(),
            b"\xff:bad".to_vec(),
        ]);
        let root = data.window(true, b":", vec![], 0, 1000);
        assert_eq!((root.total, root.count), (3, 4));
        assert_eq!(root.rows[0].count, 2);
        assert_eq!(root.rows[1].folder, Some(b64_encode(b"\xff:")));
        assert_eq!(root.rows[2].key_b64, Some(b64_encode(b"a")));
        let dir = data.window(true, b":", b"a:".to_vec(), 0, 100);
        assert_eq!(dir.rows[0].folder, Some(b64_encode(b"a::")));
        data.append([b"a::1".to_vec(), b"a::2".to_vec()]);
        assert_eq!(data.levels[0].processed, 4);
        let dir = data.window(true, b":", b"a:".to_vec(), 0, 100);
        assert_eq!(dir.rows[0].count, 3);
        let leaf = data.window(true, b":", b"a::".to_vec(), 1, 2);
        assert_eq!(leaf.rows[0].display_name, "a::2");
        assert_eq!(leaf.rows[1].display_name, "a::10");
        assert_eq!(data.window(true, b"::", vec![], 0, 100).total, 3);
        assert_eq!(data.levels.len(), 1);
    }

    #[test]
    fn block_boundaries_and_window_limit() {
        let mut data = Dataset::default();
        data.append((0..10_000).rev().map(|i| format!("k{i}").into_bytes()));
        for offset in [0, 510, 1023, 4096, 9998, 10000] {
            let result = data.window(true, b":", vec![], offset, usize::MAX);
            assert_eq!(result.rows.len(), MAX_WINDOW.min(10000 - offset));
            for (i, row) in result.rows.iter().enumerate() {
                assert_eq!(row.display_name, format!("k{}", offset + i))
            }
        }
    }
}
