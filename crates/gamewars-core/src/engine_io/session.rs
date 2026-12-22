//! 会话绑定、存档 CAS 与创作者操作。
use crate::cloud::{CloudError, UploadVersionReceipt};
use crate::engine::{EngineError, GameWarsEngine};
use crate::saves::{derive_save_namespace, ExpectedLocalSave, SaveSlotRecord, SaveSyncState};
use std::path::{Path, PathBuf};

impl GameWarsEngine {
    fn verify_bound_session_ticket(
        &self,
        session_id: &str,
    ) -> Result<
        (
            String,
            String,
            bool,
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
        let is_local_pub = ctrl.local_publications.contains(&ticket.publication_id);
        Ok((
            ticket.save_namespace.clone(),
            ticket.game_id.clone(),
            is_local_pub,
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
        let (namespace, game_id, _is_local_pub, auth_gen, bearer_opt, client) =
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
        let (namespace, game_id, _is_local_pub, auth_gen, bearer_opt, client) =
            self.verify_bound_session_ticket(session_id)?;
        self.load_slot_with_bound_auth(
            Some(session_id),
            &namespace,
            &game_id,
            auth_gen,
            bearer_opt,
            client,
            slot,
            true,
        )
    }

    /// 专供 `gamewars:sdk-hello` 首帧握手使用的本地优先读档：
    /// 零网络阻塞返回本地持久化存档（<1ms），并在后台异步以 CAS 拉取云端更新，
    /// 避免慢网/离线时触发 4.5s/6.0s 启动超时看门狗。
    pub fn load_session_slot_bootstrap(
        &self,
        session_id: &str,
        slot: &str,
    ) -> Result<Option<SaveSlotRecord>, EngineError> {
        let (namespace, game_id, is_local_pub, auth_gen, bearer_opt, client) =
            self.verify_bound_session_ticket(session_id)?;
        let local = self.load_slot_with_bound_auth(
            Some(session_id),
            &namespace,
            &game_id,
            auth_gen,
            None,
            client.clone(),
            slot,
            false,
        )?;
        // 远端已上架游戏在已登录状态下，后台静默拉取最新云存档以刷新本地仓，绝不阻塞首帧渲染。
        if !is_local_pub {
            if let Some(bearer) = bearer_opt {
                let engine = self.clone();
                let sid = session_id.to_string();
                let ns = namespace;
                let gid = game_id;
                let sl = slot.to_string();
                let _ = std::thread::Builder::new()
                    .name("gw-save-refresh".into())
                    .spawn(move || {
                        let _ = engine.load_slot_with_bound_auth(
                            Some(&sid),
                            &ns,
                            &gid,
                            auth_gen,
                            Some(bearer),
                            client,
                            &sl,
                            true,
                        );
                    });
            }
        }
        Ok(local)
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
                data,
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
            &staged.data,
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
            None, &namespace, game_id, auth_gen, bearer_opt, client, slot, true,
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
        sync_remote: bool,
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

        if sync_remote {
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
        let (namespace, game_id, _, _, _, _) = self.verify_bound_session_ticket(session_id)?;
        Ok(self.saves.list_saves(&namespace, &game_id)?)
    }

    pub fn delete_session_slot(&self, session_id: &str, slot: &str) -> Result<bool, EngineError> {
        let (namespace, game_id, _, auth_gen, bearer_opt, client) =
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
