//! 创作者游戏登记、版本查询、1 GiB 内容寻址差量去重分块上传、版本上架与下架 API。

use super::{CloudError, GameWarsCloudClient};
use crate::manifest::{
    is_valid_object_id, pack_game_directory, Orientation, MAX_SINGLE_FILE_BYTES,
};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{BufReader, Read};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::Duration;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteGamePublicationSummary {
    pub id: String,
    #[serde(default)]
    pub version_id: Option<String>,
    pub state: String,
    pub revision: u64,
    #[serde(default)]
    pub published_at: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteCreatorGame {
    pub id: String,
    pub slug: String,
    pub title: String,
    pub summary: String,
    pub orientation: Orientation,
    #[serde(default)]
    pub controls: Vec<String>,
    pub state: String,
    pub revision: u64,
    #[serde(default)]
    pub publication: Option<RemoteGamePublicationSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateGameRequest {
    pub slug: String,
    pub title: String,
    pub summary: String,
    pub orientation: Orientation,
    pub controls: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteGameVersionSummary {
    pub id: String,
    #[serde(default)]
    pub game_id: Option<String>,
    pub label: String,
    #[serde(default)]
    pub title: String,
    pub file_count: usize,
    pub total_bytes: u64,
    #[serde(default)]
    pub missing_blob_count: usize,
    pub state: String,
    pub revision: u64,
    #[serde(default)]
    pub publication: Option<RemoteGamePublicationSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UploadVersionReceipt {
    pub game_id: String,
    pub version_id: String,
    pub label: String,
    pub total_bytes: u64,
    pub uploaded_blob_count: usize,
    pub deduplicated_blob_count: usize,
    pub state: String,
}

#[derive(Deserialize)]
struct ItemsEnvelope<T> {
    items: Vec<T>,
}

impl GameWarsCloudClient {
    pub fn list_my_games(&self, bearer_token: &str) -> Result<Vec<RemoteCreatorGame>, CloudError> {
        if bearer_token.trim().is_empty() {
            return Err(CloudError::IdentityRequired);
        }
        let url = self.build_url(["v1", "me", "games"])?;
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
        let env: ItemsEnvelope<RemoteCreatorGame> =
            serde_json::from_str(&raw).map_err(|e| CloudError::InvalidJson(e.to_string()))?;
        Ok(env.items)
    }

    pub fn create_game(
        &self,
        bearer_token: &str,
        req: &CreateGameRequest,
    ) -> Result<RemoteCreatorGame, CloudError> {
        if bearer_token.trim().is_empty() {
            return Err(CloudError::IdentityRequired);
        }
        let url = self.build_url(["v1", "games"])?;
        let raw_body =
            serde_json::to_string(req).map_err(|e| CloudError::InvalidJson(e.to_string()))?;
        let digest = hex::encode(Sha256::digest(raw_body.as_bytes()));
        let idem = format!("gamewars-create-{}-{}", req.slug, &digest[..16]);

        let resp = match self
            .agent
            .post(url.as_str())
            .set("Authorization", &format!("Bearer {bearer_token}"))
            .set("Content-Type", "application/json")
            .set("Idempotency-Key", &idem)
            .send_string(&raw_body)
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

    /// 读取源码目录 `gamewars.game.json`（含无符号链接与 256 KiB 限额保护），若当前账号名下已有同 `slug` 游戏则直接复用其最新 `id` 与 `revision`，否则自动创建。
    pub fn ensure_game_for_source(
        &self,
        bearer_token: &str,
        source_dir: &Path,
    ) -> Result<RemoteCreatorGame, CloudError> {
        let manifest = crate::packager::read_manifest_from_source_dir(source_dir)
            .map_err(|e| CloudError::Manifest(e.to_string()))?;

        let existing = self.list_my_games(bearer_token)?;
        if let Some(found) = existing.into_iter().find(|g| g.slug == manifest.slug) {
            return Ok(found);
        }
        let controls = if manifest.controls.is_empty() {
            vec![
                "touch".to_string(),
                "keyboard".to_string(),
                "mouse".to_string(),
            ]
        } else {
            manifest.controls
        };
        self.create_game(
            bearer_token,
            &CreateGameRequest {
                slug: manifest.slug,
                title: manifest.title,
                summary: manifest.summary,
                orientation: manifest.orientation,
                controls,
            },
        )
    }

    pub fn list_game_versions(
        &self,
        bearer_token: &str,
        game_id: &str,
    ) -> Result<Vec<RemoteGameVersionSummary>, CloudError> {
        if bearer_token.trim().is_empty() {
            return Err(CloudError::IdentityRequired);
        }
        if !is_valid_object_id(game_id) {
            return Err(CloudError::InvalidEndpoint(game_id.to_string()));
        }
        let url = self.build_url(["v1", "games", game_id, "versions"])?;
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
        let env: ItemsEnvelope<RemoteGameVersionSummary> =
            serde_json::from_str(&raw).map_err(|e| CloudError::InvalidJson(e.to_string()))?;
        Ok(env.items)
    }

    pub fn auto_upload_and_submit_dir(
        &self,
        bearer_token: &str,
        label: &str,
        source_dir: &Path,
    ) -> Result<UploadVersionReceipt, CloudError> {
        let game = self.ensure_game_for_source(bearer_token, source_dir)?;
        self.upload_and_submit_version(bearer_token, &game.id, game.revision, label, source_dir)
    }

    /// PC 创作者端：零临时文件复制扫描目录，并按 `missingBlobs` 使用有界 4 线程并发上传与发送前 SHA-256 TOCTOU 二次校验后自动提审。
    pub fn upload_and_submit_version(
        &self,
        bearer_token: &str,
        game_id: &str,
        game_revision: u64,
        label: &str,
        source_dir: &Path,
    ) -> Result<UploadVersionReceipt, CloudError> {
        let valid_label = !label.is_empty()
            && label.len() <= 64
            && label.as_bytes()[0].is_ascii_alphanumeric()
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
        if !is_valid_object_id(game_id) || !valid_label {
            return Err(CloudError::InvalidEndpoint(
                "invalid_game_id_or_label".into(),
            ));
        }
        let (bundle, blob_sources) = pack_game_directory(source_dir, None)
            .map_err(|e| CloudError::Manifest(e.to_string()))?;

        let total_unique = bundle.unique_blob_count;
        let create_url = self.build_url(["v1", "games", game_id, "versions"])?;
        let create_body = serde_json::json!({
            "label": label,
            "gameRevision": game_revision,
            "manifest": bundle.manifest,
            "files": bundle.files.iter().map(|f| serde_json::json!({
                "path": f.path,
                "sha256": f.sha256,
                "size": f.size,
            })).collect::<Vec<_>>(),
        });
        let idem_create = format!("gamewars-ver-{game_id}-{label}");
        let create_resp = match self
            .agent
            .post(create_url.as_str())
            .set("Authorization", &format!("Bearer {bearer_token}"))
            .set("Content-Type", "application/json")
            .set("Idempotency-Key", &idem_create)
            .send_string(&create_body.to_string())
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
        let ver_json: serde_json::Value = serde_json::from_str(
            &create_resp
                .into_string()
                .map_err(|e| CloudError::Transport(e.to_string()))?,
        )
        .map_err(|e| CloudError::InvalidJson(e.to_string()))?;

        let version_id = ver_json
            .get("id")
            .and_then(|v| v.as_str())
            .filter(|id| is_valid_object_id(id))
            .ok_or_else(|| CloudError::InvalidJson("missing version id".into()))?
            .to_string();
        let ver_rev = ver_json
            .get("revision")
            .and_then(|v| v.as_u64())
            .unwrap_or(1);

        let missing = ver_json
            .get("missingBlobs")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();

        let uploaded_count = AtomicUsize::new(0);
        if !missing.is_empty() {
            let next_idx = AtomicUsize::new(0);
            let first_err: Mutex<Option<CloudError>> = Mutex::new(None);
            let worker_count = missing.len().clamp(1, 4);
            let auth_hdr = format!("Bearer {bearer_token}");

            thread::scope(|scope| {
                for _ in 0..worker_count {
                    scope.spawn(|| loop {
                        if first_err.lock().is_some() {
                            break;
                        }
                        let idx = next_idx.fetch_add(1, Ordering::Relaxed);
                        if idx >= missing.len() {
                            break;
                        }
                        let res = (|| -> Result<(), CloudError> {
                            let sha = missing[idx]
                                .get("sha256")
                                .and_then(|v| v.as_str())
                                .ok_or_else(|| {
                                    CloudError::InvalidJson("missing blob sha256".into())
                                })?;
                            let src_path = blob_sources.get(sha).ok_or_else(|| {
                                CloudError::Manifest(format!("未找到本地分块源路径: {sha}"))
                            })?;
                            let (expected_len, reader) =
                                open_verified_streaming_blob(src_path, sha)?;
                            let put_url = self.build_url([
                                "v1",
                                "games",
                                game_id,
                                "versions",
                                &version_id,
                                "blobs",
                                sha,
                            ])?;
                            match self
                                .agent
                                .put(put_url.as_str())
                                .timeout(Duration::from_secs(180))
                                .set("Authorization", &auth_hdr)
                                .set("Content-Type", "application/octet-stream")
                                .set("Content-Length", &expected_len.to_string())
                                .send(reader)
                            {
                                Ok(_) => {
                                    uploaded_count.fetch_add(1, Ordering::AcqRel);
                                    Ok(())
                                }
                                Err(ureq::Error::Status(code, r)) => Err(Self::parse_api_error(
                                    code,
                                    &r.into_string().unwrap_or_default(),
                                )),
                                Err(ureq::Error::Transport(t)) => {
                                    let msg = t.to_string();
                                    if msg.contains("SOURCE_BLOB_MUTATED_DURING_UPLOAD") {
                                        Err(CloudError::Manifest(msg))
                                    } else {
                                        Err(CloudError::Transport(msg))
                                    }
                                }
                            }
                        })();
                        if let Err(err) = res {
                            let mut slot = first_err.lock();
                            if slot.is_none() {
                                *slot = Some(err);
                            }
                            break;
                        }
                    });
                }
            });

            if let Some(err) = first_err.into_inner() {
                return Err(err);
            }
        }

        let submit_url =
            self.build_url(["v1", "games", game_id, "versions", &version_id, "submit"])?;
        let idem_submit = format!("gamewars-sub-{version_id}-{ver_rev}");
        let sub_resp = match self
            .agent
            .post(submit_url.as_str())
            .set("Authorization", &format!("Bearer {bearer_token}"))
            .set("Content-Type", "application/json")
            .set("Idempotency-Key", &idem_submit)
            .send_string(&serde_json::json!({ "revision": ver_rev }).to_string())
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
        let sub_json: serde_json::Value = serde_json::from_str(
            &sub_resp
                .into_string()
                .map_err(|e| CloudError::Transport(e.to_string()))?,
        )
        .map_err(|e| CloudError::InvalidJson(e.to_string()))?;

        let uploaded = uploaded_count.load(Ordering::Acquire);
        Ok(UploadVersionReceipt {
            game_id: game_id.to_string(),
            version_id,
            label: label.to_string(),
            total_bytes: bundle.total_bytes,
            uploaded_blob_count: uploaded,
            deduplicated_blob_count: total_unique.saturating_sub(uploaded),
            state: sub_json
                .get("state")
                .and_then(|v| v.as_str())
                .unwrap_or("pending_review")
                .to_string(),
        })
    }

    pub fn publish_version(
        &self,
        bearer_token: &str,
        version_id: &str,
        revision: u64,
    ) -> Result<serde_json::Value, CloudError> {
        if bearer_token.trim().is_empty() {
            return Err(CloudError::IdentityRequired);
        }
        if !is_valid_object_id(version_id) {
            return Err(CloudError::InvalidEndpoint(version_id.to_string()));
        }
        let url = self.build_url(["v1", "game-versions", version_id, "publish"])?;
        let idem = format!("gamewars-pub-{version_id}-{revision}");
        let resp = match self
            .agent
            .post(url.as_str())
            .set("Authorization", &format!("Bearer {bearer_token}"))
            .set("Content-Type", "application/json")
            .set("Idempotency-Key", &idem)
            .send_string(&serde_json::json!({ "revision": revision }).to_string())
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

    pub fn unlist_publication(
        &self,
        bearer_token: &str,
        publication_id: &str,
        revision: u64,
    ) -> Result<serde_json::Value, CloudError> {
        if bearer_token.trim().is_empty() {
            return Err(CloudError::IdentityRequired);
        }
        if !is_valid_object_id(publication_id) {
            return Err(CloudError::InvalidEndpoint(publication_id.to_string()));
        }
        let url = self.build_url(["v1", "game-publications", publication_id, "unlist"])?;
        let idem = format!("gamewars-unlist-{publication_id}-{revision}");
        let resp = match self
            .agent
            .post(url.as_str())
            .set("Authorization", &format!("Bearer {bearer_token}"))
            .set("Content-Type", "application/json")
            .set("Idempotency-Key", &idem)
            .send_string(&serde_json::json!({ "revision": revision }).to_string())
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
}

/// 64 KiB 固定缓冲流式上传适配器：边发边算 SHA-256，4 路并发峰值内存由 128 MiB 降至 256 KiB；
/// 若源文件在上传途中发生并发篡改或截断，在 EOF 前立刻返回错误中断传输。
struct VerifiedBlobReader {
    inner: BufReader<File>,
    expected_len: u64,
    expected_sha: String,
    seen: u64,
    digest: Option<Sha256>,
    verified: bool,
}

impl Read for VerifiedBlobReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.verified {
            return Ok(0);
        }
        let n = self.inner.read(buf)?;
        if n > 0 {
            self.seen = self.seen.saturating_add(n as u64);
            if self.seen > self.expected_len {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "SOURCE_BLOB_MUTATED_DURING_UPLOAD: size grew",
                ));
            }
            if let Some(ref mut d) = self.digest {
                d.update(&buf[..n]);
            }
            return Ok(n);
        }
        if self.seen != self.expected_len {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!(
                    "SOURCE_BLOB_MUTATED_DURING_UPLOAD: expected {} bytes, got {}",
                    self.expected_len, self.seen
                ),
            ));
        }
        let actual_sha = self
            .digest
            .take()
            .map(|d| hex::encode(d.finalize()))
            .unwrap_or_default();
        if actual_sha != self.expected_sha {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!(
                    "SOURCE_BLOB_MUTATED_DURING_UPLOAD: expected SHA-256 {}, got {actual_sha}",
                    self.expected_sha
                ),
            ));
        }
        self.verified = true;
        Ok(0)
    }
}

fn open_verified_streaming_blob(
    path: &Path,
    expected_sha: &str,
) -> Result<(u64, VerifiedBlobReader), CloudError> {
    let meta = fs::symlink_metadata(path).map_err(|e| {
        CloudError::Manifest(format!("读取源文件元数据失败 ({}): {e}", path.display()))
    })?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(CloudError::Manifest(format!(
            "拒绝读取非普通文件或符号链接: {}",
            path.display()
        )));
    }
    let expected_len = meta.len();
    if expected_len == 0 || expected_len > MAX_SINGLE_FILE_BYTES {
        return Err(CloudError::AssetSizeOutOfBounds { size: expected_len });
    }
    let file = File::open(path)
        .map_err(|e| CloudError::Manifest(format!("打开源文件失败 ({}): {e}", path.display())))?;
    Ok((
        expected_len,
        VerifiedBlobReader {
            inner: BufReader::with_capacity(64 * 1024, file),
            expected_len,
            expected_sha: expected_sha.to_string(),
            seen: 0,
            digest: Some(Sha256::new()),
            verified: false,
        },
    ))
}
