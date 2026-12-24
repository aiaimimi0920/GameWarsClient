//! 磁盘索引恢复、快照及 WAL。
use super::*;
use std::fs::OpenOptions;
use std::io::Write;

const WAL_COMPACT_THRESHOLD_OPS: u64 = 256;

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistedBlobMeta {
    size: u64,
    last_touch: u64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LoadedCacheIndex {
    quota_bytes: u64,
    clock: u64,
    blobs: HashMap<String, PersistedBlobMeta>,
}

struct SnapshotBlobs(Vec<(Arc<str>, PersistedBlobMeta)>);

impl Serialize for SnapshotBlobs {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_map(self.0.iter().map(|(k, v)| (k.as_ref(), v)))
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PersistedCacheIndexSnapshot {
    quota_bytes: u64,
    clock: u64,
    blobs: SnapshotBlobs,
}

impl DiskStorageManager {
    pub fn open(
        root_dir: impl AsRef<Path>,
        default_quota_bytes: u64,
    ) -> Result<Self, StorageError> {
        let root = root_dir.as_ref().to_path_buf();
        let blobs_root = root.join("blobs");
        let tmp_root = root.join("tmp");
        fs::create_dir_all(&blobs_root).map_err(|e| StorageError::Io(e.to_string()))?;
        fs::create_dir_all(root.join("saves")).map_err(|e| StorageError::Io(e.to_string()))?;
        fs::create_dir_all(root.join("save_conflicts"))
            .map_err(|e| StorageError::Io(e.to_string()))?;
        fs::create_dir_all(&tmp_root).map_err(|e| StorageError::Io(e.to_string()))?;

        // 启动时清理上次异常退出遗留的临时文件
        if let Ok(entries) = fs::read_dir(&tmp_root) {
            for e in entries.flatten() {
                let _ = fs::remove_file(e.path());
            }
        }

        let index_path = root.join("cache-index.json");
        let wal_path = root.join("cache-index.wal");
        let loaded: Option<LoadedCacheIndex> = fs::read(&index_path)
            .ok()
            .and_then(|raw| serde_json::from_slice(&raw).ok());

        let mut dirty = loaded.is_none();
        let quota = match loaded.as_ref().map(|i| i.quota_bytes) {
            Some(q) if q >= 65_536 => q,
            _ => {
                dirty = true;
                default_quota_bytes.max(65_536)
            }
        };

        let loaded_clock = loaded.as_ref().map(|i| i.clock).unwrap_or(0);
        let mut clock = loaded_clock;
        let mut pending: HashMap<String, PersistedBlobMeta> = HashMap::new();
        if let Some(idx) = loaded {
            pending.reserve(idx.blobs.len());
            for (sha, meta) in idx.blobs {
                if !is_hex64(&sha) || meta.size == 0 {
                    dirty = true;
                    continue;
                }
                pending.insert(sha, meta);
            }
        }
        // 回放追加式 WAL（单块提交 O(1) 落盘）；有 WAL 条目时启动后自动压实到 cache-index.json。
        if let Ok(wal_raw) = fs::read_to_string(&wal_path) {
            dirty = true;
            for line in wal_raw.lines() {
                let mut parts = line.split_ascii_whitespace();
                match parts.next() {
                    Some("P") => {
                        if let (Some(sha), Some(sz), Some(clk)) = (
                            parts.next(),
                            parts.next().and_then(|s| s.parse::<u64>().ok()),
                            parts.next().and_then(|s| s.parse::<u64>().ok()),
                        ) {
                            if is_hex64(sha) && sz > 0 {
                                clock = clock.max(clk);
                                pending.insert(
                                    sha.to_string(),
                                    PersistedBlobMeta {
                                        size: sz,
                                        last_touch: clk,
                                    },
                                );
                            }
                        }
                    }
                    Some("D") => {
                        if let Some(sha) = parts.next() {
                            if is_hex64(sha) {
                                pending.remove(sha);
                            }
                        }
                    }
                    _ => {}
                }
            }
        }

        let mut blobs: HashMap<Arc<str>, BlobEntry> = HashMap::with_capacity(pending.len());
        let mut lru_order: BTreeSet<(u64, Arc<str>)> = BTreeSet::new();
        let mut used_bytes = 0u64;

        // 单遍扫描 `blobs/<aa>/<sha256>`：同时核验有效块大小/类型并回收磁盘孤儿块。
        // DirEntry::file_type 与 DirEntry::metadata 均不追踪符号链接（Windows 复用 FindNextFileW 零额外 stat）。
        if let Ok(buckets) = fs::read_dir(&blobs_root) {
            for bucket in buckets.flatten() {
                let Ok(bucket_ft) = bucket.file_type() else {
                    continue;
                };
                if !bucket_ft.is_dir() || bucket_ft.is_symlink() {
                    continue;
                }
                let bucket_os = bucket.file_name();
                let bucket_str = bucket_os.to_str();
                let Ok(files) = fs::read_dir(bucket.path()) else {
                    continue;
                };
                for f in files.flatten() {
                    let name_os = f.file_name();
                    let expected = name_os.to_str().and_then(|name| {
                        let b = bucket_str?;
                        if b.len() == 2 && name.starts_with(b) {
                            pending.remove(name).map(|meta| (name, meta))
                        } else {
                            None
                        }
                    });
                    if let Some((name, meta)) = expected {
                        let valid = f
                            .file_type()
                            .ok()
                            .filter(|ft| ft.is_file() && !ft.is_symlink())
                            .and_then(|_| f.metadata().ok())
                            .is_some_and(|st| st.is_file() && st.len() == meta.size);
                        if valid {
                            used_bytes = used_bytes.saturating_add(meta.size);
                            clock = clock.max(meta.last_touch);
                            let key: Arc<str> = Arc::from(name);
                            lru_order.insert((meta.last_touch, Arc::clone(&key)));
                            blobs.insert(
                                Arc::clone(&key),
                                BlobEntry {
                                    key,
                                    size: meta.size,
                                    last_touch: meta.last_touch,
                                },
                            );
                        } else {
                            let _ = fs::remove_file(f.path());
                            dirty = true;
                        }
                    } else {
                        let _ = fs::remove_file(f.path());
                    }
                }
            }
        }

        if !pending.is_empty() || clock > loaded_clock {
            dirty = true;
        }

        let mgr = Self {
            root_dir: root,
            index: Mutex::new(BlobIndexState {
                quota_bytes: quota,
                used_bytes,
                reserved_bytes: 0,
                clock,
                blobs,
                lru_order,
                pinned_blobs: pins::ActivePins::default(),
                evicting_blobs: HashSet::new(),
                readers: Vec::new(),
                active_pin_publication: None,
            }),
            persist_mutex: Mutex::new(()),
            window_buffer: Mutex::new(Vec::new()),
            wal_ops: AtomicU64::new(0),
            tmp_seq: AtomicU64::new(1),
            #[cfg(test)]
            payload_bytes_read: AtomicU64::new(0),
            #[cfg(test)]
            payload_opens: AtomicU64::new(0),
        };
        if dirty {
            mgr.persist_index_snapshot()?;
        }
        Ok(mgr)
    }

    pub(super) fn persist_index_snapshot(&self) -> Result<(), StorageError> {
        let _writer_guard = self.persist_mutex.lock();
        self.persist_index_snapshot_locked()
    }

    fn persist_index_snapshot_locked(&self) -> Result<(), StorageError> {
        let snapshot = {
            let idx = self.index.lock();
            let mut blobs = Vec::with_capacity(idx.blobs.len());
            for (k, entry) in &idx.blobs {
                blobs.push((
                    Arc::clone(k),
                    PersistedBlobMeta {
                        size: entry.size,
                        last_touch: entry.last_touch,
                    },
                ));
            }
            PersistedCacheIndexSnapshot {
                quota_bytes: idx.quota_bytes,
                clock: idx.clock,
                blobs: SnapshotBlobs(blobs),
            }
        };
        let bytes = serde_json::to_vec(&snapshot).map_err(|e| StorageError::Io(e.to_string()))?;
        let tmp = self.next_unique_tmp_path("cache-index");
        fs::write(&tmp, bytes).map_err(|e| StorageError::Io(e.to_string()))?;
        fs::rename(&tmp, self.root_dir.join("cache-index.json"))
            .map_err(|e| StorageError::Io(e.to_string()))?;
        let _ = fs::remove_file(self.root_dir.join("cache-index.wal"));
        self.wal_ops.store(0, Ordering::Relaxed);
        Ok(())
    }

    /// O(1) 追加 WAL 日志，避免每次单块落盘触发 O(N) 整份 cache-index.json 序列化与原子重命名；
    /// 当累计操作数达到阈值后压实为快照并清理 WAL。
    pub(super) fn append_wal_commit(
        &self,
        put_sha: &str,
        put_size: u64,
        put_clock: u64,
        evicted: &[String],
    ) -> Result<(), StorageError> {
        let _writer_guard = self.persist_mutex.lock();
        let ops = self
            .wal_ops
            .fetch_add(1 + evicted.len() as u64, Ordering::Relaxed)
            + 1
            + evicted.len() as u64;
        if ops >= WAL_COMPACT_THRESHOLD_OPS || !self.root_dir.join("cache-index.json").is_file() {
            return self.persist_index_snapshot_locked();
        }
        let mut buf = String::with_capacity(96 + evicted.len() * 68);
        for sha in evicted {
            buf.push_str("D ");
            buf.push_str(sha);
            buf.push('\n');
        }
        use std::fmt::Write as _;
        let _ = writeln!(buf, "P {put_sha} {put_size} {put_clock}");
        let mut f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.root_dir.join("cache-index.wal"))
            .map_err(|e| StorageError::Io(e.to_string()))?;
        f.write_all(buf.as_bytes())
            .map_err(|e| StorageError::Io(e.to_string()))?;
        Ok(())
    }

    pub fn flush_index_snapshot(&self) -> Result<(), StorageError> {
        if self.wal_ops.load(Ordering::Relaxed) > 0
            || self.root_dir.join("cache-index.wal").is_file()
        {
            return self.persist_index_snapshot();
        }
        Ok(())
    }
}

impl Drop for DiskStorageManager {
    fn drop(&mut self) {
        let _ = self.flush_index_snapshot();
    }
}

#[cfg(test)]
mod wal_tests {
    use super::*;
    use sha2::{Digest, Sha256};

    #[test]
    fn wal_commit_is_durable_without_snapshot_flush_and_compacts_on_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let storage = DiskStorageManager::open(dir.path(), 4 * 1024 * 1024).unwrap();
        let payload = vec![7u8; 4096];
        let sha = hex::encode(Sha256::digest(&payload));
        storage.put_blob_verified(&sha, &payload, None).unwrap();
        // WAL 已记录，未达到压实阈值前不重写 cache-index.json
        assert!(dir.path().join("cache-index.wal").is_file());
        // 模拟进程突然崩溃（跳过 Drop 压实），验证重启可完整回放 WAL 恢复块
        std::mem::forget(storage);
        let recovered = DiskStorageManager::open(dir.path(), 4 * 1024 * 1024).unwrap();
        assert!(recovered.has_blob(&sha));
        assert_eq!(recovered.stats(0).blob_count, 1);
        assert!(!dir.path().join("cache-index.wal").is_file());
    }
}
