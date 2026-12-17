//! `GameWarsEngine` 控制面：状态机协调、单局启动票据签发、OAuth2 单次事务核验与本地样本导入。

use crate::auth::{
    csprng_hex_nonce, verify_oauth_callback_url, AuthSession, PendingOAuthTransaction,
    PkceChallenge, DEFAULT_GAMEWARS_ORIGIN, DEFAULT_NACCOUNT_ISSUER, DEFAULT_NATIVE_CLIENT_ID,
};
use crate::auth_loopback::{open_system_browser, LoopbackOAuthListener};
use crate::cloud::{CloudError, FeedFetchOutcome, GameWarsCloudClient};
pub use crate::engine_io::{parse_single_http_range, VfsResponse};
use crate::feed::{
    ClipKindTag, FeedCatalogEntry, FeedClipCard, FeedGameItem, FeedSnapshot, SwipeFeedMachine,
};
use crate::manifest::{is_valid_object_id, pack_game_directory};
use crate::saves::{derive_save_namespace, AccountSaveStore};
use crate::scheduler::{IoJob, IoPriority, SchedulerPermit, ZeroStutterScheduler};
use crate::storage::{CacheStats, DiskStorageManager, StorageError};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineStatusSnapshot {
    pub api_origin: String,
    pub platform: String,
    pub authenticated_principal: Option<String>,
    pub auth_generation: u64,
    pub save_namespace: String,
    pub play_mode_io_locked: bool,
    pub cache: CacheStats,
    pub feed: FeedSnapshot,
    pub catalog: Vec<FeedCatalogEntry>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PublicationAccess {
    Authorized,
    Revoked,
    Unauthorized,
}

#[derive(Debug, Error)]
pub enum EngineError {
    #[error(transparent)]
    Storage(#[from] StorageError),
    #[error(transparent)]
    Cloud(#[from] CloudError),
    #[error("文件未找到: {0}")]
    NotFound(String),
    #[error("游戏版本已下架撤销: {0}")]
    PublicationRevoked(String),
    #[error("游戏单局会话或所属身份已失效: {0}")]
    SessionRevoked(String),
    #[error("Range 请求越界（资源总长 {total_size} bytes）")]
    RangeNotSatisfiable { total_size: u64 },
    #[error("回源完整性校验失败: {0}")]
    IntegrityViolation(String),
    #[error("参数或路径非法: {0}")]
    InvalidInput(String),
}

#[derive(Debug, Clone, Default)]
pub(crate) struct RegisteredGameFiles {
    pub(crate) files: BTreeMap<String, (String, Option<u64>)>,
    pub(crate) trusted_manifest: bool,
}

pub(crate) struct ControlState {
    pub(crate) api_client: GameWarsCloudClient,
    pub(crate) auth_generation: u64,
    pub(crate) next_oauth_attempt: u64,
    pub(crate) session: Option<AuthSession>,
    pub(crate) pending_oauth: Option<PendingOAuthTransaction>,
    pub(crate) feed_generation: u64,
    pub(crate) feed: SwipeFeedMachine,
    pub(crate) manifests: BTreeMap<String, RegisteredGameFiles>,
    pub(crate) local_publications: BTreeSet<String>,
    pub(crate) revoked_publications: BTreeSet<String>,
    pub(crate) last_feed_etag: Option<(String, String)>,
    pub(crate) next_job_id: u64,
}

#[derive(Clone)]
pub struct GameWarsEngine {
    pub(crate) platform: String,
    pub(crate) storage: Arc<DiskStorageManager>,
    pub(crate) saves: Arc<AccountSaveStore>,
    pub(crate) scheduler: Arc<Mutex<ZeroStutterScheduler>>,
    pub(crate) control: Arc<Mutex<ControlState>>,
    pub(crate) inflight_fetches: Arc<Mutex<BTreeMap<String, Arc<Mutex<()>>>>>,
    pub(crate) play_io_circuit_breaker: Arc<AtomicBool>,
}

impl GameWarsEngine {
    pub fn new(
        data_dir: impl AsRef<Path>,
        quota_bytes: u64,
        platform: impl Into<String>,
        api_origin: Option<String>,
    ) -> Result<Self, EngineError> {
        let dir = data_dir.as_ref();
        let storage = Arc::new(DiskStorageManager::open(dir, quota_bytes)?);
        let saves = Arc::new(AccountSaveStore::open(dir)?);
        let origin = api_origin
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_GAMEWARS_ORIGIN.to_string());
        let api_client = GameWarsCloudClient::try_new(&origin)?;

        Ok(Self {
            platform: platform.into(),
            storage,
            saves,
            scheduler: Arc::new(Mutex::new(ZeroStutterScheduler::new(4))),
            control: Arc::new(Mutex::new(ControlState {
                api_client,
                auth_generation: 1,
                next_oauth_attempt: 1,
                session: None,
                pending_oauth: None,
                feed_generation: 1,
                feed: SwipeFeedMachine::new(Vec::new()),
                manifests: BTreeMap::new(),
                local_publications: BTreeSet::new(),
                revoked_publications: BTreeSet::new(),
                last_feed_etag: None,
                next_job_id: 1,
            })),
            inflight_fetches: Arc::new(Mutex::new(BTreeMap::new())),
            play_io_circuit_breaker: Arc::new(AtomicBool::new(false)),
        })
    }

    pub fn is_play_io_locked(&self) -> bool {
        self.play_io_circuit_breaker.load(Ordering::Acquire)
    }

    pub(crate) fn unwind_active_play_locked(&self, ctrl: &mut ControlState) {
        self.unlock_feed_io();
        ctrl.feed.exit_play_to_feed();
    }

    fn unlock_feed_io(&self) {
        self.play_io_circuit_breaker.store(false, Ordering::Release);
        self.scheduler.lock().return_to_feed_mode();
        self.storage.clear_pins();
    }

    pub(crate) fn current_auth_context(
        &self,
    ) -> (String, Option<(String, String, u64)>, GameWarsCloudClient) {
        let ctrl = self.control.lock();
        let origin = ctrl.api_client.origin().to_string();
        let sess = ctrl.session.as_ref().map(|s| {
            (
                s.principal.clone(),
                s.access_token.clone(),
                ctrl.auth_generation,
            )
        });
        let ns = derive_save_namespace(&origin, sess.as_ref().map(|(p, _, _)| p.as_str()));
        (ns, sess, ctrl.api_client.clone())
    }

    pub fn set_api_origin(&self, origin: String) -> Result<(), EngineError> {
        let next_client = GameWarsCloudClient::try_new(&origin)?;
        let mut ctrl = self.control.lock();
        if ctrl.api_client.origin() != next_client.origin() {
            ctrl.api_client = next_client;
            ctrl.auth_generation += 1;
            ctrl.next_oauth_attempt += 1;
            ctrl.feed_generation += 1;
            ctrl.session = None;
            ctrl.pending_oauth = None;
            ctrl.manifests.clear();
            ctrl.local_publications.clear();
            ctrl.revoked_publications.clear();
            ctrl.last_feed_etag = None;
            ctrl.feed.replace_items(Vec::new());
            self.unwind_active_play_locked(&mut ctrl);
        }
        Ok(())
    }

    pub fn start_naccount_pkce(
        &self,
        issuer: Option<&str>,
        client_id: &str,
        redirect_uri: &str,
    ) -> Result<PkceChallenge, EngineError> {
        let iss = issuer
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(DEFAULT_NACCOUNT_ISSUER);
        let (challenge, mut tx) = PkceChallenge::start_transaction(iss, client_id, redirect_uri)
            .map_err(EngineError::InvalidInput)?;
        let mut ctrl = self.control.lock();
        let attempt = ctrl.next_oauth_attempt;
        ctrl.next_oauth_attempt += 1;
        tx.attempt_id = attempt;
        tx.expected_auth_generation = ctrl.auth_generation;
        tx.expected_api_origin = ctrl.api_client.origin().to_string();
        ctrl.pending_oauth = Some(tx);
        Ok(challenge)
    }

    /// 先只读校验 `redirect_uri + state`（防止无关外部回调消耗有效登录事务），
    /// 通过后再原子消费事务；网络兑换返回后严格校验 `auth_generation` 与 `api_origin` 未变才提交身份并撤销旧局票据。
    pub fn complete_oauth_callback(&self, callback_url: &str) -> Result<String, EngineError> {
        let (tx, code, client) = {
            let mut ctrl = self.control.lock();
            let Some(peeked) = ctrl.pending_oauth.as_ref() else {
                return Err(EngineError::InvalidInput(
                    "NO_PENDING_OAUTH_TRANSACTION".into(),
                ));
            };
            let verified_code = verify_oauth_callback_url(callback_url, peeked)
                .map_err(EngineError::InvalidInput)?;
            let claimed = ctrl.pending_oauth.take().unwrap();
            (claimed, verified_code, ctrl.api_client.clone())
        };
        let access_token = client.exchange_oauth_code(&tx, &code)?;
        let principal = client.verify_identity(&access_token)?;

        let mut ctrl = self.control.lock();
        if ctrl.auth_generation != tx.expected_auth_generation
            || ctrl.api_client.origin() != tx.expected_api_origin
            || ctrl.next_oauth_attempt != tx.attempt_id + 1
        {
            return Err(EngineError::SessionRevoked(
                "OAUTH_ATTEMPT_SUPERSEDED".into(),
            ));
        }
        self.unwind_active_play_locked(&mut ctrl);
        ctrl.auth_generation += 1;
        let gen = ctrl.auth_generation;
        ctrl.session = Some(AuthSession {
            principal: principal.clone(),
            access_token,
            issuer: tx.issuer,
            client_id: tx.client_id,
            generation: gen,
        });
        Ok(principal)
    }

    /// 绑定本地 `127.0.0.1:43821` 单次回调端口，生成 S256 PKCE 事务并唤起系统默认浏览器完成 NAccount 登录。
    pub fn browser_login_naccount(
        &self,
        issuer: Option<&str>,
        client_id: Option<&str>,
        timeout: std::time::Duration,
    ) -> Result<String, EngineError> {
        let listener =
            LoopbackOAuthListener::bind_default().map_err(EngineError::InvalidInput)?;
        let cid = client_id
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(DEFAULT_NATIVE_CLIENT_ID);
        let pkce = self.start_naccount_pkce(issuer, cid, listener.redirect_uri())?;
        open_system_browser(&pkce.authorize_url).map_err(EngineError::InvalidInput)?;
        let callback_url = listener
            .wait_for_callback(timeout)
            .map_err(EngineError::InvalidInput)?;
        self.complete_oauth_callback(&callback_url)
    }

    pub fn set_bearer_token(
        &self,
        token: String,
        verify_remote: bool,
    ) -> Result<Option<String>, EngineError> {
        let trimmed = token.trim().to_string();
        if trimmed.is_empty() {
            let mut ctrl = self.control.lock();
            self.unwind_active_play_locked(&mut ctrl);
            ctrl.auth_generation += 1;
            ctrl.next_oauth_attempt += 1;
            ctrl.session = None;
            ctrl.pending_oauth = None;
            return Ok(None);
        }
        let (client, expected_origin, expected_auth_gen, attempt_id) = {
            let mut ctrl = self.control.lock();
            let attempt = ctrl.next_oauth_attempt;
            ctrl.next_oauth_attempt += 1;
            ctrl.pending_oauth = None;
            (
                ctrl.api_client.clone(),
                ctrl.api_client.origin().to_string(),
                ctrl.auth_generation,
                attempt,
            )
        };
        let principal = if verify_remote {
            client.verify_identity(&trimmed)?
        } else {
            let digest = hex::encode(Sha256::digest(trimmed.as_bytes()));
            format!("user:local_{}", &digest[..12])
        };
        let mut ctrl = self.control.lock();
        if ctrl.api_client.origin() != expected_origin
            || ctrl.auth_generation != expected_auth_gen
            || ctrl.next_oauth_attempt != attempt_id + 1
        {
            return Err(EngineError::SessionRevoked(
                "AUTH_ATTEMPT_SUPERSEDED".into(),
            ));
        }
        self.unwind_active_play_locked(&mut ctrl);
        ctrl.auth_generation += 1;
        let gen = ctrl.auth_generation;
        ctrl.session = Some(AuthSession {
            principal: principal.clone(),
            access_token: trimmed,
            issuer: DEFAULT_NACCOUNT_ISSUER.to_string(),
            client_id: "gamewars-native".to_string(),
            generation: gen,
        });
        Ok(Some(principal))
    }

    pub fn import_local_sample_dir(&self, source_dir: &Path) -> Result<FeedGameItem, EngineError> {
        let (bundle, blob_paths) = pack_game_directory(source_dir, None)
            .map_err(|e| EngineError::InvalidInput(e.to_string()))?;
        let pub_id = format!("local-{}", bundle.manifest.slug);
        let game_id = format!("game-{}", bundle.manifest.slug);
        let ver_id = format!("ver-{}-1", bundle.manifest.slug);

        self.storage.put_blobs_from_paths_batch(&blob_paths)?;

        let mut file_map = BTreeMap::new();
        for f in &bundle.files {
            file_map.insert(f.path.clone(), (f.sha256.clone(), Some(f.size)));
        }

        let mut clips = Vec::new();
        if let Some(oc) = &bundle.manifest.overview_clip {
            clips.push(FeedClipCard::overview(
                oc.title.clone(),
                oc.clip_path.clone(),
                format!("gamewars-game://localhost/{pub_id}/{}", oc.clip_path),
                oc.duration_ms,
            ));
        }
        for (idx, s) in bundle.manifest.climax_slices.iter().enumerate() {
            let preload_bytes = bundle
                .slice_summaries
                .get(idx)
                .map(|ss| ss.preload_bytes)
                .unwrap_or(0);
            clips.push(FeedClipCard::climax_slice(
                s.title.clone(),
                s.clip_path.clone(),
                format!("gamewars-game://localhost/{pub_id}/{}", s.clip_path),
                s.duration_ms,
                s.id.clone(),
                s.loadout_tags.clone(),
                s.preload_files.clone(),
                preload_bytes,
                s.preset_path.clone(),
            ));
        }

        let default_slice = bundle.manifest.climax_slices[0].id.clone();
        let item = FeedGameItem {
            publication_id: pub_id.clone(),
            game_id,
            version_id: ver_id,
            slug: bundle.manifest.slug,
            label: "v1.0.0".to_string(),
            title: bundle.manifest.title,
            summary: bundle.manifest.summary,
            orientation: bundle.manifest.orientation,
            controls: bundle.manifest.controls,
            entry_path: bundle.manifest.entry,
            total_bytes: bundle.total_bytes,
            boot_files: bundle.manifest.boot_files,
            clips,
            default_climax_slice_id: default_slice,
        };

        let mut ctrl = self.control.lock();
        ctrl.revoked_publications.remove(&pub_id);
        ctrl.local_publications.insert(pub_id.clone());
        ctrl.manifests.insert(
            pub_id,
            RegisteredGameFiles {
                files: file_map,
                trusted_manifest: true,
            },
        );
        ctrl.feed.upsert_item(item.clone());
        Ok(item)
    }

    pub fn sync_remote_feed(&self, orientation: Option<&str>) -> Result<FeedSnapshot, EngineError> {
        let orient_key = orientation.unwrap_or("").trim().to_string();
        let (client, expected_origin, expected_feed_gen, expected_play_gen, cached_etag) = {
            let ctrl = self.control.lock();
            if ctrl.feed.is_playing() {
                return Err(EngineError::SessionRevoked("FEED_SYNC_SUPERSEDED".into()));
            }
            let etag = ctrl
                .last_feed_etag
                .as_ref()
                .filter(|(k, _)| k == &orient_key)
                .map(|(_, tag)| tag.clone());
            (
                ctrl.api_client.clone(),
                ctrl.api_client.origin().to_string(),
                ctrl.feed_generation,
                ctrl.feed.play_generation(),
                etag,
            )
        };
        let outcome = client.fetch_feed_conditional(orientation, cached_etag.as_deref())?;
        let mut ctrl = self.control.lock();
        if ctrl.api_client.origin() != expected_origin
            || ctrl.feed_generation != expected_feed_gen
            || ctrl.feed.play_generation() != expected_play_gen
        {
            return Err(EngineError::SessionRevoked("FEED_SYNC_SUPERSEDED".into()));
        }
        let (fetched, next_etag) = match outcome {
            FeedFetchOutcome::NotModified => {
                return Ok(ctrl.feed.snapshot());
            }
            FeedFetchOutcome::Modified(bundle, etag) => (bundle, etag),
        };
        self.unwind_active_play_locked(&mut ctrl);
        ctrl.feed_generation += 1;
        ctrl.last_feed_etag = next_etag.map(|tag| (orient_key, tag));
        // 远端页不能覆盖显式本地导入；失败不变更目录，空页只移除远端卡。
        let local_items: Vec<_> = ctrl
            .feed
            .items()
            .iter()
            .filter(|item| ctrl.local_publications.contains(&item.publication_id))
            .cloned()
            .collect();
        let local_ids = ctrl.local_publications.clone();
        // 仅解除远端明确重新在架发布的版本撤销记录；单页缺席不是全局下架。
        let active_remote_ids: BTreeSet<String> = fetched
            .items
            .iter()
            .map(|i| i.publication_id.clone())
            .collect();
        for pub_id in &active_remote_ids {
            ctrl.revoked_publications.remove(pub_id);
        }
        ctrl.manifests
            .retain(|k, _| local_ids.contains(k) || active_remote_ids.contains(k));
        for (pub_id, auth_map) in fetched.authorized_files {
            let files = auth_map
                .into_iter()
                .map(|(p, (sha, sz))| (p, (sha, Some(sz))))
                .collect();
            ctrl.manifests.insert(
                pub_id,
                RegisteredGameFiles {
                    files,
                    trusted_manifest: true,
                },
            );
        }
        let mut items = fetched.items;
        items.extend(local_items);
        ctrl.feed.replace_items(items);
        self.enqueue_current_card_prewarm_locked(&mut ctrl);
        Ok(ctrl.feed.snapshot())
    }

    pub fn load_feed_items(&self, items: Vec<FeedGameItem>) -> FeedSnapshot {
        let mut ctrl = self.control.lock();
        self.unwind_active_play_locked(&mut ctrl);
        ctrl.feed_generation += 1;
        ctrl.last_feed_etag = None;
        ctrl.feed.replace_items(items);
        self.enqueue_current_card_prewarm_locked(&mut ctrl);
        ctrl.feed.snapshot()
    }

    pub(crate) fn enqueue_current_card_prewarm_locked(&self, ctrl: &mut ControlState) {
        let mut sched = self.scheduler.lock();
        if sched.is_play_mode_locked() {
            return;
        }
        let gen = sched.bump_background_generation();
        let (Some(item), Some(clip)) = (ctrl.feed.current_game(), ctrl.feed.current_clip()) else {
            return;
        };
        let paths = item.boot_files.iter().chain([&item.entry_path]);
        let extras = clip.preset_path.iter().chain(&clip.preload_files);
        let mut seen = BTreeSet::new();
        for p in paths.chain(extras.filter(|_| clip.kind == ClipKindTag::ClimaxSlice)) {
            if !seen.insert(p) {
                continue;
            }
            sched.enqueue(IoJob {
                id: ctrl.next_job_id,
                generation: gen,
                priority: IoPriority::P1CurrentCardPrewarm,
                key: format!("{}:{p}", item.publication_id),
                bytes: 0,
            });
            ctrl.next_job_id += 1;
        }
    }

    pub fn prewarm_step(&self, max_files: usize) -> usize {
        if self.is_play_io_locked() {
            return 0;
        }
        let mut jobs = Vec::new();
        {
            let mut sched = self.scheduler.lock();
            if sched.is_play_mode_locked() {
                return 0;
            }
            for _ in 0..max_files {
                if let Some(job) = sched.poll_next() {
                    let permit = SchedulerPermit::wrap(self.scheduler.clone(), job.priority);
                    jobs.push((job, permit));
                } else {
                    break;
                }
            }
        }
        let mut warmed = 0usize;
        for (job, _permit) in jobs {
            let stale = {
                let sched = self.scheduler.lock();
                sched.is_play_mode_locked() || job.generation != sched.background_generation()
            };
            if self.is_play_io_locked() || stale {
                break;
            }
            if let Some((pub_id, rel_path)) = job.key.split_once(':') {
                // 预热只需保证块已落盘；命中时仅查元数据，不能读出整块再立即丢弃。
                let cached_sha = {
                    let ctrl = self.control.lock();
                    if ctrl.revoked_publications.contains(pub_id) {
                        continue;
                    }
                    ctrl.manifests
                        .get(pub_id)
                        .and_then(|m| m.files.get(rel_path))
                        .map(|(sha, _)| sha.clone())
                };
                let cached = cached_sha.is_some_and(|sha| self.storage.has_blob(&sha));
                if cached || self.vfs_prewarm_only(pub_id, rel_path).is_ok() {
                    warmed += 1;
                }
            }
        }
        warmed
    }

    fn resume_card_io(&self, ctrl: &mut ControlState) {
        self.unlock_feed_io();
        self.enqueue_current_card_prewarm_locked(ctrl);
    }

    pub fn jump_to_publication(&self, publication_id: &str) -> bool {
        let mut ctrl = self.control.lock();
        if !is_valid_object_id(publication_id)
            || ctrl.revoked_publications.contains(publication_id)
            || !ctrl.feed.select_publication(publication_id)
        {
            return false;
        }
        self.resume_card_io(&mut ctrl);
        true
    }

    pub fn swipe_game(&self, delta: isize) -> FeedSnapshot {
        let mut ctrl = self.control.lock();
        let moved_or_exited = ctrl.feed.swipe_game(delta);
        if moved_or_exited && !ctrl.feed.is_playing() {
            self.resume_card_io(&mut ctrl);
        }
        ctrl.feed.snapshot()
    }

    pub fn swipe_clip(&self, delta: isize) -> FeedSnapshot {
        let mut ctrl = self.control.lock();
        if ctrl.feed.swipe_clip_horizontal(delta) {
            self.enqueue_current_card_prewarm_locked(&mut ctrl);
        }
        ctrl.feed.snapshot()
    }

    pub fn select_clip(&self, index: usize) -> FeedSnapshot {
        let mut ctrl = self.control.lock();
        if ctrl.feed.select_clip_index(index) {
            self.enqueue_current_card_prewarm_locked(&mut ctrl);
        }
        ctrl.feed.snapshot()
    }

    pub fn enter_play(&self, full_campaign: bool) -> FeedSnapshot {
        let (Ok(nonce), Ok(boot_token)) = (csprng_hex_nonce(8), csprng_hex_nonce(16)) else {
            return self.control.lock().feed.snapshot();
        };
        let mut ctrl = self.control.lock();
        let auth_gen = ctrl.auth_generation;
        let origin = ctrl.api_client.origin().to_string();
        let principal = ctrl.session.as_ref().map(|s| s.principal.as_str());
        let save_ns = derive_save_namespace(&origin, principal);
        if let Some(ticket) =
            ctrl.feed
                .enter_play(full_campaign, &nonce, boot_token, auth_gen, save_ns)
        {
            self.play_io_circuit_breaker.store(true, Ordering::Release);
            self.scheduler.lock().enter_play_mode();
            let hashes: Vec<String> = ctrl
                .manifests
                .get(&ticket.publication_id)
                .map(|reg| reg.files.values().map(|(sha, _)| sha.clone()).collect())
                .unwrap_or_default();
            self.storage
                .set_active_play_pins(ticket.publication_id, hashes);
        }
        ctrl.feed.snapshot()
    }

    pub fn mark_game_ready(&self) -> FeedSnapshot {
        self.mark_session_ready(None)
    }

    pub fn mark_session_ready(&self, session_id: Option<&str>) -> FeedSnapshot {
        let mut ctrl = self.control.lock();
        ctrl.feed.mark_game_ready(session_id);
        ctrl.feed.snapshot()
    }

    pub fn exit_play_session(&self, expected_session_id: Option<&str>) -> FeedSnapshot {
        let mut ctrl = self.control.lock();
        if ctrl.feed.exit_play_if_session(expected_session_id) {
            self.resume_card_io(&mut ctrl);
        }
        ctrl.feed.snapshot()
    }

    pub fn exit_play_to_feed(&self) -> FeedSnapshot {
        self.exit_play_session(None)
    }

    pub fn evict_unlisted_publication(&self, publication_id: &str) -> FeedSnapshot {
        let mut ctrl = self.control.lock();
        self.evict_publication_locked(&mut ctrl, publication_id)
    }

    pub(crate) fn evict_unlisted_publication_if_generation(
        &self,
        publication_id: &str,
        expected_origin: &str,
        expected_feed_gen: u64,
    ) {
        let mut ctrl = self.control.lock();
        if ctrl.api_client.origin() == expected_origin && ctrl.feed_generation == expected_feed_gen
        {
            self.evict_publication_locked(&mut ctrl, publication_id);
        }
    }

    fn evict_publication_locked(
        &self,
        ctrl: &mut ControlState,
        publication_id: &str,
    ) -> FeedSnapshot {
        ctrl.revoked_publications.insert(publication_id.to_string());
        ctrl.local_publications.remove(publication_id);
        ctrl.manifests.remove(publication_id);
        ctrl.last_feed_etag = None;
        let (_, was_current) = ctrl.feed.evict_publication(publication_id);
        if was_current {
            self.resume_card_io(ctrl);
        }
        ctrl.feed.snapshot()
    }

    pub fn publication_access(&self, publication_id: &str) -> PublicationAccess {
        if !is_valid_object_id(publication_id) {
            return PublicationAccess::Unauthorized;
        }
        let ctrl = self.control.lock();
        if ctrl.revoked_publications.contains(publication_id) {
            return PublicationAccess::Revoked;
        }
        if ctrl.feed.has_publication(publication_id) || ctrl.manifests.contains_key(publication_id)
        {
            PublicationAccess::Authorized
        } else {
            PublicationAccess::Unauthorized
        }
    }

    pub fn is_authorized_publication(&self, publication_id: &str) -> bool {
        self.publication_access(publication_id) == PublicationAccess::Authorized
    }

    pub fn status_snapshot(&self) -> EngineStatusSnapshot {
        let ctrl = self.control.lock();
        let origin = ctrl.api_client.origin().to_string();
        let principal = ctrl.session.as_ref().map(|s| s.principal.clone());
        let save_namespace = derive_save_namespace(&origin, principal.as_deref());
        EngineStatusSnapshot {
            api_origin: origin,
            platform: self.platform.clone(),
            authenticated_principal: principal,
            auth_generation: ctrl.auth_generation,
            save_namespace,
            play_mode_io_locked: self.is_play_io_locked(),
            cache: self.storage.stats(self.saves.total_save_count()),
            feed: ctrl.feed.snapshot(),
            catalog: ctrl
                .feed
                .items()
                .iter()
                .enumerate()
                .map(|(index, item)| FeedCatalogEntry::new(index, item))
                .collect(),
        }
    }
}
