//! VFS 数据面：锁外读盘与回源、条件协商和交付前代际校验。
mod session;

use crate::cloud::CloudError;
use crate::engine::{EngineError, GameWarsEngine};
use crate::manifest::{content_type_for_path, is_hex64, is_safe_relative_path, is_valid_object_id};
use crate::storage::StorageError;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

const P0_WAIT_TIMEOUT: Duration = Duration::from_secs(12);
const COLD_TEE_MAX_BYTES: usize = 512 * 1024;

/// 写入临时文件时同步捕获小体积目标区间字节，避免冷回源提交后立即再次 `open + fstat + read`。
struct RangeTeeWriter<W: Write> {
    inner: W,
    written: u64,
    capture_start: u64,
    capture_end_exclusive: u64,
    captured: Vec<u8>,
}

impl<W: Write> RangeTeeWriter<W> {
    fn new(inner: W, capture_range: Option<(u64, u64)>) -> Self {
        let (capture_start, capture_end_exclusive, cap) = match capture_range {
            Some((start, end_inclusive)) => {
                let len = end_inclusive.saturating_sub(start).saturating_add(1);
                if len <= COLD_TEE_MAX_BYTES as u64 {
                    (start, end_inclusive.saturating_add(1), len as usize)
                } else {
                    (0, 0, 0)
                }
            }
            None => (0, COLD_TEE_MAX_BYTES as u64, 0),
        };
        Self {
            inner,
            written: 0,
            capture_start,
            capture_end_exclusive,
            captured: Vec::with_capacity(cap.min(64 * 1024)),
        }
    }

    fn take_if_complete(self, range: Option<(u64, u64)>, total: u64) -> Option<Vec<u8>> {
        if self.capture_end_exclusive == 0 {
            return None;
        }
        match range {
            Some((start, end_inclusive)) => {
                let clamped_end = end_inclusive.min(total.saturating_sub(1));
                let expected = clamped_end.saturating_sub(start).saturating_add(1) as usize;
                (self.capture_start == start
                    && self.capture_end_exclusive >= clamped_end.saturating_add(1)
                    && self.captured.len() == expected)
                    .then_some(self.captured)
            }
            None => (total <= COLD_TEE_MAX_BYTES as u64 && self.captured.len() as u64 == total)
                .then_some(self.captured),
        }
    }
}

impl<W: Write> Write for RangeTeeWriter<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let n = self.inner.write(buf)?;
        if n > 0 && self.capture_end_exclusive > self.capture_start {
            let chunk_start = self.written;
            let chunk_end = chunk_start.saturating_add(n as u64);
            let lo = chunk_start.max(self.capture_start);
            let hi = chunk_end.min(self.capture_end_exclusive);
            if lo < hi {
                let from = (lo - chunk_start) as usize;
                let to = (hi - chunk_start) as usize;
                self.captured.extend_from_slice(&buf[from..to]);
            }
        }
        self.written = self.written.saturating_add(n as u64);
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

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

#[derive(Default)]
struct RequestOptions<'a> {
    range: Option<&'a str>,
    if_none_match: Option<&'a str>,
    head: bool,
    prewarm: Option<u64>,
    require_authorized: bool,
    first_window: bool,
}

struct ReadPlan {
    range: Option<(u64, u64)>,
    read_range: Option<(u64, u64)>,
    not_modified: bool,
    metadata_only: bool,
}

impl RequestOptions<'_> {
    fn plan(&self, sha: &str, size: u64) -> Result<ReadPlan, EngineError> {
        let range = parse_single_http_range(self.range, size)?;
        let not_modified = range.is_none()
            && self.if_none_match.is_some_and(|raw| {
                if raw.len() > 512 {
                    return false;
                }
                raw.trim() == "*"
                    || raw.split(',').any(|item| {
                        let token = item.trim();
                        let tag = token.strip_prefix("W/").unwrap_or(token).trim();
                        tag.strip_prefix('"').and_then(|s| s.strip_suffix('"')) == Some(&sha[..32])
                    })
            });
        // Android 帧头保留请求的完整区间，正文只取首窗；续窗仍逐次校验身份与长度。
        let read_range = if self.first_window && size > 0 {
            let (start, end) = range.unwrap_or((0, size - 1));
            Some((start, end.min(start.saturating_add(256 * 1024 - 1))))
        } else {
            range
        };
        Ok(ReadPlan {
            range,
            read_range,
            not_modified,
            metadata_only: self.head || self.prewarm.is_some() || not_modified,
        })
    }
}

impl ReadPlan {
    fn response(
        &self,
        sha: &str,
        path: &str,
        size: u64,
        cached: bool,
        body: Vec<u8>,
    ) -> VfsResponse {
        VfsResponse {
            status: if self.not_modified {
                304
            } else if self.range.is_some() {
                206
            } else {
                200
            },
            content_type: content_type_for_path(path).to_string(),
            total_size: size,
            content_range: self
                .range
                .map(|(start, end)| format!("bytes {start}-{end}/{size}")),
            etag: format!("\"{}\"", &sha[..32]),
            from_disk_cache: cached,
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
        self.vfs_resolve_conditional(publication_id, rel_path, range_header, head_only, None)
    }

    pub fn vfs_resolve_conditional(
        &self,
        publication_id: &str,
        rel_path: &str,
        range: Option<&str>,
        head: bool,
        if_none_match: Option<&str>,
    ) -> Result<VfsResponse, EngineError> {
        self.vfs_resolve_inner(
            publication_id,
            rel_path,
            RequestOptions {
                range,
                head,
                if_none_match,
                ..Default::default()
            },
        )
    }

    /// 桌面协议仅允许已加载的发布；鉴权与清单查询共享同一份控制面快照。
    pub fn vfs_resolve_authorized(
        &self,
        publication_id: &str,
        rel_path: &str,
        range: Option<&str>,
        head: bool,
        if_none_match: Option<&str>,
    ) -> Result<VfsResponse, EngineError> {
        self.vfs_resolve_inner(
            publication_id,
            rel_path,
            RequestOptions {
                range,
                head,
                if_none_match,
                require_authorized: true,
                ..Default::default()
            },
        )
    }

    /// 窗口流首帧：状态和 Content-Range 描述整个请求，正文上限为 256 KiB；支持 If-None-Match 304 零读盘协商。
    pub fn vfs_resolve_first_window(
        &self,
        publication_id: &str,
        rel_path: &str,
        range: Option<&str>,
    ) -> Result<VfsResponse, EngineError> {
        self.vfs_resolve_first_window_conditional(publication_id, rel_path, range, None)
    }

    pub fn vfs_resolve_first_window_conditional(
        &self,
        publication_id: &str,
        rel_path: &str,
        range: Option<&str>,
        if_none_match: Option<&str>,
    ) -> Result<VfsResponse, EngineError> {
        self.vfs_resolve_inner(
            publication_id,
            rel_path,
            RequestOptions {
                range,
                if_none_match,
                first_window: true,
                ..Default::default()
            },
        )
    }

    pub(crate) fn vfs_prewarm_only(
        &self,
        publication_id: &str,
        rel_path: &str,
        generation: u64,
    ) -> Result<(), EngineError> {
        self.vfs_resolve_inner(
            publication_id,
            rel_path,
            RequestOptions {
                prewarm: Some(generation),
                ..Default::default()
            },
        )
        .map(|_| ())
    }

    fn vfs_resolve_inner(
        &self,
        publication_id: &str,
        rel_path: &str,
        options: RequestOptions<'_>,
    ) -> Result<VfsResponse, EngineError> {
        if !is_valid_object_id(publication_id) {
            return Err(EngineError::InvalidInput(publication_id.to_string()));
        }
        let clean_path = rel_path.trim_start_matches('/');
        if !is_safe_relative_path(clean_path) {
            return Err(EngineError::InvalidInput(clean_path.to_string()));
        }
        let (known_entry, trusted_manifest, feed_gen, epoch) = {
            let ctrl = self.control.lock();
            if ctrl.revoked_publications.contains(publication_id) {
                return Err(EngineError::PublicationRevoked(publication_id.to_string()));
            }
            let reg = ctrl.manifests.get(publication_id);
            if options.require_authorized
                && reg.is_none()
                && !ctrl.feed.has_publication(publication_id)
            {
                return Err(EngineError::UnauthorizedPublication(publication_id.into()));
            }
            (
                reg.and_then(|m| m.files.get(clean_path)).cloned(),
                reg.is_some_and(|m| m.trusted_manifest),
                ctrl.feed_generation,
                self.delivery_epoch.load(Ordering::Relaxed),
            )
        };
        let validate = |ctrl: &crate::engine::ControlState| -> Result<(), EngineError> {
            if ctrl.revoked_publications.contains(publication_id) {
                return Err(EngineError::PublicationRevoked(publication_id.to_string()));
            }
            // 切换源地址也递增 feed_generation，不能把旧请求转发给新源。
            if ctrl.feed_generation != feed_gen {
                return Err(EngineError::SessionRevoked(
                    "VFS_SUPERSEDED_BY_FEED_OR_ORIGIN_CHANGE".into(),
                ));
            }
            Ok(())
        };
        let verify_still_deliverable = || {
            if self.delivery_epoch.load(Ordering::Acquire) == epoch {
                Ok(())
            } else {
                validate(&self.control.lock())
            }
        };
        let cached = |sha: &str| -> Result<Option<VfsResponse>, EngineError> {
            let Some(blob) = self.storage.indexed_blob(sha) else {
                return Ok(None);
            };
            let plan = options.plan(sha, blob.size())?;
            let Some((bytes, total)) = (match blob.read(plan.read_range, plan.metadata_only) {
                Ok(res) => res,
                Err(StorageError::RangeNotSatisfiable { total_size }) => {
                    return Err(EngineError::RangeNotSatisfiable { total_size });
                }
                Err(_) => None,
            }) else {
                return Ok(None);
            };
            verify_still_deliverable()?;
            Ok(Some(plan.response(sha, clean_path, total, true, bytes)))
        };
        if let Some((sha, known_size)) = &known_entry {
            if !is_hex64(sha) {
                return Err(EngineError::IntegrityViolation(format!(
                    "{clean_path}: invalid manifest sha256"
                )));
            }
            if let Some(hit) = cached(sha)? {
                return Ok(hit);
            }
            if trusted_manifest {
                if let Some(total) = *known_size {
                    let plan = options.plan(sha, total)?;
                    verify_still_deliverable()?;
                    if options.head || plan.not_modified {
                        return Ok(plan.response(sha, clean_path, total, false, Vec::new()));
                    }
                }
            }
        } else if trusted_manifest {
            return Err(EngineError::NotFound(format!(
                "{publication_id}/{clean_path}"
            )));
        }

        let flight_key = match &known_entry {
            Some((sha, _)) => format!("{publication_id}:sha:{sha}"),
            None => format!("{publication_id}:path:{clean_path}"),
        };
        let flight_lock = self.single_flight_mutex(&flight_key);
        let _flight_guard = flight_lock.lock();
        let (recheck_sha, client) = {
            let ctrl = self.control.lock();
            validate(&ctrl)?;
            (
                ctrl.manifests
                    .get(publication_id)
                    .and_then(|m| m.files.get(clean_path))
                    .map(|(s, _)| s.clone()),
                ctrl.api_client.clone(),
            )
        };
        if let Some(sha) = recheck_sha.as_deref() {
            if let Some(hit) = cached(sha)? {
                return Ok(hit);
            }
        }

        let _p0_permit = if let Some(generation) = options.prewarm {
            let sched = self.scheduler.lock();
            if self.is_play_io_locked()
                || sched.is_play_mode_locked()
                || generation != sched.background_generation()
            {
                return Err(EngineError::SessionRevoked("PREWARM_SUPERSEDED".into()));
            }
            None
        } else {
            match self.scheduler_notifier.acquire_p0_blocking(
                &self.scheduler,
                P0_WAIT_TIMEOUT,
                || self.delivery_epoch.load(Ordering::Acquire) != epoch,
            ) {
                Ok(permit) => Some(permit),
                Err(true) => {
                    verify_still_deliverable()?;
                    return Err(EngineError::SessionRevoked(
                        "VFS_SUPERSEDED_BY_FEED_OR_ORIGIN_CHANGE".into(),
                    ));
                }
                Err(false) => {
                    return Err(EngineError::Cloud(CloudError::Transport(
                        "VFS_CONCURRENCY_BUDGET_EXHAUSTED".into(),
                    )));
                }
            }
        };

        let tmp_path = self.storage.next_unique_tmp_path("net");
        let tmp_file = File::create(&tmp_path)
            .map_err(|e| EngineError::Storage(StorageError::Io(e.to_string())))?;
        let tee_capture = if options.head || options.prewarm.is_some() {
            Some((0u64, 0u64)) // 禁用捕获
        } else if options.first_window && options.range.is_none() {
            Some((0, 256 * 1024 - 1))
        } else if options.range.is_none() {
            None // 小文件（<= 512 KiB）顺带内存捕获
        } else {
            Some((0u64, 0u64)) // 显式 Range 依赖 total_size，落盘后再按精确区间读
        };
        let mut tee_writer = if tee_capture == Some((0, 0)) {
            RangeTeeWriter {
                inner: BufWriter::with_capacity(256 * 1024, tmp_file),
                written: 0,
                capture_start: 0,
                capture_end_exclusive: 0,
                captured: Vec::new(),
            }
        } else {
            RangeTeeWriter::new(BufWriter::with_capacity(256 * 1024, tmp_file), tee_capture)
        };
        let fetch_res =
            client.fetch_published_file_to_writer(publication_id, clean_path, &mut tee_writer);
        let flush_res = tee_writer.flush();

        let (sha, total, upstream_sha) = match fetch_res {
            Ok(res) => {
                if let Err(e) = flush_res {
                    drop(tee_writer);
                    let _ = fs::remove_file(&tmp_path);
                    return Err(EngineError::Storage(StorageError::Io(e.to_string())));
                }
                res
            }
            Err(CloudError::PublicationRevoked(reason)) => {
                drop(tee_writer);
                let _ = fs::remove_file(&tmp_path);
                self.evict_unlisted_publication_if_generation(
                    publication_id,
                    client.origin(),
                    feed_gen,
                );
                verify_still_deliverable()?;
                return Err(EngineError::PublicationRevoked(reason));
            }
            Err(CloudError::AssetNotFound(msg)) => {
                drop(tee_writer);
                let _ = fs::remove_file(&tmp_path);
                return Err(EngineError::NotFound(msg));
            }
            Err(err) => {
                drop(tee_writer);
                let _ = fs::remove_file(&tmp_path);
                return Err(EngineError::Cloud(err));
            }
        };
        // 关闭 BufWriter 句柄再重命名，但保留已捕获的内存切片，免除落盘后的二次 open+read。
        let captured_body = {
            let RangeTeeWriter {
                inner,
                capture_start,
                capture_end_exclusive,
                captured,
                ..
            } = tee_writer;
            drop(inner);
            RangeTeeWriter {
                inner: std::io::sink(),
                written: total,
                capture_start,
                capture_end_exclusive,
                captured,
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
            validate(&ctrl)?;
            ctrl.manifests
                .entry(publication_id.to_string())
                .or_default()
                .files
                .insert(clean_path.to_string(), (sha.clone(), Some(total)));
        }
        // 已提交块与清单，立即释放单飞锁与 P0 网络名额，让同块等待者第一时间走本地热读。
        drop(_flight_guard);
        drop(_p0_permit);

        let plan = options.plan(&sha, total)?;
        let body = if plan.metadata_only {
            Vec::new()
        } else if let Some(mem_bytes) = captured_body.take_if_complete(plan.read_range, total) {
            mem_bytes
        } else {
            self.storage
                .read_blob_slice(&sha, plan.read_range, false)?
                .ok_or_else(|| {
                    EngineError::Storage(StorageError::Io(
                        "committed_blob_missing_immediately".into(),
                    ))
                })?
                .0
        };
        verify_still_deliverable()?;
        Ok(plan.response(&sha, clean_path, total, false, body))
    }
}
