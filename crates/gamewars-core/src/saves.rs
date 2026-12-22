//! 账户隔离永久玩家存档仓（`<data_dir>/saves/<namespace>/<game_id>/<slot>.json`）：
//! - 按 `(api_origin, authenticated_principal)` 与 `"guest"` 严格物理分仓，切换账号或退出登录绝不串档或误传他人进度；
//! - `game_id` 与 `slot` 强制通过无点号单组件校验（`is_valid_object_id`）及无重解析点校验，彻底阻断目录逃逸；
//! - 区分本地单调代际 `local_generation` 与远端基线版本 `revision`，按槽位串行协调，阻止较慢的在途云响应覆盖本地更新写入；
//! - 冲突备份独立存放于 `<data_dir>/save_conflicts/<namespace>/<game_id>/<slot>-<ts>-<gen>.json`，绝不污染正常槽位命名空间。

use crate::manifest::is_valid_object_id;
use crate::storage::{DiskStorageManager, StorageError};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

pub const MAX_SAVE_SLOT_BYTES: usize = 2 * 1024 * 1024; // 2 MiB

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExpectedLocalSave {
    Missing,
    Generation(u64),
}

pub fn normalize_save_id(raw: &str) -> String {
    raw.trim().to_ascii_lowercase()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SaveSyncState {
    LocalGuest,
    PendingCloud,
    SyncedCloud,
    ConflictBackedUp { backup_file: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveSlotRecord {
    pub namespace: String,
    pub game_id: String,
    pub slot: String,
    /// 云端权威 CAS 版本号（访客离线模式下随本地写入递增；登录态仅在云端确认或拉取后推进基线）
    pub revision: u64,
    /// 本地每次写入严格递增的代际号，用于拦截过期在途云回包覆盖新进度
    pub local_generation: u64,
    pub sha256: String,
    pub size: usize,
    pub client_platform: String,
    pub updated_at_ms: u64,
    pub dirty_for_cloud: bool,
    pub sync_state: SaveSyncState,
    pub data: serde_json::Value,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn derive_save_namespace(api_origin: &str, principal: Option<&str>) -> String {
    match principal.map(str::trim).filter(|p| !p.is_empty()) {
        None => "guest".to_string(),
        Some(p) => {
            let canonical = format!("{}|{}", api_origin.trim_end_matches('/'), p);
            let digest = hex::encode(Sha256::digest(canonical.as_bytes()));
            format!("acct_{}", &digest[..24])
        }
    }
}

fn verify_dir_no_symlink(path: &Path) -> Result<(), StorageError> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(StorageError::InvalidIdentifier(
                    "symlink_save_directory_rejected".into(),
                ));
            }
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
                if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
                    return Err(StorageError::InvalidIdentifier(
                        "reparse_save_directory_rejected".into(),
                    ));
                }
            }
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(StorageError::Io(e.to_string())),
    }
}

pub struct AccountSaveStore {
    root_dir: PathBuf,
    slot_locks: Mutex<BTreeMap<String, Arc<Mutex<()>>>>,
    cached_count: AtomicUsize,
}

impl AccountSaveStore {
    pub fn open(root_dir: impl AsRef<Path>) -> Result<Self, StorageError> {
        let root = root_dir.as_ref().to_path_buf();
        let saves_root = root.join("saves");
        let conflicts_root = root.join("save_conflicts");
        verify_dir_no_symlink(&saves_root)?;
        verify_dir_no_symlink(&conflicts_root)?;
        fs::create_dir_all(&saves_root).map_err(|e| StorageError::Io(e.to_string()))?;
        fs::create_dir_all(&conflicts_root).map_err(|e| StorageError::Io(e.to_string()))?;

        let count = Self::scan_save_count(&saves_root);
        Ok(Self {
            root_dir: root,
            slot_locks: Mutex::new(BTreeMap::new()),
            cached_count: AtomicUsize::new(count),
        })
    }

    fn scan_save_count(saves_root: &Path) -> usize {
        let Ok(namespaces) = fs::read_dir(saves_root) else {
            return 0;
        };
        let mut total = 0usize;
        for ns in namespaces.flatten() {
            if let Ok(games) = fs::read_dir(ns.path()) {
                for g in games.flatten() {
                    if let Ok(slots) = fs::read_dir(g.path()) {
                        for s in slots.flatten() {
                            if s.file_name().to_string_lossy().ends_with(".json") {
                                total += 1;
                            }
                        }
                    }
                }
            }
        }
        total
    }

    pub fn total_save_count(&self) -> usize {
        self.cached_count.load(Ordering::Relaxed)
    }

    pub fn slot_mutex(&self, namespace: &str, game_id: &str, slot: &str) -> Arc<Mutex<()>> {
        let key = format!(
            "{}/{}/{}",
            normalize_save_id(namespace),
            normalize_save_id(game_id),
            normalize_save_id(slot)
        );
        let mut map = self.slot_locks.lock();
        if map.len() > 512 {
            map.retain(|_, v| Arc::strong_count(v) > 1);
        }
        map.entry(key)
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    fn validate_ids(namespace: &str, game_id: &str, slot: &str) -> Result<(), StorageError> {
        if !is_valid_object_id(namespace)
            || !is_valid_object_id(game_id)
            || !is_valid_object_id(slot)
        {
            return Err(StorageError::InvalidIdentifier(format!(
                "{namespace}:{game_id}:{slot}"
            )));
        }
        Ok(())
    }

    fn slot_file_path_inner(
        &self,
        namespace: &str,
        game_id: &str,
        slot: &str,
        create_dirs: bool,
    ) -> Result<Option<PathBuf>, StorageError> {
        let ns = normalize_save_id(namespace);
        let gid = normalize_save_id(game_id);
        let sl = normalize_save_id(slot);
        Self::validate_ids(&ns, &gid, &sl)?;
        let saves_root = self.root_dir.join("saves");
        verify_dir_no_symlink(&saves_root)?;
        let ns_dir = saves_root.join(&ns);
        verify_dir_no_symlink(&ns_dir)?;
        let dir = ns_dir.join(&gid);
        verify_dir_no_symlink(&dir)?;
        if create_dirs {
            fs::create_dir_all(&dir).map_err(|e| StorageError::Io(e.to_string()))?;
        } else if !dir.is_dir() {
            return Ok(None);
        }
        let file_path = dir.join(format!("{sl}.json"));
        verify_dir_no_symlink(&file_path)?;
        Ok(Some(file_path))
    }

    fn slot_file_path(
        &self,
        namespace: &str,
        game_id: &str,
        slot: &str,
    ) -> Result<PathBuf, StorageError> {
        self.slot_file_path_inner(namespace, game_id, slot, true)?
            .ok_or_else(|| StorageError::Io("save_directory_unavailable".into()))
    }

    pub fn conflict_dir(&self, namespace: &str, game_id: &str) -> Result<PathBuf, StorageError> {
        if !is_valid_object_id(namespace) || !is_valid_object_id(game_id) {
            return Err(StorageError::InvalidIdentifier(format!(
                "{namespace}:{game_id}"
            )));
        }
        let dir = self
            .root_dir
            .join("save_conflicts")
            .join(namespace)
            .join(game_id);
        verify_dir_no_symlink(&dir)?;
        fs::create_dir_all(&dir).map_err(|e| StorageError::Io(e.to_string()))?;
        Ok(dir)
    }

    fn read_save_from_verified_path(
        path: &Path,
        ns: &str,
        gid: &str,
        sl: &str,
    ) -> Result<(bool, Option<SaveSlotRecord>), StorageError> {
        let raw = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((false, None)),
            Err(e) => return Err(StorageError::Io(e.to_string())),
        };
        let record: SaveSlotRecord =
            serde_json::from_slice(&raw).map_err(|e| StorageError::Io(e.to_string()))?;
        if normalize_save_id(&record.namespace) != ns
            || normalize_save_id(&record.game_id) != gid
            || normalize_save_id(&record.slot) != sl
        {
            return Err(StorageError::InvalidIdentifier(
                "save_record_identity_mismatch".into(),
            ));
        }
        Ok((true, Some(record)))
    }

    pub fn read_save(
        &self,
        namespace: &str,
        game_id: &str,
        slot: &str,
    ) -> Result<Option<SaveSlotRecord>, StorageError> {
        let ns = normalize_save_id(namespace);
        let gid = normalize_save_id(game_id);
        let sl = normalize_save_id(slot);
        let Some(path) = self.slot_file_path_inner(&ns, &gid, &sl, false)? else {
            return Ok(None);
        };
        let (_, rec) = Self::read_save_from_verified_path(&path, &ns, &gid, &sl)?;
        Ok(rec)
    }

    /// 写入本地存档：在已登录命名空间保持 `base_remote_revision` 不漂移，仅递增 `local_generation`；在访客模式同时递增本地 `revision`。
    pub fn stage_local_write(
        &self,
        storage: &DiskStorageManager,
        namespace: &str,
        game_id: &str,
        slot: &str,
        client_platform: &str,
        data: serde_json::Value,
        has_cloud_session: bool,
    ) -> Result<(SaveSlotRecord, u64), StorageError> {
        let ns = normalize_save_id(namespace);
        let gid = normalize_save_id(game_id);
        let sl = normalize_save_id(slot);
        let path = self.slot_file_path(&ns, &gid, &sl)?;
        let payload_bytes =
            serde_json::to_vec(&data).map_err(|e| StorageError::Io(e.to_string()))?;
        if payload_bytes.is_empty() || payload_bytes.len() > 2 * 1024 * 1024 {
            return Err(StorageError::SavePayloadTooLarge(payload_bytes.len()));
        }
        let (existed, current) = Self::read_save_from_verified_path(&path, &ns, &gid, &sl)?;
        let base_remote_revision = current.as_ref().map(|r| r.revision).unwrap_or(0);
        let prev_gen = current.as_ref().map(|r| r.local_generation).unwrap_or(0);
        let next_gen = prev_gen + 1;

        let record = SaveSlotRecord {
            namespace: ns,
            game_id: gid,
            slot: sl,
            revision: if has_cloud_session {
                base_remote_revision
            } else {
                base_remote_revision + 1
            },
            local_generation: next_gen,
            sha256: hex::encode(Sha256::digest(&payload_bytes)),
            size: payload_bytes.len(),
            client_platform: client_platform.to_string(),
            updated_at_ms: now_ms(),
            dirty_for_cloud: has_cloud_session,
            sync_state: if has_cloud_session {
                SaveSyncState::PendingCloud
            } else {
                SaveSyncState::LocalGuest
            },
            data,
        };
        self.atomic_write_record(storage, &path, &record)?;
        if !existed {
            self.cached_count.fetch_add(1, Ordering::Relaxed);
        }
        Ok((record, base_remote_revision))
    }

    /// 仅当磁盘上的 `local_generation` 仍等于发起该次云推送时的 `expected_local_gen` 时才提交云端 ACK，防止慢回包倒退新进度。
    pub fn commit_cloud_ack_cas(
        &self,
        storage: &DiskStorageManager,
        namespace: &str,
        expected_local_gen: u64,
        remote_revision: u64,
        remote_updated_at: u64,
        game_id: &str,
        slot: &str,
    ) -> Result<Option<SaveSlotRecord>, StorageError> {
        let ns = normalize_save_id(namespace);
        let gid = normalize_save_id(game_id);
        let sl = normalize_save_id(slot);
        let path = self.slot_file_path(&ns, &gid, &sl)?;
        let (_, Some(mut cur)) = Self::read_save_from_verified_path(&path, &ns, &gid, &sl)? else {
            return Ok(None);
        };
        if cur.local_generation != expected_local_gen {
            return Ok(None);
        }
        cur.revision = remote_revision;
        if remote_updated_at > 0 {
            cur.updated_at_ms = remote_updated_at;
        }
        cur.dirty_for_cloud = false;
        cur.sync_state = SaveSyncState::SyncedCloud;
        self.atomic_write_record(storage, &path, &cur)?;
        Ok(Some(cur))
    }

    /// 严格区分 `ExpectedLocalSave::Missing` 与 `Generation(n)`：若读档在途期间玩家完成了本地首存，绝不覆盖新档！
    pub fn apply_remote_authoritative_cas(
        &self,
        storage: &DiskStorageManager,
        namespace: &str,
        expected_local: ExpectedLocalSave,
        mut authoritative: SaveSlotRecord,
        force_conflict_backup: bool,
    ) -> Result<Option<SaveSlotRecord>, StorageError> {
        let ns = normalize_save_id(namespace);
        let gid = normalize_save_id(&authoritative.game_id);
        let sl = normalize_save_id(&authoritative.slot);
        let path = self.slot_file_path(&ns, &gid, &sl)?;
        let (existed, current) = Self::read_save_from_verified_path(&path, &ns, &gid, &sl)?;

        let cas_matches = match (expected_local, current.as_ref()) {
            (ExpectedLocalSave::Missing, None) => true,
            (ExpectedLocalSave::Generation(exp_gen), Some(cur)) => cur.local_generation == exp_gen,
            _ => false,
        };
        if !cas_matches {
            return Ok(None);
        }

        let need_backup =
            force_conflict_backup || current.as_ref().map(|c| c.dirty_for_cloud).unwrap_or(false);
        let mut backup_name: Option<String> = None;
        if need_backup {
            if let Some(cur) = current.as_ref() {
                let cdir = self.conflict_dir(&ns, &gid)?;
                let fname = format!(
                    "{sl}-{}-gen{}.conflict.json",
                    now_ms(),
                    cur.local_generation
                );
                let cpath = cdir.join(&fname);
                let tmp = storage.next_unique_tmp_path("save-conflict");
                let raw =
                    serde_json::to_vec_pretty(cur).map_err(|e| StorageError::Io(e.to_string()))?;
                fs::write(&tmp, raw).map_err(|e| StorageError::Io(e.to_string()))?;
                fs::rename(&tmp, &cpath).map_err(|e| StorageError::Io(e.to_string()))?;
                backup_name = Some(fname);
            }
        }

        let next_gen = current
            .as_ref()
            .map(|c| c.local_generation + 1)
            .unwrap_or(1);
        authoritative.namespace = ns;
        authoritative.game_id = gid;
        authoritative.slot = sl;
        authoritative.local_generation = next_gen;
        authoritative.dirty_for_cloud = false;
        authoritative.sync_state = match backup_name {
            Some(file) => SaveSyncState::ConflictBackedUp { backup_file: file },
            None => SaveSyncState::SyncedCloud,
        };
        self.atomic_write_record(storage, &path, &authoritative)?;
        if !existed {
            self.cached_count.fetch_add(1, Ordering::Relaxed);
        }
        Ok(Some(authoritative))
    }

    fn atomic_write_record(
        &self,
        storage: &DiskStorageManager,
        dst: &Path,
        record: &SaveSlotRecord,
    ) -> Result<(), StorageError> {
        let encoded = serde_json::to_vec(record).map_err(|e| StorageError::Io(e.to_string()))?;
        let tmp = storage.next_unique_tmp_path("save-slot");
        fs::write(&tmp, encoded).map_err(|e| StorageError::Io(e.to_string()))?;
        if let Err(e) = fs::rename(&tmp, dst) {
            let _ = fs::remove_file(&tmp);
            return Err(StorageError::Io(e.to_string()));
        }
        Ok(())
    }

    pub fn list_saves(
        &self,
        namespace: &str,
        game_id: &str,
    ) -> Result<Vec<SaveSlotRecord>, StorageError> {
        let ns = normalize_save_id(namespace);
        let gid = normalize_save_id(game_id);
        if !is_valid_object_id(&ns) || !is_valid_object_id(&gid) {
            return Err(StorageError::InvalidIdentifier(format!("{ns}:{gid}")));
        }
        let dir = self.root_dir.join("saves").join(&ns).join(&gid);
        verify_dir_no_symlink(&dir)?;
        if !dir.is_dir() {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        for entry in fs::read_dir(&dir).map_err(|e| StorageError::Io(e.to_string()))? {
            let entry = entry.map_err(|e| StorageError::Io(e.to_string()))?;
            verify_dir_no_symlink(&entry.path())?;
            let name = entry.file_name().to_string_lossy().to_string();
            if !name.ends_with(".json") {
                continue;
            }
            if let Ok(raw) = fs::read(entry.path()) {
                if let Ok(rec) = serde_json::from_slice::<SaveSlotRecord>(&raw) {
                    if normalize_save_id(&rec.namespace) == ns
                        && normalize_save_id(&rec.game_id) == gid
                    {
                        out.push(rec);
                    }
                }
            }
        }
        out.sort_by(|a, b| a.slot.cmp(&b.slot));
        Ok(out)
    }

    pub fn delete_local_save(
        &self,
        namespace: &str,
        game_id: &str,
        slot: &str,
    ) -> Result<Option<SaveSlotRecord>, StorageError> {
        let ns = normalize_save_id(namespace);
        let gid = normalize_save_id(game_id);
        let sl = normalize_save_id(slot);
        let Some(path) = self.slot_file_path_inner(&ns, &gid, &sl, false)? else {
            return Ok(None);
        };
        let (existed, prior) = Self::read_save_from_verified_path(&path, &ns, &gid, &sl)?;
        if !existed {
            return Ok(None);
        }
        fs::remove_file(&path).map_err(|e| StorageError::Io(e.to_string()))?;
        let _ = self
            .cached_count
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |c| {
                Some(c.saturating_sub(1))
            });
        Ok(prior)
    }

    pub fn list_conflict_backups(
        &self,
        namespace: &str,
        game_id: &str,
    ) -> Result<Vec<PathBuf>, StorageError> {
        let ns = normalize_save_id(namespace);
        let gid = normalize_save_id(game_id);
        let dir = self.root_dir.join("save_conflicts").join(&ns).join(&gid);
        verify_dir_no_symlink(&dir)?;
        if !dir.is_dir() {
            return Ok(Vec::new());
        }
        let mut files = Vec::new();
        for e in fs::read_dir(&dir).map_err(|e| StorageError::Io(e.to_string()))? {
            let e = e.map_err(|e| StorageError::Io(e.to_string()))?;
            if e.path().is_file() {
                files.push(e.path());
            }
        }
        files.sort();
        Ok(files)
    }
}
