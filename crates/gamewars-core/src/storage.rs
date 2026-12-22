//! 磁盘持久化内容寻址 LRU 游戏块缓存仓（`<data_dir>/blobs/<aa>/<sha256>`）：
//! - 元数据短锁（`Mutex<BlobIndexState>`）+ 锁外磁盘流式 I/O，消除全局锁竞争；
//! - 维护 `(last_touch, Arc<str>)` 有序索引与 `HashMap` O(1) 查表，将驱逐规划降至 O(K log N)；
//! - 启动时单遍目录扫描对账，无脏变更时跳过 `cache-index.json` 写盘；
//! - 两阶段驱逐规划、孤儿块对账清扫、唯一原子临时文件（`{sha}.{pid}.{seq}.tmp`）；
//! - 磁盘短读/截断自动失效，活跃局代际锁定（包括游玩中新回源写入的块）。

use crate::manifest::is_hex64;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{BufWriter, ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use thiserror::Error;

const WAL_COMPACT_THRESHOLD_OPS: u64 = 256;

pub const MOBILE_DEFAULT_CACHE_QUOTA_BYTES: u64 = 4 * 1024 * 1024 * 1024; // 4 GiB
pub const DESKTOP_DEFAULT_CACHE_QUOTA_BYTES: u64 = 20 * 1024 * 1024 * 1024; // 20 GiB

pub use crate::saves::{SaveSlotRecord, SaveSyncState, MAX_SAVE_SLOT_BYTES};

/// 摘要始终绑定到同一份不可变载荷，回源核验与落盘共用一次 SHA-256。
pub(crate) struct HashedBlob<'a> {
    bytes: &'a [u8],
    sha: String,
}

impl<'a> HashedBlob<'a> {
    pub(crate) fn new(bytes: &'a [u8]) -> Self {
        Self {
            bytes,
            sha: hex::encode(Sha256::digest(bytes)),
        }
    }

    pub(crate) fn sha(&self) -> &str {
        &self.sha
    }
}

/// 一次索引锁查出的已索引块句柄：避免热路径在 `blob_size` 与 `read_blob_slice` 间重复加锁。
pub struct IndexedBlob<'a> {
    storage: &'a DiskStorageManager,
    sha: &'a str,
    size: u64,
}

impl<'a> IndexedBlob<'a> {
    pub fn size(&self) -> u64 {
        self.size
    }

    pub fn read(
        &self,
        range: Option<(u64, u64)>,
        head_only: bool,
    ) -> Result<Option<(Vec<u8>, u64)>, StorageError> {
        self.storage
            .read_indexed_blob_slice(self.sha, self.size, range, head_only)
    }
}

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

#[derive(Debug, Clone)]
struct BlobEntry {
    key: Arc<str>,
    size: u64,
    last_touch: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CacheStats {
    pub quota_bytes: u64,
    pub used_bytes: u64,
    pub blob_count: usize,
    pub pinned_blob_count: usize,
    pub permanent_save_count: usize,
}

#[derive(Debug, Error)]
pub enum StorageError {
    #[error("单块大小 {size} 超过缓存总配额 {quota}")]
    BlobExceedsQuota { size: u64, quota: u64 },
    #[error("可回收空间不足（需要 {needed} bytes，未锁定剩余 {available} bytes）")]
    InsufficientUnpinnedSpace { needed: u64, available: u64 },
    #[error("块 SHA-256 校验失败（期望 {expected}，实际 {actual}）")]
    ChecksumMismatch { expected: String, actual: String },
    #[error("非法标识或存档槽名称: {0}")]
    InvalidIdentifier(String),
    #[error("存档载荷大小越界: {0} bytes")]
    SavePayloadTooLarge(usize),
    #[error("存档 CAS 版本冲突（期望 revision {expected}，当前 {actual}）")]
    SaveRevisionConflict { expected: u64, actual: u64 },
    #[error("无效的字节 Range 请求（资源总长 {total_size} bytes）")]
    RangeNotSatisfiable { total_size: u64 },
    #[error("磁盘 I/O 失败: {0}")]
    Io(String),
}

#[derive(Debug)]
struct BlobIndexState {
    quota_bytes: u64,
    used_bytes: u64,
    reserved_bytes: u64,
    clock: u64,
    blobs: HashMap<Arc<str>, BlobEntry>,
    lru_order: BTreeSet<(u64, Arc<str>)>,
    pinned_blobs: HashSet<Arc<str>>,
    evicting_blobs: HashSet<Arc<str>>,
    active_pin_publication: Option<String>,
}

impl BlobIndexState {
    fn touch_blob(&mut self, sha256: &str) {
        if self.pinned_blobs.contains(sha256) {
            return;
        }
        let clock = self.clock;
        let Some(entry) = self.blobs.get_mut(sha256) else {
            return;
        };
        if entry.last_touch >= clock && clock > 0 {
            return;
        }
        let old_touch = entry.last_touch;
        let next_touch = clock + 1;
        self.clock = next_touch;
        entry.last_touch = next_touch;
        let key = Arc::clone(&entry.key);
        self.lru_order.remove(&(old_touch, Arc::clone(&key)));
        self.lru_order.insert((next_touch, key));
    }

    fn insert_or_replace_blob(&mut self, sha256: &str, size: u64) -> u64 {
        self.clock += 1;
        let clk = self.clock;
        if let Some(existing) = self.blobs.get_mut(sha256) {
            let old_touch = existing.last_touch;
            let old_size = existing.size;
            let key = Arc::clone(&existing.key);
            existing.size = size;
            existing.last_touch = clk;
            self.used_bytes = self
                .used_bytes
                .saturating_sub(old_size)
                .saturating_add(size);
            self.lru_order.remove(&(old_touch, Arc::clone(&key)));
            self.lru_order.insert((clk, key));
            return clk;
        }
        let key: Arc<str> = Arc::from(sha256);
        self.lru_order.insert((clk, Arc::clone(&key)));
        self.blobs.insert(
            Arc::clone(&key),
            BlobEntry {
                key,
                size,
                last_touch: clk,
            },
        );
        self.used_bytes = self.used_bytes.saturating_add(size);
        clk
    }

    fn remove_blob(&mut self, sha256: &str) -> Option<BlobEntry> {
        let removed = self.blobs.remove(sha256)?;
        self.lru_order
            .remove(&(removed.last_touch, Arc::clone(&removed.key)));
        self.used_bytes = self.used_bytes.saturating_sub(removed.size);
        Some(removed)
    }
}

#[derive(Debug)]
pub struct DiskStorageManager {
    root_dir: PathBuf,
    index: Mutex<BlobIndexState>,
    persist_mutex: Mutex<()>,
    wal_ops: AtomicU64,
    tmp_seq: AtomicU64,
    #[cfg(test)]
    pub(crate) payload_bytes_read: AtomicU64,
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
                pinned_blobs: HashSet::new(),
                evicting_blobs: HashSet::new(),
                active_pin_publication: None,
            }),
            persist_mutex: Mutex::new(()),
            wal_ops: AtomicU64::new(0),
            tmp_seq: AtomicU64::new(1),
            #[cfg(test)]
            payload_bytes_read: AtomicU64::new(0),
        };
        if dirty {
            mgr.persist_index_snapshot()?;
        }
        Ok(mgr)
    }

    pub fn root_dir(&self) -> &Path {
        &self.root_dir
    }

    pub fn next_unique_tmp_path(&self, prefix: &str) -> PathBuf {
        let seq = self.tmp_seq.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        self.root_dir
            .join("tmp")
            .join(format!("{prefix}.{pid}.{seq}.tmp"))
    }

    fn blob_path_in(root: &Path, sha256: &str) -> PathBuf {
        root.join("blobs").join(&sha256[0..2]).join(sha256)
    }

    pub fn blob_path(&self, sha256: &str) -> PathBuf {
        Self::blob_path_in(&self.root_dir, sha256)
    }

    fn persist_index_snapshot(&self) -> Result<(), StorageError> {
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
    fn append_wal_commit(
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

    pub fn set_quota_bytes(&self, next_quota: u64) -> Result<Vec<String>, StorageError> {
        let clamped = next_quota.max(1024 * 1024);
        let prev_quota = {
            let mut idx = self.index.lock();
            let old = idx.quota_bytes;
            idx.quota_bytes = clamped;
            old
        };
        match self.reserve_and_evict_until_fits(0) {
            Ok(evicted) => {
                if let Err(err) = self.persist_index_snapshot() {
                    self.index.lock().quota_bytes = prev_quota;
                    return Err(err);
                }
                Ok(evicted)
            }
            Err(err) => {
                self.index.lock().quota_bytes = prev_quota;
                Err(err)
            }
        }
    }

    pub fn set_active_play_pins<I, S>(&self, publication_id: String, hashes: I)
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let mut idx = self.index.lock();
        idx.active_pin_publication = Some(publication_id);
        idx.pinned_blobs.clear();
        for hash in hashes {
            idx.pinned_blobs.insert(Arc::<str>::from(hash.into()));
        }
    }

    pub fn pin_blob_if_active_publication(&self, publication_id: &str, sha256: &str) {
        let mut idx = self.index.lock();
        if idx.active_pin_publication.as_deref() == Some(publication_id) {
            idx.pinned_blobs.insert(Arc::from(sha256));
        }
    }

    pub fn clear_pins(&self) {
        let mut idx = self.index.lock();
        idx.active_pin_publication = None;
        let previously_pinned: Vec<Arc<str>> = idx.pinned_blobs.drain().collect();
        for sha in previously_pinned {
            idx.touch_blob(&sha);
        }
    }

    pub fn has_blob(&self, sha256: &str) -> bool {
        if !is_hex64(sha256) {
            return false;
        }
        let expected_size = {
            let idx = self.index.lock();
            idx.blobs.get(sha256).map(|m| m.size)
        };
        let Some(size) = expected_size else {
            return false;
        };
        fs::symlink_metadata(self.blob_path(sha256))
            .map(|m| m.is_file() && m.len() == size)
            .unwrap_or(false)
    }

    pub fn blob_size(&self, sha256: &str) -> Option<u64> {
        if !is_hex64(sha256) {
            return None;
        }
        self.index.lock().blobs.get(sha256).map(|m| m.size)
    }

    pub fn indexed_blob<'a>(&'a self, sha256: &'a str) -> Option<IndexedBlob<'a>> {
        let size = self.blob_size(sha256)?;
        Some(IndexedBlob {
            storage: self,
            sha: sha256,
            size,
        })
    }

    /// 锁内原子预留配额并按 `(last_touch, sha256)` 顺序标记待驱逐冷块（绝不误删刚被切局锁定的块），锁外执行文件删除。
    fn reserve_and_evict_until_fits(
        &self,
        incoming_size: u64,
    ) -> Result<Vec<String>, StorageError> {
        let mut evicted = Vec::new();
        loop {
            let planned_victims: Vec<Arc<str>> = {
                let mut idx = self.index.lock();
                if incoming_size > idx.quota_bytes {
                    return Err(StorageError::BlobExceedsQuota {
                        size: incoming_size,
                        quota: idx.quota_bytes,
                    });
                }
                let committed_plus_reserved = idx
                    .used_bytes
                    .saturating_add(idx.reserved_bytes)
                    .saturating_add(incoming_size);
                if committed_plus_reserved <= idx.quota_bytes {
                    idx.reserved_bytes = idx.reserved_bytes.saturating_add(incoming_size);
                    return Ok(evicted);
                }
                let target_free = committed_plus_reserved.saturating_sub(idx.quota_bytes);
                let mut acc = 0u64;
                let mut chosen: Vec<Arc<str>> = Vec::new();
                for (_, key) in &idx.lru_order {
                    if idx.pinned_blobs.contains(key) || idx.evicting_blobs.contains(key) {
                        continue;
                    }
                    if let Some(meta) = idx.blobs.get(key) {
                        chosen.push(Arc::clone(key));
                        acc = acc.saturating_add(meta.size);
                        if acc >= target_free {
                            break;
                        }
                    }
                }
                if acc < target_free {
                    let unpinned_total: u64 = idx
                        .blobs
                        .iter()
                        .filter(|(sha, _)| !idx.pinned_blobs.contains(*sha))
                        .map(|(_, m)| m.size)
                        .sum();
                    let free_headroom = idx
                        .quota_bytes
                        .saturating_sub(idx.used_bytes.saturating_add(idx.reserved_bytes));
                    return Err(StorageError::InsufficientUnpinnedSpace {
                        needed: incoming_size,
                        available: free_headroom.saturating_add(unpinned_total),
                    });
                }
                for key in &chosen {
                    idx.evicting_blobs.insert(Arc::clone(key));
                }
                chosen
            };

            struct EvictionMarksCleanup<'a> {
                storage: &'a DiskStorageManager,
                marks: Vec<Arc<str>>,
            }
            impl Drop for EvictionMarksCleanup<'_> {
                fn drop(&mut self) {
                    if !self.marks.is_empty() {
                        let mut idx = self.storage.index.lock();
                        for sha in &self.marks {
                            idx.evicting_blobs.remove(sha);
                        }
                    }
                }
            }
            let _cleanup_guard = EvictionMarksCleanup {
                storage: self,
                marks: planned_victims.clone(),
            };

            for sha in planned_victims {
                let still_evictable = {
                    let mut idx = self.index.lock();
                    if idx.pinned_blobs.contains(&sha) {
                        idx.evicting_blobs.remove(&sha);
                        false
                    } else {
                        true
                    }
                };
                if !still_evictable {
                    continue;
                }
                let path = self.blob_path(&sha);
                let remove_res = fs::remove_file(&path);
                let mut idx = self.index.lock();
                idx.evicting_blobs.remove(&sha);
                match remove_res {
                    Ok(()) => {
                        if idx.remove_blob(&sha).is_some() {
                            evicted.push(sha.to_string());
                        }
                    }
                    Err(e) if e.kind() == ErrorKind::NotFound => {
                        if idx.remove_blob(&sha).is_some() {
                            evicted.push(sha.to_string());
                        }
                    }
                    Err(e) => return Err(StorageError::Io(e.to_string())),
                }
            }
        }
    }

    fn release_reservation(&self, reserved: u64) {
        if reserved > 0 {
            let mut idx = self.index.lock();
            idx.reserved_bytes = idx.reserved_bytes.saturating_sub(reserved);
        }
    }

    /// 锁外校验 SHA-256 与落盘，元数据仅在短锁内原子提交。
    pub fn put_blob_verified(
        &self,
        expected_sha256: &str,
        bytes: &[u8],
        pin_for_publication: Option<&str>,
    ) -> Result<Vec<String>, StorageError> {
        if !is_hex64(expected_sha256) || bytes.is_empty() {
            return Err(StorageError::InvalidIdentifier(expected_sha256.to_string()));
        }
        let blob = HashedBlob::new(bytes);
        if blob.sha != expected_sha256 {
            return Err(StorageError::ChecksumMismatch {
                expected: expected_sha256.to_string(),
                actual: blob.sha,
            });
        }
        self.put_hashed_blob(&blob, pin_for_publication)
    }

    pub(crate) fn put_hashed_blob(
        &self,
        blob: &HashedBlob<'_>,
        pin_for_publication: Option<&str>,
    ) -> Result<Vec<String>, StorageError> {
        self.put_hashed_blob_inner(blob, pin_for_publication, true)
    }

    /// 将已流式写入同分区 `tmp/` 且已校验 SHA-256 与长度的临时文件原子迁入内容寻址仓（全程零整块内存驻留）。
    pub fn commit_verified_tmp_file(
        &self,
        tmp_path: &Path,
        verified_sha256: &str,
        total_size: u64,
        pin_for_publication: Option<&str>,
    ) -> Result<Vec<String>, StorageError> {
        self.commit_verified_tmp_file_inner(
            tmp_path,
            verified_sha256,
            total_size,
            pin_for_publication,
            true,
        )
    }

    fn commit_verified_tmp_file_inner(
        &self,
        tmp_path: &Path,
        verified_sha256: &str,
        total_size: u64,
        pin_for_publication: Option<&str>,
        persist_now: bool,
    ) -> Result<Vec<String>, StorageError> {
        if !is_hex64(verified_sha256) || total_size == 0 {
            let _ = fs::remove_file(tmp_path);
            return Err(StorageError::InvalidIdentifier(verified_sha256.to_string()));
        }
        if self.has_blob(verified_sha256) {
            let _ = fs::remove_file(tmp_path);
            let mut idx = self.index.lock();
            idx.touch_blob(verified_sha256);
            if let Some(pub_id) = pin_for_publication {
                if idx.active_pin_publication.as_deref() == Some(pub_id) {
                    idx.pinned_blobs.insert(Arc::from(verified_sha256));
                }
            }
            return Ok(Vec::new());
        }

        let evicted = match self.reserve_and_evict_until_fits(total_size) {
            Ok(ev) => ev,
            Err(err) => {
                let _ = fs::remove_file(tmp_path);
                return Err(err);
            }
        };
        let dst = self.blob_path(verified_sha256);
        if let Some(parent) = dst.parent() {
            if let Err(e) = fs::create_dir_all(parent) {
                let _ = fs::remove_file(tmp_path);
                self.release_reservation(total_size);
                return Err(StorageError::Io(e.to_string()));
            }
        }
        if let Err(e) = fs::rename(tmp_path, &dst) {
            let _ = fs::remove_file(tmp_path);
            if !dst.is_file() {
                self.release_reservation(total_size);
                return Err(StorageError::Io(e.to_string()));
            }
        }

        let put_clock = {
            let mut idx = self.index.lock();
            idx.reserved_bytes = idx.reserved_bytes.saturating_sub(total_size);
            let clk = idx.insert_or_replace_blob(verified_sha256, total_size);
            if let Some(pub_id) = pin_for_publication {
                if idx.active_pin_publication.as_deref() == Some(pub_id) {
                    idx.pinned_blobs.insert(Arc::from(verified_sha256));
                }
            }
            clk
        };
        if persist_now {
            self.append_wal_commit(verified_sha256, total_size, put_clock, &evicted)?;
        }
        Ok(evicted)
    }

    /// 批量导入本地样本分块：流式 64 KiB 边读边哈希直写临时文件（O(1) 堆内存），所有新块落盘后合并执行一次快照。
    pub fn put_blobs_from_paths_batch<'a, I>(&self, entries: I) -> Result<usize, StorageError>
    where
        I: IntoIterator<Item = (&'a String, &'a PathBuf)>,
    {
        let mut inserted = 0usize;
        let mut batch_err: Option<StorageError> = None;
        let mut buf = [0u8; 64 * 1024];
        for (sha, path) in entries {
            if !is_hex64(sha) {
                batch_err = Some(StorageError::InvalidIdentifier(sha.clone()));
                break;
            }
            if !self.has_blob(sha) {
                let mut src = match File::open(path) {
                    Ok(f) => f,
                    Err(e) => {
                        batch_err = Some(StorageError::Io(e.to_string()));
                        break;
                    }
                };
                let tmp_path = self.next_unique_tmp_path("batch");
                let tmp_file = match File::create(&tmp_path) {
                    Ok(f) => f,
                    Err(e) => {
                        batch_err = Some(StorageError::Io(e.to_string()));
                        break;
                    }
                };
                let mut writer = BufWriter::with_capacity(64 * 1024, tmp_file);
                let mut digest = Sha256::new();
                let mut total_size = 0u64;
                let stream_res = (|| -> Result<(), StorageError> {
                    loop {
                        let n = src
                            .read(&mut buf)
                            .map_err(|e| StorageError::Io(e.to_string()))?;
                        if n == 0 {
                            break;
                        }
                        total_size = total_size.saturating_add(n as u64);
                        digest.update(&buf[..n]);
                        writer
                            .write_all(&buf[..n])
                            .map_err(|e| StorageError::Io(e.to_string()))?;
                    }
                    writer
                        .flush()
                        .map_err(|e| StorageError::Io(e.to_string()))?;
                    Ok(())
                })();
                drop(writer);
                if let Err(e) = stream_res {
                    let _ = fs::remove_file(&tmp_path);
                    batch_err = Some(e);
                    break;
                }
                let actual = hex::encode(digest.finalize());
                if &actual != sha {
                    let _ = fs::remove_file(&tmp_path);
                    batch_err = Some(StorageError::ChecksumMismatch {
                        expected: sha.clone(),
                        actual,
                    });
                    break;
                }
                if let Err(e) =
                    self.commit_verified_tmp_file_inner(&tmp_path, sha, total_size, None, false)
                {
                    batch_err = Some(e);
                    break;
                }
                inserted += 1;
            }
        }
        if inserted > 0 {
            if let Err(persist_err) = self.persist_index_snapshot() {
                return Err(batch_err.unwrap_or(persist_err));
            }
        }
        if let Some(err) = batch_err {
            return Err(err);
        }
        Ok(inserted)
    }

    fn put_hashed_blob_inner(
        &self,
        blob: &HashedBlob<'_>,
        pin_for_publication: Option<&str>,
        persist_now: bool,
    ) -> Result<Vec<String>, StorageError> {
        let bytes = blob.bytes;
        let expected_sha256 = blob.sha();
        if bytes.is_empty() {
            return Err(StorageError::InvalidIdentifier(expected_sha256.to_string()));
        }
        if self.has_blob(expected_sha256) {
            let mut idx = self.index.lock();
            idx.touch_blob(expected_sha256);
            if let Some(pub_id) = pin_for_publication {
                if idx.active_pin_publication.as_deref() == Some(pub_id) {
                    idx.pinned_blobs.insert(Arc::from(expected_sha256));
                }
            }
            return Ok(Vec::new());
        }

        let size = bytes.len() as u64;
        let evicted = self.reserve_and_evict_until_fits(size)?;
        let dst = self.blob_path(expected_sha256);
        if let Some(parent) = dst.parent() {
            if let Err(e) = fs::create_dir_all(parent) {
                self.release_reservation(size);
                return Err(StorageError::Io(e.to_string()));
            }
        }
        let tmp = self.next_unique_tmp_path(expected_sha256);
        if let Err(e) = fs::write(&tmp, bytes) {
            self.release_reservation(size);
            return Err(StorageError::Io(e.to_string()));
        }
        if let Err(e) = fs::rename(&tmp, &dst) {
            let _ = fs::remove_file(&tmp);
            if !dst.is_file() {
                self.release_reservation(size);
                return Err(StorageError::Io(e.to_string()));
            }
        }

        let put_clock = {
            let mut idx = self.index.lock();
            idx.reserved_bytes = idx.reserved_bytes.saturating_sub(size);
            let clk = idx.insert_or_replace_blob(expected_sha256, size);
            if let Some(pub_id) = pin_for_publication {
                if idx.active_pin_publication.as_deref() == Some(pub_id) {
                    idx.pinned_blobs.insert(Arc::from(expected_sha256));
                }
            }
            clk
        };
        if persist_now {
            self.append_wal_commit(expected_sha256, size, put_clock, &evicted)?;
        }
        Ok(evicted)
    }

    pub fn invalidate_corrupted_blob(&self, sha256: &str) {
        if !is_hex64(sha256) {
            return;
        }
        let _ = fs::remove_file(self.blob_path(sha256));
        let mut idx = self.index.lock();
        idx.remove_blob(sha256);
    }

    pub fn flush_index_snapshot(&self) -> Result<(), StorageError> {
        if self.wal_ops.load(Ordering::Relaxed) > 0
            || self.root_dir.join("cache-index.wal").is_file()
        {
            return self.persist_index_snapshot();
        }
        Ok(())
    }

    /// 锁外按闭区间 `Some((start, end_inclusive))` 读取磁盘块；若磁盘发生截断/短读，立即判定损坏并失效缓存返回 `Ok(None)` 触发回源恢复。
    pub fn read_blob_slice(
        &self,
        sha256: &str,
        range: Option<(u64, u64)>,
        head_only: bool,
    ) -> Result<Option<(Vec<u8>, u64)>, StorageError> {
        let Some(blob) = self.indexed_blob(sha256) else {
            return Ok(None);
        };
        blob.read(range, head_only)
    }

    fn read_indexed_blob_slice(
        &self,
        sha256: &str,
        total_size: u64,
        range: Option<(u64, u64)>,
        head_only: bool,
    ) -> Result<Option<(Vec<u8>, u64)>, StorageError> {
        if total_size == 0 {
            self.invalidate_corrupted_blob(sha256);
            return Ok(None);
        }
        let path = self.blob_path(sha256);
        if head_only {
            let Ok(meta) = fs::symlink_metadata(&path) else {
                self.invalidate_corrupted_blob(sha256);
                return Ok(None);
            };
            if !meta.is_file() || meta.len() != total_size {
                self.invalidate_corrupted_blob(sha256);
                return Ok(None);
            }
            if let Some((start, end)) = range {
                if start >= total_size || end < start {
                    return Err(StorageError::RangeNotSatisfiable { total_size });
                }
            }
            self.index.lock().touch_blob(sha256);
            return Ok(Some((Vec::new(), total_size)));
        }

        let Ok(mut file) = File::open(&path) else {
            self.invalidate_corrupted_blob(sha256);
            return Ok(None);
        };
        let Ok(meta) = file.metadata() else {
            self.invalidate_corrupted_blob(sha256);
            return Ok(None);
        };
        if !meta.is_file() || meta.len() != total_size {
            drop(file);
            self.invalidate_corrupted_blob(sha256);
            return Ok(None);
        }

        let (offset, expected_len) = match range {
            Some((start, end)) => {
                if start >= total_size || end < start {
                    return Err(StorageError::RangeNotSatisfiable { total_size });
                }
                let clamped_end = end.min(total_size - 1);
                (start, clamped_end - start + 1)
            }
            None => (0, total_size),
        };

        let buf = {
            if offset > 0 {
                file.seek(SeekFrom::Start(offset))
                    .map_err(|e| StorageError::Io(e.to_string()))?;
            }
            let len = usize::try_from(expected_len)
                .map_err(|_| StorageError::Io("blob_slice_too_large".into()))?;
            let mut data = Vec::with_capacity(len);
            let copied = (&mut file)
                .take(expected_len)
                .read_to_end(&mut data)
                .map_err(|e| StorageError::Io(e.to_string()))?;
            if copied != len {
                drop(file);
                self.invalidate_corrupted_blob(sha256);
                return Ok(None);
            }
            #[cfg(test)]
            self.payload_bytes_read
                .fetch_add(expected_len, Ordering::Relaxed);
            data
        };

        self.index.lock().touch_blob(sha256);
        Ok(Some((buf, total_size)))
    }

    /// 一键清理所有未锁定（非当前开玩）游戏块缓存；玩家永久存档仓物理分仓 100% 保留。
    pub fn clear_evictable_blobs(&self) -> Result<usize, StorageError> {
        let targets: Vec<Arc<str>> = {
            let idx = self.index.lock();
            idx.blobs
                .keys()
                .filter(|sha| !idx.pinned_blobs.contains(*sha))
                .cloned()
                .collect()
        };
        let mut deleted = 0usize;
        for sha in targets {
            let can_evict = {
                let mut idx = self.index.lock();
                if idx.pinned_blobs.contains(&sha) || idx.evicting_blobs.contains(&sha) {
                    false
                } else {
                    idx.evicting_blobs.insert(Arc::clone(&sha));
                    true
                }
            };
            if !can_evict {
                continue;
            }
            let rm_res = fs::remove_file(self.blob_path(&sha));
            let mut idx = self.index.lock();
            idx.evicting_blobs.remove(&sha);
            match rm_res {
                Ok(()) => {}
                Err(e) if e.kind() == ErrorKind::NotFound => {}
                Err(e) => return Err(StorageError::Io(e.to_string())),
            }
            if idx.remove_blob(&sha).is_some() {
                deleted += 1;
            }
        }
        if deleted > 0 {
            self.persist_index_snapshot()?;
        }
        Ok(deleted)
    }

    pub fn stats(&self, permanent_save_count: usize) -> CacheStats {
        let idx = self.index.lock();
        CacheStats {
            quota_bytes: idx.quota_bytes,
            used_bytes: idx.used_bytes,
            blob_count: idx.blobs.len(),
            pinned_blob_count: idx.pinned_blobs.len(),
            permanent_save_count,
        }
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
