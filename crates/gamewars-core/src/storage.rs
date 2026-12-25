//! 磁盘持久化内容寻址 LRU 游戏块缓存仓（`<data_dir>/blobs/<aa>/<sha256>`）：
//! - 元数据短锁（`Mutex<BlobIndexState>`）+ 锁外磁盘流式 I/O，消除全局锁竞争；
//! - 维护 `(last_touch, Arc<str>)` 有序索引与 `HashMap` O(1) 查表，将驱逐规划降至 O(K log N)；
//! - 启动时单遍目录扫描对账，无脏变更时跳过 `cache-index.json` 写盘；
//! - 两阶段驱逐规划、孤儿块对账清扫、唯一原子临时文件（`{sha}.{pid}.{seq}.tmp`）；
//! - 磁盘短读/截断自动失效，活跃局代际锁定（包括游玩中新回源写入的块）。

mod persistence;
mod pins;
mod reads;
mod writes;

pub(crate) use pins::PlayPins;

use crate::manifest::is_hex64;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{ErrorKind, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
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

    pub(crate) fn touch(&self) {
        self.storage.index.lock().touch_blob(self.sha);
    }

    pub fn read(
        &self,
        range: Option<(u64, u64)>,
        head_only: bool,
    ) -> Result<Option<(Vec<u8>, u64)>, StorageError> {
        self.storage
            .read_indexed_blob_slice(self.sha, self.size, range, head_only, Vec::new())
    }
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
    pinned_blobs: pins::ActivePins,
    evicting_blobs: HashSet<Arc<str>>,
    readers: Vec<(Arc<str>, reads::BlobReader)>,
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
    // 只保留一个已初始化的续窗缓冲区；每次使用前必须完整覆盖本次交付区间。
    window_buffer: Mutex<Vec<u8>>,
    persist_mutex: Mutex<()>,
    wal_ops: AtomicU64,
    tmp_seq: AtomicU64,
    #[cfg(test)]
    pub(crate) payload_bytes_read: AtomicU64,
    #[cfg(test)]
    payload_opens: AtomicU64,
}

#[test]
fn blob_path_keeps_native_separators_and_unicode_roots() {
    let sha = "ab12".repeat(16);
    let mut path = PathBuf::new();
    for root in ["", "缓存", "缓存/游戏/", "C:/GameWars/数据", "短", ""] {
        let root = Path::new(root);
        path = DiskStorageManager::blob_path_in(root, &sha, path);
        assert_eq!(
            path.as_os_str(),
            root.join("blobs").join("ab").join(&sha).as_os_str()
        );
    }
}

impl DiskStorageManager {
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

    fn blob_path_in(root: &Path, sha256: &str, mut path: PathBuf) -> PathBuf {
        path.clear();
        path.reserve(root.as_os_str().len() + "/blobs/00/".len() + sha256.len());
        path.push(root);
        path.push("blobs");
        path.push(&sha256[..2]);
        path.push(sha256);
        path
    }

    pub fn blob_path(&self, sha256: &str) -> PathBuf {
        Self::blob_path_in(&self.root_dir, sha256, PathBuf::new())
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
        self.blob_file_matches(sha256, size)
    }

    pub fn blob_size(&self, sha256: &str) -> Option<u64> {
        if !is_hex64(sha256) {
            return None;
        }
        self.index.lock().blobs.get(sha256).map(|m| m.size)
    }

    // 仅作调度提示，索引繁忙时不等待，也不能用它替代文件校验。
    pub(crate) fn all_indexed<'a>(
        &self,
        mut blobs: impl Iterator<Item = Option<(&'a str, u64)>>,
    ) -> bool {
        let Some(idx) = self.index.try_lock() else {
            return false;
        };
        blobs.all(|blob| {
            blob.is_some_and(|(sha, size)| {
                idx.blobs.get(sha).is_some_and(|entry| entry.size == size)
            })
        })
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
                self.discard_reader(&sha);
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

    pub fn invalidate_corrupted_blob(&self, sha256: &str) {
        if !is_hex64(sha256) {
            return;
        }
        let _ = fs::remove_file(self.blob_path(sha256));
        let mut idx = self.index.lock();
        idx.remove_blob(sha256);
        let idle = idx.take_reader(sha256);
        drop(idx);
        drop(idle);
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
            self.discard_reader(&sha);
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
