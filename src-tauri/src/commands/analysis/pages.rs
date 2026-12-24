//! 任务结束后数据不可变。每个 DB 首次读明细时创建紧凑索引，后续翻页只取对应行号。
use super::super::scope::{b64_decode, b64_encode};
use super::*;
use std::collections::VecDeque;

pub(super) struct DetailIndex {
    store: Arc<IndexStore>,
    cache: StdMutex<Option<Catalog>>,
}
struct Catalog {
    sizes: Vec<u64>,
    types: Vec<u8>,
    total: u64,
    by_key: Arc<Vec<u32>>,
    asc: Option<Arc<Vec<u32>>>,
    desc: Option<Arc<Vec<u32>>>,
    filters: VecDeque<((String, Option<u8>, u64), Selection)>,
}
#[derive(Clone)]
pub(super) struct Selection {
    pub ids: Arc<Vec<u32>>,
    bytes: u64,
}

fn storage_error(e: impl std::fmt::Display) -> String {
    format!("读取临时索引失败：{e}")
}

impl Catalog {
    fn build(store: &IndexStore) -> Result<Self, String> {
        let mut sizes = Vec::new();
        let mut types = Vec::new();
        let mut keys = Vec::new();
        match store {
            IndexStore::Memory(lock) => {
                let rows = lock.lock().map_err(|_| "明细锁异常")?;
                let len = u32::try_from(rows.len()).map_err(|_| "明细超出索引容量")?;
                keys.extend(0..len);
                keys.sort_unstable_by(|&a, &b| rows[a as usize].key.cmp(&rows[b as usize].key));
                sizes.extend(rows.iter().map(|r| r.bytes));
                types.extend(rows.iter().map(|r| r.ty));
            }
            IndexStore::Redb(db) => {
                let txn = db.begin_read().map_err(storage_error)?;
                match txn.open_table(TBL_ROWS) {
                    Err(redb::TableError::TableDoesNotExist(_)) => {}
                    Err(e) => return Err(storage_error(e)),
                    Ok(rows) => {
                        for item in rows.iter().map_err(storage_error)? {
                            let (id, raw) = item.map_err(storage_error)?;
                            let raw = raw.value();
                            if raw.len() < 26
                                || raw[8] as usize >= TYPES.len()
                                || id.value() as usize != sizes.len()
                            {
                                return Err("明细索引不完整".into());
                            }
                            sizes.push(u64::from_le_bytes(raw[..8].try_into().unwrap()));
                            types.push(raw[8]);
                        }
                        let names = txn.open_table(TBL_KEYS).map_err(storage_error)?;
                        for item in names.iter().map_err(storage_error)? {
                            let (_, id) = item.map_err(storage_error)?;
                            if id.value() as usize >= sizes.len() {
                                return Err("键名索引无效".into());
                            }
                            keys.push(id.value());
                        }
                        if keys.len() != sizes.len() {
                            return Err("键名索引不完整".into());
                        }
                    }
                };
            }
        }
        let total = sizes.iter().copied().fold(0u64, u64::saturating_add);
        Ok(Self {
            sizes,
            types,
            total,
            by_key: Arc::new(keys),
            asc: None,
            desc: None,
            filters: VecDeque::new(),
        })
    }
    fn select(&mut self, sort: &str, ty: Option<u8>, min: u64) -> Result<Selection, String> {
        let key = (sort.to_string(), ty, min);
        if let Some(pos) = self.filters.iter().position(|(k, _)| k == &key) {
            let pair = self.filters.remove(pos).unwrap();
            let hit = pair.1.clone();
            self.filters.push_front(pair);
            return Ok(hit);
        }
        // 稳定排序保留等内存记录按原始键字节升序排列。
        let order = match sort {
            "key_asc" => self.by_key.clone(),
            "mem_desc" | "mem_asc" => {
                let slot = if sort == "mem_desc" {
                    &mut self.desc
                } else {
                    &mut self.asc
                };
                slot.get_or_insert_with(|| {
                    let mut ids = (*self.by_key).clone();
                    ids.sort_by_key(|&id| {
                        let size = self.sizes[id as usize];
                        if sort == "mem_desc" {
                            !size
                        } else {
                            size
                        }
                    });
                    Arc::new(ids)
                })
                .clone()
            }
            _ => return Err("无效明细排序".into()),
        };
        if ty.is_none() && min == 0 {
            return Ok(Selection {
                ids: order,
                bytes: self.total,
            });
        }
        let mut ids = Vec::new();
        let mut bytes = 0u64;
        for &id in order.iter() {
            let i = id as usize;
            if self.sizes[i] >= min && ty.is_none_or(|t| t == self.types[i]) {
                ids.push(id);
                bytes = bytes.saturating_add(self.sizes[i]);
            }
        }
        let found = Selection {
            ids: Arc::new(ids),
            bytes,
        };
        self.filters.push_front((key, found.clone()));
        self.filters.truncate(4);
        Ok(found)
    }
}

impl DetailIndex {
    pub fn new(store: Arc<IndexStore>) -> Self {
        Self {
            store,
            cache: StdMutex::new(None),
        }
    }
    pub fn selection(&self, sort: &str, kind: &str, min: u64) -> Result<Selection, String> {
        let ty = match kind {
            "" | "all" => None,
            t => Some(TYPES.iter().position(|&s| s == t).ok_or("无效 Key 类型")? as u8),
        };
        let mut cache = self.cache.lock().map_err(|_| "分页索引锁异常")?;
        if cache.is_none() {
            *cache = Some(Catalog::build(&self.store)?)
        }
        cache.as_mut().unwrap().select(sort, ty, min)
    }
    pub fn visit(
        &self,
        ids: &[u32],
        mut f: impl FnMut(&RawRecord) -> Result<(), String>,
    ) -> Result<(), String> {
        if ids.is_empty() {
            return Ok(());
        }
        match self.store.as_ref() {
            IndexStore::Memory(lock) => {
                let rows = lock.lock().map_err(|_| "明细锁异常")?;
                for &id in ids {
                    f(&rows[id as usize])?
                }
            }
            IndexStore::Redb(db) => {
                let txn = db.begin_read().map_err(storage_error)?;
                let rows = txn.open_table(TBL_ROWS).map_err(storage_error)?;
                for &id in ids {
                    let row = rows.get(id).map_err(storage_error)?.ok_or("明细行缺失")?;
                    f(&decode_record(row.value())?)?;
                }
            }
        }
        Ok(())
    }
    pub fn page(
        &self,
        job: u64,
        db: i64,
        sort: &str,
        kind: &str,
        min: u64,
        size: usize,
        token: Option<&str>,
    ) -> Result<DetailPage, String> {
        let signature = format!("v1/{job}/{db}/{sort}/{kind}/{min}/");
        let invalid = "分页游标与当前任务或筛选条件不一致，请重新加载";
        let start = match token {
            None => 0,
            Some(t) => String::from_utf8(b64_decode(t)?)
                .map_err(|_| invalid)?
                .strip_prefix(&signature)
                .and_then(|n| n.parse::<usize>().ok())
                .ok_or(invalid)?,
        };
        let result = self.selection(sort, kind, min)?;
        let len = result.ids.len();
        if start > len {
            return Err(invalid.into());
        }
        let end = start.saturating_add(size).min(len);
        let mut rows = Vec::with_capacity(end - start);
        self.visit(&result.ids[start..end], |r| {
            rows.push(record_to_row(r));
            Ok(())
        })?;
        Ok(DetailPage {
            rows,
            total_bytes: result.bytes,
            total_matched: len as u64,
            next_token: (end < len).then(|| b64_encode(format!("{signature}{end}").as_bytes())),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture(n: u32) -> DetailIndex {
        let rows = (0..n)
            .rev()
            .map(|i| RawRecord {
                key: format!("k{i:08}").into_bytes(),
                bytes: ((i * 13) % 1000) as u64,
                ty: (i % 2) as u8,
                no_ttl: false,
                pttl_ms: 1000,
                logical: 2,
            })
            .collect();
        DetailIndex::new(Arc::new(IndexStore::Memory(StdMutex::new(rows))))
    }

    #[test]
    fn cached_filters_eviction_stable_cursor_and_totals() {
        let idx = fixture(5000);
        for sort in ["key_asc", "mem_asc", "mem_desc"] {
            let a = idx.selection(sort, "hash", 320).unwrap();
            let b = idx.selection(sort, "hash", 320).unwrap();
            assert!(Arc::ptr_eq(&a.ids, &b.ids));
            let first = idx.page(1, 0, sort, "hash", 320, 13, None).unwrap();
            let token = first.next_token.as_deref();
            assert!(idx.page(1, 1, sort, "hash", 320, 13, token).is_err());
            assert!(idx.page(2, 0, sort, "hash", 320, 13, token).is_err());
            for min in 1..7 {
                idx.selection(sort, "", min).unwrap();
            }
            let second = idx.page(1, 0, sort, "hash", 320, 6, token).unwrap();
            assert_eq!(second.total_bytes, first.total_bytes);
            assert_eq!(second.total_matched, first.total_matched);
            assert_eq!(
                second.rows[0].display_name,
                format!("k{:08}", 4999 - a.ids[13])
            );
            assert_eq!(idx.cache.lock().unwrap().as_ref().unwrap().filters.len(), 4);
        }
    }

    #[test]
    #[ignore = "手动运行 25 万条明细的冷、热分页计时"]
    fn benchmark_detail_pages() {
        let idx = fixture(250000);
        time_pages(&idx, "memory");
        let path = std::env::temp_dir().join(format!(
            "redisrust-pages-{}-{}.redb",
            std::process::id(),
            now_ms()
        ));
        let db = Arc::new(redb::Database::create(&path).unwrap());
        let txn = db.begin_write().unwrap();
        {
            let mut keys = txn.open_table(TBL_KEYS).unwrap();
            let mut rows = txn.open_table(TBL_ROWS).unwrap();
            let IndexStore::Memory(lock) = idx.store.as_ref() else {
                unreachable!()
            };
            for (id, record) in lock.lock().unwrap().iter().enumerate() {
                keys.insert(record.key.as_slice(), id as u32).unwrap();
                rows.insert(id as u32, encode_record(record).as_slice())
                    .unwrap();
            }
        }
        txn.commit().unwrap();
        drop(idx);
        time_pages(&DetailIndex::new(Arc::new(IndexStore::Redb(db))), "redb");
        std::fs::remove_file(path).unwrap();
    }

    fn time_pages(idx: &DetailIndex, backend: &str) {
        for sort in ["mem_desc", "mem_asc", "key_asc"] {
            let start = Instant::now();
            let mut page = idx.page(1, 0, sort, "hash", 100, 200, None).unwrap();
            let cold = start.elapsed();
            let start = Instant::now();
            for _ in 0..100 {
                assert!(page.next_token.is_some());
                page = idx
                    .page(1, 0, sort, "hash", 100, 200, page.next_token.as_deref())
                    .unwrap();
            }
            println!(
                "{backend} {sort}: first {cold:?}, next 100 pages {:?}",
                start.elapsed()
            );
        }
    }
}
