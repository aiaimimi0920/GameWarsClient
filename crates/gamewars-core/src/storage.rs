//! 磁盘持久化内容寻址 LRU 游戏块缓存仓（`<data_dir>/blobs/<aa>/<sha256>`）：
//! - 元数据短锁（`Mutex<BlobIndexState>`）+ 锁外磁盘流式 I/O，彻底消除全局锁竞争；
//! - 两阶段驱逐规划、孤儿块对账清扫、唯一原子临时文件（`{sha}.{pid}.{seq}.tmp`）；
//! - 磁盘短读/截断自动失效，活跃局代际锁定（包括游玩中新回源写入的块）。

use crate::manifest::is_hex64;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{ErrorKind, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use thiserror::Error;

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

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistedBlobMeta {
    size: u64,
    last_touch: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistedCacheIndex {
    quota_bytes: u64,
    clock: u64,
    blobs: BTreeMap<String, PersistedBlobMeta>,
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
    blobs: BTreeMap<String, PersistedBlobMeta>,
    pinned_blobs: BTreeSet<String>,
    evicting_blobs: BTreeSet<String>,
    active_pin_publication: Option<String>,
}

#[derive(Debug)]
pub struct DiskStorageManager {
    root_dir: PathBuf,
    index: Mutex<BlobIndexState>,
    persist_mutex: Mutex<()>,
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
        let loaded: Option<PersistedCacheIndex> = fs::read(&index_path)
            .ok()
            .and_then(|raw| serde_json::from_slice(&raw).ok());

        let quota = loaded
            .as_ref()
            .map(|i| i.quota_bytes)
            .filter(|q| *q >= 65_536)
            .unwrap_or_else(|| default_quota_bytes.max(65_536));

        let mut blobs = BTreeMap::new();
        let mut used_bytes = 0u64;
        let mut clock = loaded.as_ref().map(|i| i.clock).unwrap_or(0);

        if let Some(idx) = loaded {
            for (sha, meta) in idx.blobs {
                if !is_hex64(&sha) || meta.size == 0 {
                    continue;
                }
                let path = Self::blob_path_in(&root, &sha);
                if let Ok(stat) = fs::symlink_metadata(&path) {
                    if stat.is_file() && !stat.file_type().is_symlink() && stat.len() == meta.size {
                        used_bytes = used_bytes.saturating_add(meta.size);
                        clock = clock.max(meta.last_touch);
                        blobs.insert(sha, meta);
                    } else {
                        let _ = fs::remove_file(&path);
                    }
                }
            }
        }

        // 清扫磁盘孤儿块：凡不在有效索引内或长度失配的残留文件立即回收，确保磁盘占用可精确对账
        if let Ok(buckets) = fs::read_dir(&blobs_root) {
            for bucket in buckets.flatten() {
                if let Ok(files) = fs::read_dir(bucket.path()) {
                    for f in files.flatten() {
                        let name = f.file_name().to_string_lossy().to_string();
                        if !blobs.contains_key(&name) {
                            let _ = fs::remove_file(f.path());
                        }
                    }
                }
            }
        }

        let mgr = Self {
            root_dir: root,
            index: Mutex::new(BlobIndexState {
                quota_bytes: quota,
                used_bytes,
                reserved_bytes: 0,
                clock,
                blobs,
                pinned_blobs: BTreeSet::new(),
                evicting_blobs: BTreeSet::new(),
                active_pin_publication: None,
            }),
            persist_mutex: Mutex::new(()),
            tmp_seq: AtomicU64::new(1),
            #[cfg(test)]
            payload_bytes_read: AtomicU64::new(0),
        };
        mgr.persist_index_snapshot()?;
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
        let snapshot = {
            let idx = self.index.lock();
            PersistedCacheIndex {
                quota_bytes: idx.quota_bytes,
                clock: idx.clock,
                blobs: idx.blobs.clone(),
            }
        };
        let bytes = serde_json::to_vec(&snapshot).map_err(|e| StorageError::Io(e.to_string()))?;
        let tmp = self.next_unique_tmp_path("cache-index");
        fs::write(&tmp, bytes).map_err(|e| StorageError::Io(e.to_string()))?;
        fs::rename(&tmp, self.root_dir.join("cache-index.json"))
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
            idx.pinned_blobs.insert(hash.into());
        }
    }

    pub fn pin_blob_if_active_publication(&self, publication_id: &str, sha256: &str) {
        let mut idx = self.index.lock();
        if idx.active_pin_publication.as_deref() == Some(publication_id) {
            idx.pinned_blobs.insert(sha256.to_string());
        }
    }

    pub fn clear_pins(&self) {
        let mut idx = self.index.lock();
        idx.active_pin_publication = None;
        idx.pinned_blobs.clear();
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

    /// 锁内原子预留配额并标记待驱逐冷块（绝不误删刚被切局锁定的块），锁外执行文件删除。
    fn reserve_and_evict_until_fits(
        &self,
        incoming_size: u64,
    ) -> Result<Vec<String>, StorageError> {
        let mut evicted = Vec::new();
        loop {
            let planned_victims: Vec<String> = {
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
                let mut candidates: Vec<(String, u64, u64)> = idx
                    .blobs
                    .iter()
                    .filter(|(sha, _)| {
                        !idx.pinned_blobs.contains(*sha) && !idx.evicting_blobs.contains(*sha)
                    })
                    .map(|(sha, meta)| (sha.clone(), meta.size, meta.last_touch))
                    .collect();
                candidates.sort_by_key(|(_, _, touch)| *touch);

                let mut acc = 0u64;
                let mut chosen = Vec::new();
                for (sha, sz, _) in candidates {
                    chosen.push(sha);
                    acc = acc.saturating_add(sz);
                    if acc >= target_free {
                        break;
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
                for sha in &chosen {
                    idx.evicting_blobs.insert(sha.clone());
                }
                chosen
            };

            struct EvictionMarksCleanup<'a> {
                storage: &'a DiskStorageManager,
                marks: Vec<String>,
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
                        if let Some(removed) = idx.blobs.remove(&sha) {
                            idx.used_bytes = idx.used_bytes.saturating_sub(removed.size);
                            evicted.push(sha);
                        }
                    }
                    Err(e) if e.kind() == ErrorKind::NotFound => {
                        if let Some(removed) = idx.blobs.remove(&sha) {
                            idx.used_bytes = idx.used_bytes.saturating_sub(removed.size);
                            evicted.push(sha);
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
        if !is_hex64(verified_sha256) || total_size == 0 {
            let _ = fs::remove_file(tmp_path);
            return Err(StorageError::InvalidIdentifier(
                verified_sha256.to_string(),
            ));
        }
        if self.has_blob(verified_sha256) {
            let _ = fs::remove_file(tmp_path);
            let mut idx = self.index.lock();
            if idx
                .blobs
                .get(verified_sha256)
                .is_some_and(|m| m.last_touch < idx.clock)
            {
                idx.clock += 1;
                let clk = idx.clock;
                if let Some(meta) = idx.blobs.get_mut(verified_sha256) {
                    meta.last_touch = clk;
                }
            }
            if let Some(pub_id) = pin_for_publication {
                if idx.active_pin_publication.as_deref() == Some(pub_id) {
                    idx.pinned_blobs.insert(verified_sha256.to_string());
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

        {
            let mut idx = self.index.lock();
            idx.reserved_bytes = idx.reserved_bytes.saturating_sub(total_size);
            idx.clock += 1;
            let clk = idx.clock;
            if let Some(prev) = idx.blobs.insert(
                verified_sha256.to_string(),
                PersistedBlobMeta {
                    size: total_size,
                    last_touch: clk,
                },
            ) {
                idx.used_bytes = idx.used_bytes.saturating_sub(prev.size);
            }
            idx.used_bytes = idx.used_bytes.saturating_add(total_size);
            if let Some(pub_id) = pin_for_publication {
                if idx.active_pin_publication.as_deref() == Some(pub_id) {
                    idx.pinned_blobs.insert(verified_sha256.to_string());
                }
            }
        }
        self.persist_index_snapshot()?;
        Ok(evicted)
    }

    /// 批量导入本地样本分块：所有新块落盘后仅合并执行一次 `cache-index.json` 原子序列化落盘，消除 O(N^2) 索引重写放大。
    pub fn put_blobs_from_paths_batch<'a, I>(&self, entries: I) -> Result<usize, StorageError>
    where
        I: IntoIterator<Item = (&'a String, &'a PathBuf)>,
    {
        let mut inserted = 0usize;
        let mut batch_err: Option<StorageError> = None;
        for (sha, path) in entries {
            if !self.has_blob(sha) {
                let bytes = match fs::read(path) {
                    Ok(b) => b,
                    Err(e) => {
                        batch_err = Some(StorageError::Io(e.to_string()));
                        break;
                    }
                };
                let blob = HashedBlob::new(&bytes);
                if blob.sha() != sha {
                    batch_err = Some(StorageError::ChecksumMismatch {
                        expected: sha.clone(),
                        actual: blob.sha,
                    });
                    break;
                }
                if let Err(e) = self.put_hashed_blob_inner(&blob, None, false) {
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
            if idx
                .blobs
                .get(expected_sha256)
                .is_some_and(|m| m.last_touch < idx.clock)
            {
                idx.clock += 1;
                let clk = idx.clock;
                if let Some(meta) = idx.blobs.get_mut(expected_sha256) {
                    meta.last_touch = clk;
                }
            }
            if let Some(pub_id) = pin_for_publication {
                if idx.active_pin_publication.as_deref() == Some(pub_id) {
                    idx.pinned_blobs.insert(expected_sha256.to_string());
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

        {
            let mut idx = self.index.lock();
            idx.reserved_bytes = idx.reserved_bytes.saturating_sub(size);
            idx.clock += 1;
            let clk = idx.clock;
            if let Some(prev) = idx.blobs.insert(
                expected_sha256.to_string(),
                PersistedBlobMeta {
                    size,
                    last_touch: clk,
                },
            ) {
                idx.used_bytes = idx.used_bytes.saturating_sub(prev.size);
            }
            idx.used_bytes = idx.used_bytes.saturating_add(size);
            if let Some(pub_id) = pin_for_publication {
                if idx.active_pin_publication.as_deref() == Some(pub_id) {
                    idx.pinned_blobs.insert(expected_sha256.to_string());
                }
            }
        }
        if persist_now {
            self.persist_index_snapshot()?;
        }
        Ok(evicted)
    }

    pub fn invalidate_corrupted_blob(&self, sha256: &str) {
        if !is_hex64(sha256) {
            return;
        }
        let _ = fs::remove_file(self.blob_path(sha256));
        let mut idx = self.index.lock();
        if let Some(removed) = idx.blobs.remove(sha256) {
            idx.used_bytes = idx.used_bytes.saturating_sub(removed.size);
        }
    }

    /// 锁外按闭区间 `Some((start, end_inclusive))` 读取磁盘块；若磁盘发生截断/短读，立即判定损坏并失效缓存返回 `Ok(None)` 触发回源恢复。
    pub fn read_blob_slice(
        &self,
        sha256: &str,
        range: Option<(u64, u64)>,
        head_only: bool,
    ) -> Result<Option<(Vec<u8>, u64)>, StorageError> {
        let Some(total_size) = self.blob_size(sha256) else {
            return Ok(None);
        };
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
            let mut idx = self.index.lock();
            if idx
                .blobs
                .get(sha256)
                .is_some_and(|entry| entry.last_touch < idx.clock || idx.clock == 0)
            {
                idx.clock += 1;
                let clk = idx.clock;
                if let Some(entry) = idx.blobs.get_mut(sha256) {
                    entry.last_touch = clk;
                }
            }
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
            let mut data = Vec::with_capacity(expected_len as usize);
            file.take(expected_len)
                .read_to_end(&mut data)
                .map_err(|e| StorageError::Io(e.to_string()))?;
            if data.len() as u64 != expected_len {
                self.invalidate_corrupted_blob(sha256);
                return Ok(None);
            }
            #[cfg(test)]
            self.payload_bytes_read
                .fetch_add(expected_len, Ordering::Relaxed);
            data
        };

        {
            let mut idx = self.index.lock();
            if idx
                .blobs
                .get(sha256)
                .is_some_and(|entry| entry.last_touch < idx.clock || idx.clock == 0)
            {
                idx.clock += 1;
                let clk = idx.clock;
                if let Some(entry) = idx.blobs.get_mut(sha256) {
                    entry.last_touch = clk;
                }
            }
        }
        Ok(Some((buf, total_size)))
    }

    /// 一键清理所有未锁定（非当前开玩）游戏块缓存；玩家永久存档仓物理分仓 100% 保留。
    pub fn clear_evictable_blobs(&self) -> Result<usize, StorageError> {
        let targets: Vec<String> = {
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
                    idx.evicting_blobs.insert(sha.clone());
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
            if let Some(removed) = idx.blobs.remove(&sha) {
                idx.used_bytes = idx.used_bytes.saturating_sub(removed.size);
                deleted += 1;
            }
        }
        self.persist_index_snapshot()?;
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
