//! 普通请求与 Android 续窗共用同一份交付快照，回源恢复不能重新绑定到新一代信息流。
use super::{EngineError, GameWarsEngine, RequestOptions, FIRST_WINDOW_BYTES};
use crate::engine::ControlState;
use crate::manifest::{is_hex64, is_safe_relative_path, is_valid_object_id};
use std::sync::atomic::Ordering;
use std::sync::Arc;

pub(super) struct Delivery<'a> {
    pub clean_path: &'a str,
    pub known_entry: Option<(Arc<str>, Option<u64>)>,
    pub trusted_manifest: bool,
    pub guard: DeliveryGuard<'a>,
}

pub(super) struct DeliveryGuard<'a> {
    pub publication_id: &'a str,
    pub feed_gen: u64,
    pub epoch: u64,
}

impl DeliveryGuard<'_> {
    pub fn validate(&self, ctrl: &ControlState) -> Result<(), EngineError> {
        if ctrl.revoked_publications.contains(self.publication_id) {
            return Err(EngineError::PublicationRevoked(self.publication_id.into()));
        }
        // 切换源地址也递增 feed_generation，不能把旧请求转发给新源。
        if ctrl.feed_generation != self.feed_gen {
            return Err(EngineError::SessionRevoked(
                "VFS_SUPERSEDED_BY_FEED_OR_ORIGIN_CHANGE".into(),
            ));
        }
        Ok(())
    }

    pub fn verify(&self, engine: &GameWarsEngine) -> Result<(), EngineError> {
        if engine.delivery_epoch.load(Ordering::Acquire) == self.epoch {
            Ok(())
        } else {
            self.validate(&engine.control.lock())
        }
    }
}

impl GameWarsEngine {
    pub(super) fn delivery<'a>(
        &self,
        publication_id: &'a str,
        rel_path: &'a str,
        require_authorized: bool,
    ) -> Result<Delivery<'a>, EngineError> {
        if !is_valid_object_id(publication_id) {
            return Err(EngineError::InvalidInput(publication_id.into()));
        }
        let clean_path = rel_path.trim_start_matches('/');
        if !is_safe_relative_path(clean_path) {
            return Err(EngineError::InvalidInput(clean_path.into()));
        }
        let ctrl = self.control.lock();
        if ctrl.revoked_publications.contains(publication_id) {
            return Err(EngineError::PublicationRevoked(publication_id.into()));
        }
        let reg = ctrl.manifests.get(publication_id);
        if require_authorized && reg.is_none() && !ctrl.feed.has_publication(publication_id) {
            return Err(EngineError::UnauthorizedPublication(publication_id.into()));
        }
        Ok(Delivery {
            clean_path,
            known_entry: reg.and_then(|m| m.get(clean_path)).cloned(),
            trusted_manifest: reg.is_some_and(|m| m.trusted_manifest),
            guard: DeliveryGuard {
                publication_id,
                feed_gen: ctrl.feed_generation,
                epoch: self.delivery_epoch.load(Ordering::Relaxed),
            },
        })
    }

    /// 借用完整验证后的续窗。回调期间不持有引擎或存储锁，返回后才回收缓冲区。
    pub fn with_vfs_window<T>(
        &self,
        publication_id: &str,
        rel_path: &str,
        etag: &str,
        total: u64,
        span: std::ops::Range<u64>,
        consume: impl FnOnce(&[u8]) -> T,
    ) -> Result<Option<T>, EngineError> {
        let len = usize::try_from(span.end.saturating_sub(span.start))
            .map_err(|_| EngineError::InvalidInput("INVALID_VFS_WINDOW".into()))?;
        let Some(bytes) =
            self.vfs_read_window(publication_id, rel_path, etag, total, span.start, len)?
        else {
            return Ok(None);
        };
        let result = consume(&bytes);
        if bytes.capacity() <= FIRST_WINDOW_BYTES as usize {
            self.storage.recycle_window(bytes);
        }
        Ok(Some(result))
    }

    /// 续窗只返回精确正文；None 表示首帧的强 ETag 或总长度已不匹配（412）。
    pub fn vfs_read_window(
        &self,
        publication_id: &str,
        rel_path: &str,
        etag: &str,
        total: u64,
        start: u64,
        length: usize,
    ) -> Result<Option<Vec<u8>>, EngineError> {
        if !(1..=FIRST_WINDOW_BYTES as usize).contains(&length)
            || total.saturating_sub(start) < length as u64
        {
            return Err(EngineError::InvalidInput("INVALID_VFS_WINDOW".into()));
        }
        let end = start + length as u64 - 1;
        let delivery = self.delivery(publication_id, rel_path, false)?;
        let indexed = delivery.known_entry.as_ref().and_then(|(sha, size)| {
            if !delivery.trusted_manifest || !is_hex64(sha) {
                return None;
            }
            let blob = self.storage.indexed_blob(sha)?;
            (*size == Some(blob.size())).then_some((sha, blob))
        });
        if let Some((sha, blob)) = indexed {
            if start >= blob.size() {
                return Err(EngineError::RangeNotSatisfiable {
                    total_size: blob.size(),
                });
            }
            if total != blob.size()
                || etag.strip_prefix('"').and_then(|s| s.strip_suffix('"')) != Some(&sha[..32])
            {
                delivery.guard.verify(self)?;
                return Ok(None);
            }
            if let Ok(Some((bytes, actual))) = blob.read_window(start, end) {
                delivery.guard.verify(self)?;
                return Ok((actual == total && bytes.len() == length).then_some(bytes));
            }
        }
        // 缺块、截断或清单不完整时沿用普通单飞、校验和恢复，不重复获取控制面快照。
        let range = format!("bytes={start}-{end}");
        let res = self.resolve_delivery(
            delivery,
            RequestOptions {
                range: Some(&range),
                ..Default::default()
            },
            super::ReadPlan::response,
        )?;
        Ok((res.status == 206
            && res.etag == etag
            && res.total_size == total
            && res.body.len() == length
            && res.content_range.as_deref() == Some(&format!("bytes {start}-{end}/{total}")))
        .then_some(res.body))
    }
}
