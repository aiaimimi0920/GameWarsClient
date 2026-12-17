//! 内容寻址 LRU 游戏块缓存 + 永久独立存档仓：
//! - 移动/平板端默认 4 GiB 配额，PC 旗舰端默认 20 GiB 配额；
//! - 当前正在游玩版本的锁定块（pinned）绝不驱逐；
//! - 玩家存档按 `(game_id, slot)` 独立永久保存并带 CAS revision，不受包体缓存回收影响。

use std::collections::{BTreeMap, BTreeSet};

pub const MOBILE_DEFAULT_CACHE_QUOTA_BYTES: u64 = 4 * 1024 * 1024 * 1024; // 4 GiB
pub const DESKTOP_DEFAULT_CACHE_QUOTA_BYTES: u64 = 20 * 1024 * 1024 * 1024; // 20 GiB
pub const MAX_SAVE_SLOT_BYTES: usize = 2 * 1024 * 1024; // 2 MiB

#[derive(Debug, Clone)]
struct CachedBlob {
    size: u64,
    last_touch: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaveRecord {
    pub revision: u64,
    pub payload: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StorageError {
    BlobExceedsQuota { size: u64, quota: u64 },
    InsufficientUnpinnedSpace { needed: u64, available: u64 },
    SavePayloadTooLarge(usize),
    SaveRevisionConflict { expected: u64, actual: u64 },
}

#[derive(Debug)]
pub struct ContentAddressedCache {
    quota_bytes: u64,
    used_bytes: u64,
    clock: u64,
    blobs: BTreeMap<String, CachedBlob>,
    pinned_blobs: BTreeSet<String>,
    permanent_saves: BTreeMap<(String, String), SaveRecord>,
}

impl ContentAddressedCache {
    pub fn new(quota_bytes: u64) -> Self {
        Self {
            quota_bytes: quota_bytes.max(1024),
            used_bytes: 0,
            clock: 0,
            blobs: BTreeMap::new(),
            pinned_blobs: BTreeSet::new(),
            permanent_saves: BTreeMap::new(),
        }
    }

    pub fn mobile_default() -> Self {
        Self::new(MOBILE_DEFAULT_CACHE_QUOTA_BYTES)
    }

    pub fn desktop_default() -> Self {
        Self::new(DESKTOP_DEFAULT_CACHE_QUOTA_BYTES)
    }

    pub fn used_bytes(&self) -> u64 {
        self.used_bytes
    }

    pub fn save_count(&self) -> usize {
        self.permanent_saves.len()
    }

    pub fn contains_blob(&self, sha256: &str) -> bool {
        self.blobs.contains_key(sha256)
    }

    pub fn pin_active_game_blobs<I, S>(&mut self, hashes: I)
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.pinned_blobs.clear();
        for hash in hashes {
            self.pinned_blobs.insert(hash.into());
        }
    }

    pub fn clear_pins(&mut self) {
        self.pinned_blobs.clear();
    }

    pub fn touch_blob(&mut self, sha256: &str) -> bool {
        let Some(entry) = self.blobs.get_mut(sha256) else {
            return false;
        };
        self.clock += 1;
        entry.last_touch = self.clock;
        true
    }

    /// 写入新块；空间不足时按最久未访问顺序回收未锁定的旧游戏块，返回被驱逐的 `sha256` 列表。
    pub fn insert_blob(&mut self, sha256: String, size: u64) -> Result<Vec<String>, StorageError> {
        if size > self.quota_bytes {
            return Err(StorageError::BlobExceedsQuota {
                size,
                quota: self.quota_bytes,
            });
        }
        if self.touch_blob(&sha256) {
            return Ok(Vec::new());
        }

        if self.used_bytes.saturating_add(size) > self.quota_bytes {
            let target_free = self
                .used_bytes
                .saturating_add(size)
                .saturating_sub(self.quota_bytes);
            let mut candidates: Vec<(String, u64, u64)> = self
                .blobs
                .iter()
                .filter(|(hash, _)| !self.pinned_blobs.contains(*hash))
                .map(|(hash, meta)| (hash.clone(), meta.size, meta.last_touch))
                .collect();
            candidates.sort_by_key(|(_, _, touch)| *touch);

            let mut acc = 0u64;
            let mut victims = Vec::new();
            for (hash, sz, _) in candidates {
                victims.push(hash);
                acc = acc.saturating_add(sz);
                if acc >= target_free {
                    break;
                }
            }
            if acc < target_free {
                let unpinned: u64 = self
                    .blobs
                    .iter()
                    .filter(|(h, _)| !self.pinned_blobs.contains(*h))
                    .map(|(_, m)| m.size)
                    .sum();
                return Err(StorageError::InsufficientUnpinnedSpace {
                    needed: size,
                    available: self.quota_bytes.saturating_sub(self.used_bytes) + unpinned,
                });
            }
            let mut evicted = Vec::with_capacity(victims.len());
            for victim_hash in victims {
                if let Some(removed) = self.blobs.remove(&victim_hash) {
                    self.used_bytes = self.used_bytes.saturating_sub(removed.size);
                    evicted.push(victim_hash);
                }
            }
            self.clock += 1;
            self.used_bytes += size;
            self.blobs.insert(
                sha256,
                CachedBlob {
                    size,
                    last_touch: self.clock,
                },
            );
            return Ok(evicted);
        }

        self.clock += 1;
        self.used_bytes += size;
        self.blobs.insert(
            sha256,
            CachedBlob {
                size,
                last_touch: self.clock,
            },
        );
        Ok(Vec::new())
    }

    /// CAS 写入永久存档槽（0 表示新建），任何包体驱逐均不会影响此表。
    pub fn write_save_cas(
        &mut self,
        game_id: &str,
        slot: &str,
        expected_revision: u64,
        payload: Vec<u8>,
    ) -> Result<u64, StorageError> {
        if payload.is_empty() || payload.len() > MAX_SAVE_SLOT_BYTES {
            return Err(StorageError::SavePayloadTooLarge(payload.len()));
        }
        let key = (game_id.to_string(), slot.to_string());
        let actual = self
            .permanent_saves
            .get(&key)
            .map(|record| record.revision)
            .unwrap_or(0);
        if actual != expected_revision {
            return Err(StorageError::SaveRevisionConflict {
                expected: expected_revision,
                actual,
            });
        }
        let next_revision = actual + 1;
        self.permanent_saves.insert(
            key,
            SaveRecord {
                revision: next_revision,
                payload,
            },
        );
        Ok(next_revision)
    }

    pub fn read_save(&self, game_id: &str, slot: &str) -> Option<&SaveRecord> {
        self.permanent_saves
            .get(&(game_id.to_string(), slot.to_string()))
    }
}
