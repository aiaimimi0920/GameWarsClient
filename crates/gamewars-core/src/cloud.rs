//! GameWarsServer 与 NAccount 远端安全客户端：
//! - 严格按段（`Url::path_segments_mut`）构建 URL，禁止重定向（`redirects(0)`），附带明确连接/读取超时；
//! - 信息流拉取（`GET /v1/games/feed`）并映射为五端统一扁平 `FeedClipCard`；
//! - 有界流式分块下载（`GET /v1/games/play/:pubId/*path`），超 `32 MiB` 硬拒绝绝不静默截断，区分资源 `404` 与发布下架撤销（`410` / `PUBLICATION_UNLISTED`）；
//! - OAuth2 `code + code_verifier` 令牌兑换（`POST /oauth2/v1/token`）与 `/v1/me` 身份核验；
//! - CAS 云存档同步与 PC 创作者 1 GiB 差量去重分块上传。

use crate::auth::{validate_api_origin, PendingOAuthTransaction};
use crate::feed::{FeedClipCard, FeedGameItem};
use crate::manifest::{
    is_hex64, is_safe_relative_path, is_valid_object_id, Orientation, MAX_SINGLE_FILE_BYTES,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;
use thiserror::Error;
use url::Url;

mod assets;
pub mod creator;
pub use creator::{
    CreateGameRequest, RemoteCreatorGame, RemoteGamePublicationSummary, RemoteGameVersionSummary,
    UploadVersionReceipt,
};

#[derive(Debug, Error)]
pub enum CloudError {
    #[error("网络请求失败: {0}")]
    Transport(String),
    #[error("需要登录身份后执行此操作")]
    IdentityRequired,
    #[error("非法的网关或对象标识: {0}")]
    InvalidEndpoint(String),
    #[error("远端文件不存在: {0}")]
    AssetNotFound(String),
    #[error("该游戏版本已下架或被紧急撤销: {0}")]
    PublicationRevoked(String),
    #[error("远端分块超过 32 MiB 安全预算或为空 ({size} bytes)")]
    AssetSizeOutOfBounds { size: u64 },
    #[error("服务端拒绝请求 ({status}): {code}")]
    ApiRejected { status: u16, code: String },
    #[error("云存档 CAS 版本冲突（服务端当前 revision {current_revision}）")]
    SaveRevisionConflict { current_revision: u64 },
    #[error("响应 JSON 解析失败: {0}")]
    InvalidJson(String),
    #[error("本地包校验失败: {0}")]
    Manifest(String),
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RemoteFeedPage {
    items: Vec<RemoteFeedItem>,
    #[allow(dead_code)]
    next_after: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteFileDescriptor {
    pub path: String,
    pub sha256: String,
    pub size: u64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RemoteOverviewClip {
    title: String,
    clip_path: String,
    clip_url: String,
    duration_ms: u32,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RemoteClimaxSlice {
    id: String,
    title: String,
    loadout_tags: Vec<String>,
    clip_path: String,
    clip_url: String,
    duration_ms: u32,
    preload_files: Vec<String>,
    preload_bytes: u64,
    preset_path: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RemoteFeedItem {
    publication_id: String,
    game_id: String,
    version_id: String,
    slug: String,
    label: String,
    title: String,
    summary: String,
    orientation: Orientation,
    controls: Vec<String>,
    entry_path: String,
    total_bytes: u64,
    boot_files: Vec<String>,
    overview_clip: Option<RemoteOverviewClip>,
    climax_slices: Vec<RemoteClimaxSlice>,
    default_slice_id: String,
    #[serde(default)]
    files: Vec<RemoteFileDescriptor>,
}

#[derive(Debug, Clone)]
pub struct FetchedFeedBundle {
    pub items: Vec<FeedGameItem>,
    /// `publication_id -> (rel_path -> (sha256, size))`
    pub authorized_files: BTreeMap<String, BTreeMap<String, (String, u64)>>,
}

#[derive(Debug, Clone)]
pub enum FeedFetchOutcome {
    Modified(FetchedFeedBundle, Option<String>),
    NotModified,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteSaveResponse {
    pub slot: String,
    pub revision: u64,
    #[serde(default)]
    pub size: usize,
    pub sha256: Option<String>,
    pub client_platform: Option<String>,
    pub data: Option<serde_json::Value>,
}

#[derive(Debug, Clone)]
pub struct CloudSaveAck {
    pub revision: u64,
    pub sha256: String,
    pub size: usize,
    pub updated_at_ms: u64,
}

#[derive(Debug, Clone)]
pub struct GameWarsCloudClient {
    origin: String,
    pub(crate) agent: ureq::Agent,
}

impl GameWarsCloudClient {
    pub fn try_new(origin: impl AsRef<str>) -> Result<Self, CloudError> {
        let clean = validate_api_origin(origin.as_ref()).map_err(CloudError::InvalidEndpoint)?;
        let agent = ureq::AgentBuilder::new()
            .redirects(0)
            .max_idle_connections(16)
            .max_idle_connections_per_host(8)
            .timeout_connect(Duration::from_secs(5))
            .timeout_read(Duration::from_secs(25))
            .timeout_write(Duration::from_secs(25))
            .build();
        Ok(Self {
            origin: clean,
            agent,
        })
    }

    pub fn origin(&self) -> &str {
        &self.origin
    }

    pub(crate) fn build_url<'a, I>(&self, segments: I) -> Result<Url, CloudError>
    where
        I: IntoIterator<Item = &'a str>,
    {
        let mut url =
            Url::parse(&self.origin).map_err(|e| CloudError::InvalidEndpoint(e.to_string()))?;
        {
            let mut path = url
                .path_segments_mut()
                .map_err(|_| CloudError::InvalidEndpoint("invalid_base_origin".into()))?;
            path.clear();
            for seg in segments {
                path.push(seg);
            }
        }
        Ok(url)
    }

    pub(crate) fn parse_api_error(status: u16, body: &str) -> CloudError {
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(body) {
            let code_opt = val.get("error").and_then(|e| e.as_str());
            if status == 409 && code_opt == Some("SAVE_REVISION_CONFLICT") {
                let current = val
                    .get("currentRevision")
                    .and_then(|r| r.as_u64())
                    .unwrap_or(0);
                return CloudError::SaveRevisionConflict {
                    current_revision: current,
                };
            }
            if status == 410
                || code_opt == Some("PUBLICATION_UNLISTED")
                || code_opt == Some("PUBLICATION_REVOKED")
            {
                return CloudError::PublicationRevoked(
                    code_opt.unwrap_or("PUBLICATION_REVOKED").to_string(),
                );
            }
            if let Some(code) = code_opt {
                return CloudError::ApiRejected {
                    status,
                    code: code.to_string(),
                };
            }
        }
        if status == 410 {
            return CloudError::PublicationRevoked("HTTP_410".into());
        }
        CloudError::ApiRejected {
            status,
            code: format!("HTTP_{status}"),
        }
    }

    pub fn exchange_oauth_code(
        &self,
        tx: &PendingOAuthTransaction,
        code: &str,
    ) -> Result<String, CloudError> {
        let mut token_url =
            Url::parse(&tx.issuer).map_err(|e| CloudError::InvalidEndpoint(e.to_string()))?;
        {
            let mut segs = token_url
                .path_segments_mut()
                .map_err(|_| CloudError::InvalidEndpoint("invalid_issuer".into()))?;
            segs.clear();
            segs.extend(["oauth2", "v1", "token"]);
        }
        let form_body = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("grant_type", "authorization_code")
            .append_pair("client_id", &tx.client_id)
            .append_pair("redirect_uri", &tx.redirect_uri)
            .append_pair("code", code)
            .append_pair("code_verifier", &tx.code_verifier)
            .finish();

        let resp = match self
            .agent
            .post(token_url.as_str())
            .set("Content-Type", "application/x-www-form-urlencoded")
            .send_string(&form_body)
        {
            Ok(r) => r,
            Err(ureq::Error::Status(status, r)) => {
                return Err(Self::parse_api_error(
                    status,
                    &r.into_string().unwrap_or_default(),
                ));
            }
            Err(ureq::Error::Transport(t)) => return Err(CloudError::Transport(t.to_string())),
        };
        let raw = resp
            .into_string()
            .map_err(|e| CloudError::Transport(e.to_string()))?;
        let val: serde_json::Value =
            serde_json::from_str(&raw).map_err(|e| CloudError::InvalidJson(e.to_string()))?;
        val.get("access_token")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .map(|s| s.to_string())
            .ok_or_else(|| CloudError::InvalidJson("missing access_token".into()))
    }

    pub fn verify_identity(&self, bearer_token: &str) -> Result<String, CloudError> {
        let url = self.build_url(["v1", "me"])?;
        let resp = self
            .agent
            .get(url.as_str())
            .set("Authorization", &format!("Bearer {bearer_token}"))
            .call();
        match resp {
            Ok(ok) => {
                let text = ok
                    .into_string()
                    .map_err(|e| CloudError::Transport(e.to_string()))?;
                let v: serde_json::Value = serde_json::from_str(&text)
                    .map_err(|e| CloudError::InvalidJson(e.to_string()))?;
                v.get("principal")
                    .and_then(|p| p.as_str())
                    .filter(|p| !p.trim().is_empty())
                    .map(|s| s.to_string())
                    .ok_or_else(|| CloudError::InvalidJson("missing principal".into()))
            }
            Err(ureq::Error::Status(code, r)) => {
                let body = r.into_string().unwrap_or_default();
                Err(Self::parse_api_error(code, &body))
            }
            Err(ureq::Error::Transport(t)) => Err(CloudError::Transport(t.to_string())),
        }
    }

    pub fn fetch_feed(&self, orientation: Option<&str>) -> Result<FetchedFeedBundle, CloudError> {
        match self.fetch_feed_conditional(orientation, None)? {
            FeedFetchOutcome::Modified(bundle, _) => Ok(bundle),
            FeedFetchOutcome::NotModified => Ok(FetchedFeedBundle {
                items: Vec::new(),
                authorized_files: BTreeMap::new(),
            }),
        }
    }

    pub fn fetch_feed_conditional(
        &self,
        orientation: Option<&str>,
        if_none_match: Option<&str>,
    ) -> Result<FeedFetchOutcome, CloudError> {
        let mut url = self.build_url(["v1", "games", "feed"])?;
        {
            let mut qp = url.query_pairs_mut();
            qp.append_pair("limit", "20");
            if let Some(o) = orientation.filter(|s| !s.is_empty()) {
                qp.append_pair("orientation", o);
            }
        }
        let mut req = self.agent.get(url.as_str());
        let has_conditional = if let Some(tag) = if_none_match.filter(|s| !s.trim().is_empty()) {
            req = req.set("If-None-Match", tag);
            true
        } else {
            false
        };
        let resp = match req.call() {
            Ok(r) if has_conditional && r.status() == 304 => {
                return Ok(FeedFetchOutcome::NotModified);
            }
            Ok(r) => r,
            Err(ureq::Error::Status(304, _)) if has_conditional => {
                return Ok(FeedFetchOutcome::NotModified);
            }
            Err(ureq::Error::Status(code, r)) => {
                return Err(Self::parse_api_error(
                    code,
                    &r.into_string().unwrap_or_default(),
                ));
            }
            Err(ureq::Error::Transport(t)) => return Err(CloudError::Transport(t.to_string())),
        };
        let response_etag = resp
            .header("ETag")
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let raw = resp
            .into_string()
            .map_err(|e| CloudError::Transport(e.to_string()))?;
        let page: RemoteFeedPage =
            serde_json::from_str(&raw).map_err(|e| CloudError::InvalidJson(e.to_string()))?;

        let mut items = Vec::with_capacity(page.items.len());
        let mut authorized_files = BTreeMap::new();
        let mut seen = BTreeSet::new();

        for r in page.items {
            if !is_valid_object_id(&r.publication_id)
                || !is_valid_object_id(&r.game_id)
                || r.publication_id.starts_with("local-")
                || !seen.insert(r.publication_id.clone())
            {
                return Err(CloudError::InvalidJson(
                    "invalid_or_reserved_publication_id".into(),
                ));
            }
            if !r.files.is_empty() {
                let mut map = BTreeMap::new();
                for f in r.files {
                    let norm_sha = f.sha256.trim().to_ascii_lowercase();
                    if is_safe_relative_path(&f.path)
                        && is_hex64(&norm_sha)
                        && f.size <= MAX_SINGLE_FILE_BYTES
                        && !map.contains_key(&f.path)
                    {
                        map.insert(f.path, (norm_sha, f.size));
                    }
                }
                if !map.is_empty() {
                    authorized_files.insert(r.publication_id.clone(), map);
                }
            }

            let resolve_media_url = |raw_url: String, clip_path: &str| -> String {
                if raw_url.starts_with("https://") || raw_url.starts_with("http://") {
                    raw_url
                } else if raw_url.starts_with('/') {
                    format!("{}{}", self.origin, raw_url)
                } else {
                    format!(
                        "{}/v1/games/play/{}/{}",
                        self.origin, r.publication_id, clip_path
                    )
                }
            };

            let mut clips = Vec::new();
            if let Some(oc) = r.overview_clip {
                let full_url = resolve_media_url(oc.clip_url, &oc.clip_path);
                clips.push(FeedClipCard::overview(
                    oc.title,
                    oc.clip_path,
                    full_url,
                    oc.duration_ms,
                ));
            }
            for s in r.climax_slices {
                let full_url = resolve_media_url(s.clip_url, &s.clip_path);
                clips.push(FeedClipCard::climax_slice(
                    s.title,
                    s.clip_path,
                    full_url,
                    s.duration_ms,
                    s.id,
                    s.loadout_tags,
                    s.preload_files,
                    s.preload_bytes,
                    s.preset_path,
                ));
            }
            items.push(FeedGameItem {
                publication_id: r.publication_id,
                game_id: r.game_id,
                version_id: r.version_id,
                slug: r.slug,
                label: r.label,
                title: r.title,
                summary: r.summary,
                orientation: r.orientation,
                controls: r.controls,
                entry_path: r.entry_path,
                total_bytes: r.total_bytes,
                boot_files: r.boot_files,
                clips,
                default_climax_slice_id: r.default_slice_id,
            });
        }
        Ok(FeedFetchOutcome::Modified(
            FetchedFeedBundle {
                items,
                authorized_files,
            },
            response_etag,
        ))
    }

    pub fn pull_cloud_save(
        &self,
        bearer_token: &str,
        game_id: &str,
        slot: &str,
    ) -> Result<RemoteSaveResponse, CloudError> {
        if !is_valid_object_id(game_id) || !is_valid_object_id(slot) {
            return Err(CloudError::InvalidEndpoint(format!("{game_id}:{slot}")));
        }
        let url = self.build_url(["v1", "me", "games", game_id, "saves", slot])?;
        let resp = match self
            .agent
            .get(url.as_str())
            .set("Authorization", &format!("Bearer {bearer_token}"))
            .call()
        {
            Ok(r) => r,
            Err(ureq::Error::Status(code, r)) => {
                return Err(Self::parse_api_error(
                    code,
                    &r.into_string().unwrap_or_default(),
                ));
            }
            Err(ureq::Error::Transport(t)) => return Err(CloudError::Transport(t.to_string())),
        };
        let raw = resp
            .into_string()
            .map_err(|e| CloudError::Transport(e.to_string()))?;
        serde_json::from_str(&raw).map_err(|e| CloudError::InvalidJson(e.to_string()))
    }

    pub fn push_cloud_save_cas(
        &self,
        bearer_token: &str,
        game_id: &str,
        slot: &str,
        expected_revision: u64,
        client_platform: &str,
        data: &serde_json::Value,
    ) -> Result<CloudSaveAck, CloudError> {
        if !is_valid_object_id(game_id) || !is_valid_object_id(slot) {
            return Err(CloudError::InvalidEndpoint(format!("{game_id}:{slot}")));
        }
        let url = self.build_url(["v1", "me", "games", game_id, "saves", slot])?;
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct PushSavePayload<'a> {
            expected_revision: u64,
            client_platform: &'a str,
            data: &'a serde_json::Value,
        }
        // 借用序列化：直接将 `&serde_json::Value` 写出，彻底避免 `serde_json::json!` 深克隆 2 MiB 存档树。
        let raw_payload = serde_json::to_string(&PushSavePayload {
            expected_revision,
            client_platform,
            data,
        })
        .map_err(|e| CloudError::InvalidJson(e.to_string()))?;
        let idem_digest = hex::encode(Sha256::digest(raw_payload.as_bytes()));
        let idem = format!("save-{expected_revision}-{}", &idem_digest[..20]);

        let resp = match self
            .agent
            .put(url.as_str())
            .set("Authorization", &format!("Bearer {bearer_token}"))
            .set("Content-Type", "application/json")
            .set("Idempotency-Key", &idem)
            .send_string(&raw_payload)
        {
            Ok(r) => r,
            Err(ureq::Error::Status(code, r)) => {
                return Err(Self::parse_api_error(
                    code,
                    &r.into_string().unwrap_or_default(),
                ));
            }
            Err(ureq::Error::Transport(t)) => return Err(CloudError::Transport(t.to_string())),
        };
        let ack_raw = resp
            .into_string()
            .map_err(|e| CloudError::Transport(e.to_string()))?;
        let ack: serde_json::Value =
            serde_json::from_str(&ack_raw).map_err(|e| CloudError::InvalidJson(e.to_string()))?;
        let revision = ack
            .get("revision")
            .and_then(|v| v.as_u64())
            .filter(|r| *r > expected_revision)
            .ok_or_else(|| CloudError::InvalidJson("invalid_ack_revision".into()))?;
        Ok(CloudSaveAck {
            revision,
            sha256: ack
                .get("sha256")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string(),
            size: ack.get("size").and_then(|v| v.as_u64()).unwrap_or(0) as usize,
            updated_at_ms: ack.get("updatedAt").and_then(|v| v.as_u64()).unwrap_or(0),
        })
    }

    pub fn delete_remote_save(
        &self,
        bearer_token: &str,
        game_id: &str,
        slot: &str,
        expected_revision: Option<u64>,
    ) -> Result<bool, CloudError> {
        if bearer_token.trim().is_empty() {
            return Err(CloudError::IdentityRequired);
        }
        if !is_valid_object_id(game_id) || !is_valid_object_id(slot) {
            return Err(CloudError::InvalidEndpoint(format!("{game_id}:{slot}")));
        }
        let mut url = self.build_url(["v1", "me", "games", game_id, "saves", slot])?;
        if let Some(rev) = expected_revision {
            url.query_pairs_mut()
                .append_pair("expectedRevision", &rev.to_string());
        }
        let resp = match self
            .agent
            .delete(url.as_str())
            .set("Authorization", &format!("Bearer {bearer_token}"))
            .call()
        {
            Ok(r) => r,
            Err(ureq::Error::Status(code, r)) => {
                return Err(Self::parse_api_error(
                    code,
                    &r.into_string().unwrap_or_default(),
                ));
            }
            Err(ureq::Error::Transport(t)) => return Err(CloudError::Transport(t.to_string())),
        };
        let raw = resp
            .into_string()
            .map_err(|e| CloudError::Transport(e.to_string()))?;
        let val: serde_json::Value =
            serde_json::from_str(&raw).map_err(|e| CloudError::InvalidJson(e.to_string()))?;
        Ok(val
            .get("deleted")
            .and_then(|v| v.as_bool())
            .unwrap_or(false))
    }
}
