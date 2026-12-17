//! `GameWarsEngine` 数据面实现：无全局锁 VFS 协议解析（Range 206 / 416、HEAD 零载荷、同块 single-flight、撤销前置拦截）
//! 与账户分仓 CAS 存档协调器。

use crate::cloud::CloudError;
use crate::cloud::UploadVersionReceipt;
use crate::engine::{EngineError, GameWarsEngine};
use crate::manifest::{content_type_for_path, is_hex64, is_safe_relative_path, is_valid_object_id};
use crate::saves::{derive_save_namespace, ExpectedLocalSave, SaveSlotRecord, SaveSyncState};
use crate::scheduler::{IoPriority, SchedulerPermit};
use crate::storage::StorageError;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VfsResponse {
    pub status: u16,
    pub content_type: String,
    pub total_size: u64,
    pub content_range: Option<String>,
    pub etag: String,
    pub from_disk_cache: bool,
    #[serde(skip)]
    pub body: Vec<u8>,
}

impl VfsResponse {
    fn file(
        sha: &str,
        content_type: String,
        total_size: u64,
        range: Option<(u64, u64)>,
        from_disk_cache: bool,
        body: Vec<u8>,
    ) -> Self {
        Self {
            status: if range.is_some() { 206 } else { 200 },
            content_type,
            total_size,
            content_range: range.map(|(start, end)| format!("bytes {start}-{end}/{total_size}")),
            etag: format!("\"{}\"", &sha[..32]),
            from_disk_cache,
            body,
        }
    }
}

pub fn parse_single_http_range(
    header: Option<&str>,
    total_size: u64,
) -> Result<Option<(u64, u64)>, EngineError> {
    let Some(raw) = header else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let Some(spec) = trimmed.strip_prefix("bytes=") else {
        return Err(EngineError::RangeNotSatisfiable { total_size });
    };
    if spec.contains(',') || total_size == 0 {
        return Err(EngineError::RangeNotSatisfiable { total_size });
    }
    let Some((left, right)) = spec.split_once('-') else {
        return Err(EngineError::RangeNotSatisfiable { total_size });
    };
    if left.is_empty() {
        let suffix: u64 = right
            .parse()
            .map_err(|_| EngineError::RangeNotSatisfiable { total_size })?;
        if suffix == 0 {
            return Err(EngineError::RangeNotSatisfiable { total_size });
        }
        let start = total_size.saturating_sub(suffix);
        Ok(Some((start, total_size - 1)))
    } else {
        let start: u64 = left
            .parse()
            .map_err(|_| EngineError::RangeNotSatisfiable { total_size })?;
        if start >= total_size {
            return Err(EngineError::RangeNotSatisfiable { total_size });
        }
        let end: u64 = if right.is_empty() {
            total_size - 1
        } else {
            let parsed_end = right
                .parse::<u64>()
                .map_err(|_| EngineError::RangeNotSatisfiable { total_size })?;
            if parsed_end < start {
                return Err(EngineError::RangeNotSatisfiable { total_size });
            }
            parsed_end.min(total_size - 1)
        };
        Ok(Some((start, end)))
    }
}

impl GameWarsEngine {
    fn single_flight_mutex(&self, key: &str) -> Arc<Mutex<()>> {
        let mut map = self.inflight_fetches.lock();
        if map.len() > 1024 {
            map.retain(|_, v| Arc::strong_count(v) > 1);
        }
        map.entry(key.to_string())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    pub fn vfs_resolve(
        &self,
        publication_id: &str,
        rel_path: &str,
        range_header: Option<&str>,
    ) -> Result<VfsResponse, EngineError> {
        self.vfs_resolve_request(publication_id, rel_path, range_header, false)
    }

    pub fn vfs_resolve_request(
        &self,
        publication_id: &str,
        rel_path: &str,
        range_header: Option<&str>,
        head_only: bool,
    ) -> Result<VfsResponse, EngineError> {
        self.vfs_resolve_inner(publication_id, rel_path, range_header, head_only, false)
    }

    pub(crate) fn vfs_prewarm_only(
        &self,
        publication_id: &str,
        rel_path: &str,
    ) -> Result<(), EngineError> {
        self.vfs_resolve_inner(publication_id, rel_path, None, false, true)
            .map(|_| ())
    }

    fn vfs_resolve_inner(
        &self,
        publication_id: &str,
        rel_path: &str,
        range_header: Option<&str>,
        head_only: bool,
        discard_body: bool,
    ) -> Result<VfsResponse, EngineError> {
        if !is_valid_object_id(publication_id) {
            return Err(EngineError::InvalidInput(publication_id.to_string()));
        }
        let clean_path = rel_path.trim_start_matches('/');
        if !is_safe_relative_path(clean_path) {
            return Err(EngineError::InvalidInput(clean_path.to_string()));
        }
        let mime = content_type_for_path(clean_path).to_string();
        let skip_payload = head_only || discard_body;

        let (known_entry, trusted_manifest, client, expected_origin, feed_gen) = {
            let ctrl = self.control.lock();
            if ctrl.revoked_publications.contains(publication_id) {
                return Err(EngineError::PublicationRevoked(publication_id.to_string()));
            }
            let reg = ctrl.manifests.get(publication_id);
            let entry = reg.and_then(|m| m.files.get(clean_path)).cloned();
            let trusted = reg.map(|m| m.trusted_manifest).unwrap_or(false);
            (
                entry,
                trusted,
                ctrl.api_client.clone(),
                ctrl.api_client.origin().to_string(),
                ctrl.feed_generation,
            )
        };

        let verify_still_deliverable = || -> Result<(), EngineError> {
            let ctrl = self.control.lock();
            if ctrl.revoked_publications.contains(publication_id) {
                return Err(EngineError::PublicationRevoked(publication_id.to_string()));
            }
            if ctrl.api_client.origin() != expected_origin || ctrl.feed_generation != feed_gen {
                return Err(EngineError::SessionRevoked(
                    "VFS_SUPERSEDED_BY_FEED_OR_ORIGIN_CHANGE".into(),
                ));
            }
            Ok(())
        };

        if let Some((ref sha, known_size)) = known_entry {
            if is_hex64(sha) {
                if let Some(total_size) = self.storage.blob_size(sha) {
                    let parsed_range = parse_single_http_range(range_header, total_size)?;
                    match self
                        .storage
                        .read_blob_slice(sha, parsed_range, skip_payload)
                    {
                        Ok(Some((bytes, total))) => {
                            verify_still_deliverable()?;
                            return Ok(VfsResponse::file(
                                sha,
                                mime,
                                total,
                                parsed_range,
                                true,
                                bytes,
                            ));
                        }
                        Err(StorageError::RangeNotSatisfiable { total_size }) => {
                            return Err(EngineError::RangeNotSatisfiable { total_size });
                        }
                        Ok(None) | Err(_) => {}
                    }
                }
                if head_only && trusted_manifest {
                    if let Some(total_size) = known_size {
                        verify_still_deliverable()?;
                        let parsed_range = parse_single_http_range(range_header, total_size)?;
                        return Ok(VfsResponse::file(
                            sha,
                            mime,
                            total_size,
                            parsed_range,
                            false,
                            Vec::new(),
                        ));
                    }
                }
            } else if trusted_manifest {
                return Err(EngineError::IntegrityViolation(format!(
                    "{clean_path}: invalid manifest sha256"
                )));
            }
        }

        if trusted_manifest && known_entry.is_none() {
            return Err(EngineError::NotFound(format!(
                "{publication_id}/{clean_path}"
            )));
        }

        // 可信清单已给出长度时，非法冷 Range 无需下载、哈希和写入整个块。
        // 缓存命中仍由上面的实际缓存长度判定，未知长度保留回源路径。
        if trusted_manifest {
            if let Some((_, Some(size))) = known_entry.as_ref() {
                verify_still_deliverable()?;
                parse_single_http_range(range_header, *size)?;
            }
        }

        let flight_key = match known_entry.as_ref().map(|(s, _)| s.as_str()) {
            Some(sha) if is_hex64(sha) => format!("{publication_id}:sha:{sha}"),
            _ => format!("{publication_id}:path:{clean_path}"),
        };
        let flight_lock = self.single_flight_mutex(&flight_key);
        let _flight_guard = flight_lock.lock();

        let recheck_sha = {
            let ctrl = self.control.lock();
            if ctrl.revoked_publications.contains(publication_id) {
                return Err(EngineError::PublicationRevoked(publication_id.to_string()));
            }
            ctrl.manifests
                .get(publication_id)
                .and_then(|m| m.files.get(clean_path))
                .map(|(s, _)| s.clone())
        };
        if let Some(ref sha) = recheck_sha {
            if let Some(total_size) = self.storage.blob_size(sha) {
                let parsed_range = parse_single_http_range(range_header, total_size)?;
                if let Some((bytes, total)) =
                    self.storage.read_blob_slice(sha, parsed_range, skip_payload)?
                {
                    verify_still_deliverable()?;
                    return Ok(VfsResponse::file(
                        sha,
                        mime,
                        total,
                        parsed_range,
                        true,
                        bytes,
                    ));
                }
            }
        }

        let _p0_permit = {
            let mut sched = self.scheduler.lock();
            if !sched.try_acquire_p0() {
                return Err(EngineError::Cloud(CloudError::Transport(
                    "VFS_CONCURRENCY_BUDGET_EXHAUSTED".into(),
                )));
            }
            SchedulerPermit::wrap(self.scheduler.clone(), IoPriority::P0ActiveGameVfs)
        };

        let tmp_path = self.storage.next_unique_tmp_path("net");
        let mut tmp_file = File::create(&tmp_path)
            .map_err(|e| EngineError::Storage(StorageError::Io(e.to_string())))?;
        let fetch_res =
            client.fetch_published_file_to_writer(publication_id, clean_path, &mut tmp_file);
        drop(tmp_file);

        let (sha, total, upstream_sha) = match fetch_res {
            Ok(res) => res,
            Err(CloudError::PublicationRevoked(reason)) => {
                let _ = fs::remove_file(&tmp_path);
                self.evict_unlisted_publication_if_generation(
                    publication_id,
                    &expected_origin,
                    feed_gen,
                );
                verify_still_deliverable()?;
                return Err(EngineError::PublicationRevoked(reason));
            }
            Err(CloudError::AssetNotFound(msg)) => {
                let _ = fs::remove_file(&tmp_path);
                return Err(EngineError::NotFound(msg));
            }
            Err(err) => {
                let _ = fs::remove_file(&tmp_path);
                return Err(EngineError::Cloud(err));
            }
        };

        if let Some((ref expected_sha, expected_size)) = known_entry {
            if &sha != expected_sha {
                let _ = fs::remove_file(&tmp_path);
                return Err(EngineError::IntegrityViolation(format!(
                    "{clean_path}: expected sha {expected_sha}, got {sha}"
                )));
            }
            if let Some(exp_sz) = expected_size {
                if total != exp_sz {
                    let _ = fs::remove_file(&tmp_path);
                    return Err(EngineError::IntegrityViolation(format!(
                        "{clean_path}: expected size {exp_sz}, got {total}"
                    )));
                }
            }
        }
        if let Some(ref hdr_sha) = upstream_sha {
            if is_hex64(hdr_sha) && hdr_sha != &sha {
                let _ = fs::remove_file(&tmp_path);
                return Err(EngineError::IntegrityViolation(format!(
                    "{clean_path}: upstream header sha mismatch"
                )));
            }
        }

        if let Err(err) = verify_still_deliverable() {
            let _ = fs::remove_file(&tmp_path);
            return Err(err);
        }
        self.storage
            .commit_verified_tmp_file(&tmp_path, &sha, total, Some(publication_id))?;
        {
            let mut ctrl = self.control.lock();
            if ctrl.revoked_publications.contains(publication_id) {
                return Err(EngineError::PublicationRevoked(publication_id.to_string()));
            }
            if ctrl.api_client.origin() != expected_origin || ctrl.feed_generation != feed_gen {
                return Err(EngineError::SessionRevoked(
                    "VFS_SUPERSEDED_BY_FEED_OR_ORIGIN_CHANGE".into(),
                ));
            }
            ctrl.manifests
                .entry(publication_id.to_string())
                .or_default()
                .files
                .insert(clean_path.to_string(), (sha.clone(), Some(total)));
        }

        let parsed_range = parse_single_http_range(range_header, total)?;
        if skip_payload {
            return Ok(VfsResponse::file(
                &sha,
                mime,
                total,
                parsed_range,
                false,
                Vec::new(),
            ));
        }
        let body = match self.storage.read_blob_slice(&sha, parsed_range, false)? {
            Some((bytes, _)) => bytes,
            None => {
                return Err(EngineError::Storage(StorageError::Io(
                    "committed_blob_missing_immediately".into(),
                )));
            }
        };
        Ok(VfsResponse::file(
            &sha,
            mime,
            total,
            parsed_range,
            false,
            body,
        ))
    }

    fn verify_bound_session_ticket(
        &self,
        session_id: &str,
    ) -> Result<
        (
            String,
            String,
            u64,
            Option<String>,
            crate::cloud::GameWarsCloudClient,
        ),
        EngineError,
    > {
        if session_id.trim().is_empty() {
            return Err(EngineError::SessionRevoked("MISSING_SESSION_ID".into()));
        }
        let ctrl = self.control.lock();
        let ticket = ctrl
            .feed
            .active_ticket()
            .filter(|t| t.session_id == session_id)
            .ok_or_else(|| EngineError::SessionRevoked("PLAY_SESSION_INACTIVE".into()))?;
        let origin = ctrl.api_client.origin().to_string();
        let cur_principal = ctrl.session.as_ref().map(|s| s.principal.as_str());
        let cur_ns = derive_save_namespace(&origin, cur_principal);
        if ctrl.auth_generation != ticket.auth_generation || cur_ns != ticket.save_namespace {
            return Err(EngineError::SessionRevoked(
                "SESSION_AUTH_GENERATION_MISMATCH".into(),
            ));
        }
        Ok((
            ticket.save_namespace.clone(),
            ticket.game_id.clone(),
            ticket.auth_generation,
            ctrl.session.as_ref().map(|s| s.access_token.clone()),
            ctrl.api_client.clone(),
        ))
    }

    /// 供游戏运行态桥调用的会话级存档接口：强制核验 `sessionId + auth_generation + save_namespace` 全链路一致。
    pub fn save_session_slot(
        &self,
        session_id: &str,
        slot: &str,
        data: serde_json::Value,
    ) -> Result<SaveSlotRecord, EngineError> {
        let (namespace, game_id, auth_gen, bearer_opt, client) =
            self.verify_bound_session_ticket(session_id)?;
        self.save_slot_with_bound_auth(
            Some(session_id),
            &namespace,
            &game_id,
            auth_gen,
            bearer_opt,
            client,
            slot,
            data,
        )
    }

    pub fn load_session_slot(
        &self,
        session_id: &str,
        slot: &str,
    ) -> Result<Option<SaveSlotRecord>, EngineError> {
        let (namespace, game_id, auth_gen, bearer_opt, client) =
            self.verify_bound_session_ticket(session_id)?;
        self.load_slot_with_bound_auth(
            Some(session_id),
            &namespace,
            &game_id,
            auth_gen,
            bearer_opt,
            client,
            slot,
        )
    }

    pub fn save_game_slot(
        &self,
        game_id: &str,
        slot: &str,
        data: serde_json::Value,
    ) -> Result<SaveSlotRecord, EngineError> {
        let (namespace, sess, client) = self.current_auth_context();
        let auth_gen = sess
            .as_ref()
            .map(|(_, _, g)| *g)
            .unwrap_or_else(|| self.control.lock().auth_generation);
        let bearer_opt = sess.map(|(_, tok, _)| tok);
        self.save_slot_with_bound_auth(
            None, &namespace, game_id, auth_gen, bearer_opt, client, slot, data,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn save_slot_with_bound_auth(
        &self,
        required_session_id: Option<&str>,
        namespace: &str,
        game_id: &str,
        auth_gen: u64,
        bearer_opt: Option<String>,
        client: crate::cloud::GameWarsCloudClient,
        slot: &str,
        data: serde_json::Value,
    ) -> Result<SaveSlotRecord, EngineError> {
        let slot_lock = self.saves.slot_mutex(namespace, game_id, slot);
        let check_session_valid = || -> Result<(), EngineError> {
            if let Some(sid) = required_session_id {
                self.verify_bound_session_ticket(sid).map(|_| ())
            } else if self.control.lock().auth_generation != auth_gen {
                Err(EngineError::SessionRevoked(
                    "AUTH_GENERATION_CHANGED".into(),
                ))
            } else {
                Ok(())
            }
        };
        let (staged, base_remote_rev) = {
            let _guard = slot_lock.lock();
            check_session_valid()?;
            let res = self.saves.stage_local_write(
                &self.storage,
                namespace,
                game_id,
                slot,
                &self.platform,
                data.clone(),
                bearer_opt.is_some(),
            )?;
            check_session_valid()?;
            res
        };

        let Some(bearer) = bearer_opt else {
            return Ok(staged);
        };

        match client.push_cloud_save_cas(
            &bearer,
            game_id,
            slot,
            base_remote_rev,
            &self.platform,
            &data,
        ) {
            Ok(ack) => {
                let _guard = slot_lock.lock();
                check_session_valid()?;
                if let Some(committed) = self.saves.commit_cloud_ack_cas(
                    &self.storage,
                    namespace,
                    staged.local_generation,
                    ack.revision,
                    ack.updated_at_ms,
                    game_id,
                    slot,
                )? {
                    return Ok(committed);
                }
                Ok(self
                    .saves
                    .read_save(namespace, game_id, slot)?
                    .unwrap_or(staged))
            }
            Err(CloudError::SaveRevisionConflict { current_revision }) => {
                let remote = client.pull_cloud_save(&bearer, game_id, slot)?;
                let _guard = slot_lock.lock();
                check_session_valid()?;
                if let Some(remote_data) = remote.data {
                    let authoritative = SaveSlotRecord {
                        namespace: namespace.to_string(),
                        game_id: game_id.to_string(),
                        slot: slot.to_string(),
                        revision: remote.revision,
                        local_generation: staged.local_generation,
                        sha256: remote.sha256.unwrap_or_default(),
                        size: remote.size,
                        client_platform: remote
                            .client_platform
                            .unwrap_or_else(|| "cloud".to_string()),
                        updated_at_ms: 0,
                        dirty_for_cloud: false,
                        sync_state: SaveSyncState::SyncedCloud,
                        data: remote_data,
                    };
                    self.saves.apply_remote_authoritative_cas(
                        &self.storage,
                        namespace,
                        ExpectedLocalSave::Generation(staged.local_generation),
                        authoritative,
                        true,
                    )?;
                }
                Err(EngineError::Cloud(CloudError::SaveRevisionConflict {
                    current_revision: remote.revision.max(current_revision),
                }))
            }
            Err(_) => {
                let _guard = slot_lock.lock();
                check_session_valid()?;
                Ok(staged)
            }
        }
    }

    pub fn load_game_slot(
        &self,
        game_id: &str,
        slot: &str,
    ) -> Result<Option<SaveSlotRecord>, EngineError> {
        let (namespace, sess, client) = self.current_auth_context();
        let auth_gen = sess
            .as_ref()
            .map(|(_, _, g)| *g)
            .unwrap_or_else(|| self.control.lock().auth_generation);
        let bearer_opt = sess.map(|(_, tok, _)| tok);
        self.load_slot_with_bound_auth(
            None, &namespace, game_id, auth_gen, bearer_opt, client, slot,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn load_slot_with_bound_auth(
        &self,
        required_session_id: Option<&str>,
        namespace: &str,
        game_id: &str,
        auth_gen: u64,
        bearer_opt: Option<String>,
        client: crate::cloud::GameWarsCloudClient,
        slot: &str,
    ) -> Result<Option<SaveSlotRecord>, EngineError> {
        let slot_lock = self.saves.slot_mutex(namespace, game_id, slot);
        let local = {
            let _guard = slot_lock.lock();
            if let Some(sid) = required_session_id {
                self.verify_bound_session_ticket(sid)?;
            }
            self.saves.read_save(namespace, game_id, slot)?
        };
        let expected_local = match local.as_ref() {
            Some(rec) => ExpectedLocalSave::Generation(rec.local_generation),
            None => ExpectedLocalSave::Missing,
        };

        if let Some(bearer) = bearer_opt {
            if let Ok(remote) = client.pull_cloud_save(&bearer, game_id, slot) {
                if let Some(sid) = required_session_id {
                    self.verify_bound_session_ticket(sid)?;
                } else if self.control.lock().auth_generation != auth_gen {
                    return Err(EngineError::SessionRevoked(
                        "AUTH_CHANGED_DURING_CLOUD_LOAD".into(),
                    ));
                }
                let local_rev = local.as_ref().map(|l| l.revision).unwrap_or(0);
                if remote.revision > local_rev {
                    if let Some(data) = remote.data {
                        let authoritative = SaveSlotRecord {
                            namespace: namespace.to_string(),
                            game_id: game_id.to_string(),
                            slot: slot.to_string(),
                            revision: remote.revision,
                            local_generation: local
                                .as_ref()
                                .map(|l| l.local_generation)
                                .unwrap_or(0),
                            sha256: remote.sha256.unwrap_or_default(),
                            size: remote.size,
                            client_platform: remote
                                .client_platform
                                .unwrap_or_else(|| "cloud".to_string()),
                            updated_at_ms: 0,
                            dirty_for_cloud: false,
                            sync_state: SaveSyncState::SyncedCloud,
                            data,
                        };
                        let _guard = slot_lock.lock();
                        if let Some(sid) = required_session_id {
                            self.verify_bound_session_ticket(sid)?;
                        } else if self.control.lock().auth_generation != auth_gen {
                            return Err(EngineError::SessionRevoked(
                                "AUTH_CHANGED_DURING_CLOUD_LOAD".into(),
                            ));
                        }
                        if let Some(applied) = self.saves.apply_remote_authoritative_cas(
                            &self.storage,
                            namespace,
                            expected_local,
                            authoritative,
                            false,
                        )? {
                            return Ok(Some(applied));
                        }
                        return Ok(self.saves.read_save(namespace, game_id, slot)?);
                    }
                }
            } else if let Some(sid) = required_session_id {
                self.verify_bound_session_ticket(sid)?;
            } else if self.control.lock().auth_generation != auth_gen {
                return Err(EngineError::SessionRevoked(
                    "AUTH_CHANGED_DURING_CLOUD_LOAD".into(),
                ));
            }
        }
        if let Some(sid) = required_session_id {
            self.verify_bound_session_ticket(sid)?;
        }
        Ok(local)
    }

    pub fn list_local_saves(&self, game_id: &str) -> Result<Vec<SaveSlotRecord>, EngineError> {
        let (namespace, _, _) = self.current_auth_context();
        Ok(self.saves.list_saves(&namespace, game_id)?)
    }

    pub fn list_session_saves(&self, session_id: &str) -> Result<Vec<SaveSlotRecord>, EngineError> {
        let (namespace, game_id, _, _, _) = self.verify_bound_session_ticket(session_id)?;
        Ok(self.saves.list_saves(&namespace, &game_id)?)
    }

    pub fn delete_session_slot(&self, session_id: &str, slot: &str) -> Result<bool, EngineError> {
        let (namespace, game_id, auth_gen, bearer_opt, client) =
            self.verify_bound_session_ticket(session_id)?;
        self.delete_slot_with_bound_auth(
            Some(session_id),
            &namespace,
            &game_id,
            auth_gen,
            bearer_opt,
            client,
            slot,
        )
    }

    pub fn delete_game_slot(&self, game_id: &str, slot: &str) -> Result<bool, EngineError> {
        let (namespace, sess, client) = self.current_auth_context();
        let auth_gen = sess
            .as_ref()
            .map(|(_, _, g)| *g)
            .unwrap_or_else(|| self.control.lock().auth_generation);
        let bearer_opt = sess.map(|(_, tok, _)| tok);
        self.delete_slot_with_bound_auth(
            None, &namespace, game_id, auth_gen, bearer_opt, client, slot,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn delete_slot_with_bound_auth(
        &self,
        required_session_id: Option<&str>,
        namespace: &str,
        game_id: &str,
        auth_gen: u64,
        bearer_opt: Option<String>,
        client: crate::cloud::GameWarsCloudClient,
        slot: &str,
    ) -> Result<bool, EngineError> {
        let slot_lock = self.saves.slot_mutex(namespace, game_id, slot);
        let check_valid = || -> Result<(), EngineError> {
            if let Some(sid) = required_session_id {
                self.verify_bound_session_ticket(sid).map(|_| ())
            } else if self.control.lock().auth_generation != auth_gen {
                Err(EngineError::SessionRevoked(
                    "AUTH_GENERATION_CHANGED".into(),
                ))
            } else {
                Ok(())
            }
        };
        let local_existed = {
            let _guard = slot_lock.lock();
            check_valid()?;
            self.saves
                .delete_local_save(namespace, game_id, slot)?
                .is_some()
        };
        let mut remote_deleted = false;
        if let Some(bearer) = bearer_opt {
            remote_deleted = client.delete_remote_save(&bearer, game_id, slot, None)?;
            check_valid()?;
        }
        Ok(local_existed || remote_deleted)
    }

    pub fn list_conflict_backups(&self, game_id: &str) -> Result<Vec<PathBuf>, EngineError> {
        let (namespace, _, _) = self.current_auth_context();
        Ok(self.saves.list_conflict_backups(&namespace, game_id)?)
    }

    pub fn clear_evictable_cache(&self) -> Result<usize, EngineError> {
        Ok(self.storage.clear_evictable_blobs()?)
    }

    pub fn set_cache_quota_bytes(&self, quota_bytes: u64) -> Result<Vec<String>, EngineError> {
        Ok(self.storage.set_quota_bytes(quota_bytes)?)
    }

    pub fn upload_creator_version(
        &self,
        game_id: &str,
        game_revision: u64,
        label: &str,
        source_dir: &Path,
    ) -> Result<UploadVersionReceipt, EngineError> {
        let (client, bearer) = {
            let ctrl = self.control.lock();
            let tok = ctrl
                .session
                .as_ref()
                .map(|s| s.access_token.clone())
                .ok_or(EngineError::Cloud(CloudError::IdentityRequired))?;
            (ctrl.api_client.clone(), tok)
        };
        Ok(client.upload_and_submit_version(&bearer, game_id, game_revision, label, source_dir)?)
    }

    pub fn auto_upload_creator_dir(
        &self,
        label: &str,
        source_dir: &Path,
    ) -> Result<UploadVersionReceipt, EngineError> {
        let (client, bearer) = {
            let ctrl = self.control.lock();
            let tok = ctrl
                .session
                .as_ref()
                .map(|s| s.access_token.clone())
                .ok_or(EngineError::Cloud(CloudError::IdentityRequired))?;
            (ctrl.api_client.clone(), tok)
        };
        Ok(client.auto_upload_and_submit_dir(&bearer, label, source_dir)?)
    }
}
