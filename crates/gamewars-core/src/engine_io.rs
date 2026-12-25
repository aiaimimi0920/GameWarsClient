//! VFS 数据面：锁外读盘与回源、条件协商和交付前代际校验。
mod capture;
mod delivery;
mod flight;
mod range;
mod session;

pub use range::parse_single_http_range;

use crate::cloud::CloudError;
use crate::engine::{EngineError, GameWarsEngine};
use crate::manifest::{content_type_for_path, is_hex64};
use crate::storage::StorageError;
use capture::{CapturedBody, RangeTeeWriter};
use delivery::Delivery;
pub(crate) use flight::AssetFlight;
use serde::{Deserialize, Serialize};
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::Write;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

const P0_WAIT_TIMEOUT: Duration = Duration::from_secs(12);
const FIRST_WINDOW_BYTES: u64 = 256 * 1024;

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
            Some((start, end.min(start.saturating_add(FIRST_WINDOW_BYTES - 1))))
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

#[cfg(test)]
thread_local! {
    pub(crate) static RESPONSE_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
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
        #[cfg(test)]
        RESPONSE_BUILDS.set(RESPONSE_BUILDS.get() + 1);
        let mut etag = String::with_capacity(34);
        etag.push('"');
        etag.push_str(&sha[..32]);
        etag.push('"');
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
            content_range: self.range.map(|(start, end)| {
                // 1 GiB 内的偏移和总长各至多十位，超出仍由 String 正常增长。
                let mut header = String::with_capacity(38);
                write!(header, "bytes {start}-{end}/{size}").unwrap();
                header
            }),
            etag,
            from_disk_cache: cached,
            body,
        }
    }
}

impl GameWarsEngine {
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
        let delivery = self.delivery(publication_id, rel_path, false)?;
        self.resolve_delivery(
            delivery,
            RequestOptions {
                prewarm: Some(generation),
                ..Default::default()
            },
            // 仍执行文件检查、完整性校验与交付复核，但不构造无人使用的 HTTP 响应头。
            |_, _, _, _, _, _| (),
        )
    }

    fn vfs_resolve_inner(
        &self,
        publication_id: &str,
        rel_path: &str,
        options: RequestOptions<'_>,
    ) -> Result<VfsResponse, EngineError> {
        let delivery = self.delivery(publication_id, rel_path, options.require_authorized)?;
        self.resolve_delivery(delivery, options, ReadPlan::response)
    }

    fn resolve_delivery<T>(
        &self,
        delivery: Delivery<'_>,
        options: RequestOptions<'_>,
        finish: impl Fn(&ReadPlan, &str, &str, u64, bool, Vec<u8>) -> T,
    ) -> Result<T, EngineError> {
        let Delivery {
            clean_path,
            known_entry,
            trusted_manifest,
            guard: delivery,
        } = delivery;
        let publication_id = delivery.publication_id;
        let feed_gen = delivery.feed_gen;
        let epoch = delivery.epoch;
        let verify_still_deliverable = || delivery.verify(self);
        let cached =
            |sha: &str, joined: Option<Arc<CapturedBody>>| -> Result<Option<T>, EngineError> {
                let Some(blob) = self.storage.indexed_blob(sha) else {
                    return Ok(None);
                };
                let plan = options.plan(sha, blob.size())?;
                // 可信清单与磁盘索引一致时，HEAD/304 只需索引元数据。预热必须检查文件仍在。
                let trusted_match = || {
                    trusted_manifest
                        && known_entry.as_ref().is_some_and(|(known, size)| {
                            known.as_ref() == sha && *size == Some(blob.size())
                        })
                };
                if (options.head || plan.not_modified) && trusted_match() {
                    blob.touch();
                    verify_still_deliverable()?;
                    return Ok(Some(finish(
                        &plan,
                        sha,
                        clean_path,
                        blob.size(),
                        true,
                        Vec::new(),
                    )));
                }
                // 等待者只复用已提交的可信窗口，仍检查文件存在和大小，不共享发布授权或响应头。
                let shared = joined
                    .filter(|_| !plan.metadata_only && trusted_match())
                    .and_then(|window| window.read(plan.read_range, blob.size()));
                let Some((bytes, total)) =
                    (match blob.read(plan.read_range, plan.metadata_only || shared.is_some()) {
                        Ok(res) => res,
                        Err(StorageError::RangeNotSatisfiable { total_size }) => {
                            return Err(EngineError::RangeNotSatisfiable { total_size });
                        }
                        Err(_) => None,
                    })
                else {
                    return Ok(None);
                };
                verify_still_deliverable()?;
                Ok(Some(finish(
                    &plan,
                    sha,
                    clean_path,
                    total,
                    true,
                    shared.unwrap_or(bytes),
                )))
            };
        let mut cold_plan = None;
        if let Some((sha, known_size)) = &known_entry {
            if !is_hex64(sha) {
                return Err(EngineError::IntegrityViolation(format!(
                    "{clean_path}: invalid manifest sha256"
                )));
            }
            if let Some(hit) = cached(sha, None)? {
                return Ok(hit);
            }
            if trusted_manifest {
                if let Some(total) = *known_size {
                    let plan = options.plan(sha, total)?;
                    verify_still_deliverable()?;
                    if options.head || plan.not_modified {
                        return Ok(finish(&plan, sha, clean_path, total, false, Vec::new()));
                    }
                    cold_plan = Some((plan, total));
                }
            }
        } else if trusted_manifest {
            return Err(EngineError::NotFound(format!(
                "{publication_id}/{clean_path}"
            )));
        }

        // 只有可信清单按内容合并；等待者仍须复核自己的发布状态。
        let flight_key = match &known_entry {
            Some((sha, Some(size))) if trusted_manifest => {
                AssetFlight::blob_key(feed_gen, *size, sha)
            }
            Some((sha, _)) => format!("{publication_id}:sha:{sha}"),
            None => format!("{publication_id}:path:{clean_path}"),
        };
        let flight = self.asset_flight(flight_key);
        let recheck = || -> Result<_, EngineError> {
            let ctrl = self.control.lock();
            delivery.validate(&ctrl)?;
            Ok((
                ctrl.manifests
                    .get(publication_id)
                    .and_then(|m| m.get(clean_path))
                    .map(|(s, _)| s.clone()),
                ctrl.api_client.clone(),
            ))
        };
        let foreground = options.prewarm.is_none();
        let guard = match flight.enter(foreground) {
            flight::Admission::Exclusive(guard) => guard,
            flight::Admission::Shared(window) => {
                if let Some(sha) = recheck()?.0 {
                    if let Some(hit) = cached(&sha, Some(window))? {
                        return Ok(hit);
                    }
                }
                // 快照交接后文件可能被逐出。只重入一次，独占复查后才允许重新回源。
                flight.acquire(foreground)
            }
        };
        let (recheck_sha, client) = recheck()?;
        if let Some(sha) = recheck_sha.as_deref() {
            if let Some(hit) = cached(sha, None)? {
                return Ok(hit);
            }
        }

        let _p0_permit = if let Some(generation) = options.prewarm {
            if self.active_prewarm_generation() != Some(generation) {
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
        let mut tee_writer = RangeTeeWriter::new(tmp_file, &options, cold_plan.as_ref());
        let mut download_generation = options.prewarm;
        let fetch_res =
            client.fetch_asset_checked(publication_id, clean_path, &mut tee_writer, || {
                // 前台等待者可以接管预热，但不能延长已下架或已切源的下载。
                verify_still_deliverable()?;
                if let Some(generation) = &mut download_generation {
                    if !flight.has_foreground_waiter() {
                        self.check_prewarm_download(
                            generation,
                            feed_gen,
                            publication_id,
                            clean_path,
                        )?;
                    }
                }
                Ok(())
            });

        let (sha, total, upstream_sha) = match fetch_res {
            Ok(res) => {
                if let Err(e) = tee_writer.flush() {
                    tee_writer.discard();
                    let _ = fs::remove_file(&tmp_path);
                    return Err(EngineError::Storage(StorageError::Io(e.to_string())));
                }
                res
            }
            Err(EngineError::Cloud(CloudError::PublicationRevoked(reason))) => {
                tee_writer.discard();
                let _ = fs::remove_file(&tmp_path);
                self.evict_unlisted_publication_if_generation(
                    publication_id,
                    client.origin(),
                    feed_gen,
                );
                verify_still_deliverable()?;
                return Err(EngineError::PublicationRevoked(reason));
            }
            Err(EngineError::Cloud(CloudError::AssetNotFound(msg))) => {
                tee_writer.discard();
                let _ = fs::remove_file(&tmp_path);
                return Err(EngineError::NotFound(msg));
            }
            Err(err) => {
                tee_writer.discard();
                let _ = fs::remove_file(&tmp_path);
                return Err(err);
            }
        };
        // 关闭文件句柄再重命名；窗口必须等整块摘要、长度和交付代际校验通过后才能返回。
        let captured_body = tee_writer.finish();

        if let Some((ref expected_sha, expected_size)) = known_entry {
            if sha != expected_sha.as_ref() {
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
            delivery.validate(&ctrl)?;
            ctrl.manifests
                .entry(publication_id.to_string())
                .or_default()
                .record_verified(clean_path, &sha, total);
        }
        drop(_p0_permit);
        let captured_body = guard.finish(captured_body, cold_plan.is_some(), foreground);

        let plan = match cold_plan {
            Some((plan, _)) => plan,
            None => options.plan(&sha, total)?,
        };
        let body = if plan.metadata_only {
            Vec::new()
        } else if let Some(mem_bytes) =
            captured_body.and_then(|b| b.take_if_complete(plan.read_range, total))
        {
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
        Ok(finish(&plan, &sha, clean_path, total, false, body))
    }
}
