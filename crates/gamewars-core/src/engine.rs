//! `GameWarsEngine` 控制面：状态机协调、单局启动票据签发、OAuth2 单次事务核验与本地样本导入。
mod catalog;
mod prewarm;
mod status;

use crate::auth::{
    csprng_hex_nonce, verify_oauth_callback_url, AuthSession, PendingOAuthTransaction,
    PkceChallenge, DEFAULT_GAMEWARS_ORIGIN, DEFAULT_NACCOUNT_ISSUER, DEFAULT_NATIVE_CLIENT_ID,
};
use crate::auth_loopback::{open_system_browser, LoopbackOAuthListener};
use crate::cloud::{CloudError, GameWarsCloudClient};
pub use crate::engine_io::{parse_single_http_range, VfsResponse};
use crate::feed::{FeedCatalogEntry, FeedGameItem, FeedSnapshot, SwipeFeedMachine};
use crate::manifest::is_valid_object_id;
use crate::saves::{derive_save_namespace, AccountSaveStore};
use crate::scheduler::{SchedulerNotifier, ZeroStutterScheduler};
use crate::storage::{CacheStats, DiskStorageManager, StorageError};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineStatusSnapshot<Catalog = Vec<FeedCatalogEntry>> {
    pub api_origin: String,
    pub platform: String,
    pub authenticated_principal: Option<String>,
    pub auth_generation: u64,
    pub save_namespace: String,
    pub play_mode_io_locked: bool,
    pub cache: CacheStats,
    pub feed: FeedSnapshot,
    pub catalog: Catalog,
}

pub type IpcStatusSnapshot = EngineStatusSnapshot<Arc<[FeedCatalogEntry]>>;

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
    #[error("未授权的游戏版本: {0}")]
    UnauthorizedPublication(String),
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

pub(crate) use catalog::RegisteredGameFiles;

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
    pub(crate) scheduler_notifier: Arc<SchedulerNotifier>,
    pub(crate) control: Arc<Mutex<ControlState>>,
    pub(crate) inflight_fetches: Arc<Mutex<BTreeMap<String, Arc<crate::engine_io::AssetFlight>>>>,
    pub(crate) play_io_circuit_breaker: Arc<AtomicBool>,
    // 在控制锁内、变更可交付性之前递增；读者仅在发生竞争时才回锁判别具体原因。
    pub(crate) delivery_epoch: Arc<AtomicU64>,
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
            scheduler_notifier: Arc::new(SchedulerNotifier::new()),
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
            delivery_epoch: Arc::new(AtomicU64::new(1)),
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

    fn advance_feed_locked(&self, ctrl: &mut ControlState) {
        // 与 VFS 的无锁交付检查同步。先失效，再经调度锁切代，避免 P0 检查与入睡之间丢失唤醒。
        self.delivery_epoch.fetch_add(1, Ordering::Release);
        ctrl.feed_generation += 1;
        self.unwind_active_play_locked(ctrl);
        self.scheduler_notifier.notify_all_p0();
    }

    pub fn set_api_origin(&self, origin: String) -> Result<(), EngineError> {
        let next_client = GameWarsCloudClient::try_new(&origin)?;
        let mut ctrl = self.control.lock();
        if ctrl.api_client.origin() != next_client.origin() {
            self.advance_feed_locked(&mut ctrl);
            ctrl.api_client = next_client;
            ctrl.auth_generation += 1;
            ctrl.next_oauth_attempt += 1;
            ctrl.session = None;
            ctrl.pending_oauth = None;
            ctrl.manifests.clear();
            ctrl.local_publications.clear();
            ctrl.revoked_publications.clear();
            ctrl.last_feed_etag = None;
            ctrl.feed.replace_items(Vec::new());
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
        self.delivery_epoch.fetch_add(1, Ordering::Release);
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
        let listener = LoopbackOAuthListener::bind_default().map_err(EngineError::InvalidInput)?;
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
        self.delivery_epoch.fetch_add(1, Ordering::Release);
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

    fn resume_card_io(&self, ctrl: &mut ControlState) {
        self.unlock_feed_io();
        self.enqueue_current_card_prewarm_locked(ctrl);
    }

    pub fn jump_to_publication(&self, publication_id: &str) -> bool {
        let mut ctrl = self.control.lock();
        if !is_valid_object_id(publication_id) || ctrl.revoked_publications.contains(publication_id)
        {
            return false;
        }
        // 同卡复选不能让有限预热预算反复花在入口上；队列耗尽后仍允许补缺或重试。
        if !ctrl.feed.is_playing()
            && ctrl
                .feed
                .current_game()
                .is_some_and(|item| item.publication_id == publication_id)
            && self.scheduler.lock().has_pending_card_jobs()
        {
            return true;
        }
        if !ctrl.feed.select_publication(publication_id) {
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
        let changed = ctrl.feed.clip_index() != index;
        if ctrl.feed.select_clip_index(index)
            && (changed || !self.scheduler.lock().has_pending_card_jobs())
        {
            self.enqueue_current_card_prewarm_locked(&mut ctrl);
        }
        ctrl.feed.snapshot()
    }

    pub fn enter_play(&self, full_campaign: bool) -> FeedSnapshot {
        self.begin_play(full_campaign).feed.snapshot()
    }

    fn begin_play(&self, full_campaign: bool) -> parking_lot::MutexGuard<'_, ControlState> {
        let (Ok(nonce), Ok(boot_token)) = (csprng_hex_nonce(8), csprng_hex_nonce(16)) else {
            return self.control.lock();
        };
        let mut ctrl = self.control.lock();
        let auth_gen = ctrl.auth_generation;
        let principal = ctrl.session.as_ref().map(|s| s.principal.as_str());
        let save_ns = derive_save_namespace(ctrl.api_client.origin(), principal);
        if let Some(publication_id) = ctrl
            .feed
            .start_play(full_campaign, &nonce, boot_token, auth_gen, save_ns)
            .map(|ticket| ticket.publication_id.clone())
        {
            self.play_io_circuit_breaker.store(true, Ordering::Release);
            self.scheduler.lock().enter_play_mode();
            let hashes = ctrl
                .manifests
                .get(&publication_id)
                .map(RegisteredGameFiles::play_pins)
                .unwrap_or_default();
            self.storage.activate_play_pins(publication_id, hashes);
        }
        ctrl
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
        self.finish_play(expected_session_id).feed.snapshot()
    }

    fn finish_play(
        &self,
        expected_session_id: Option<&str>,
    ) -> parking_lot::MutexGuard<'_, ControlState> {
        let mut ctrl = self.control.lock();
        if ctrl.feed.exit_play_if_session(expected_session_id) {
            self.resume_card_io(&mut ctrl);
        }
        ctrl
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
        self.delivery_epoch.fetch_add(1, Ordering::Release);
        self.scheduler_notifier.notify_all_p0();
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
}
