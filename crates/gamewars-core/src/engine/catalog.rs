//! 本地游戏导入与远端信息流清单注册。
use super::*;
use crate::feed::FeedClipCard;
use crate::manifest::pack_game_directory;
use crate::storage::PlayPins;
use std::sync::OnceLock;

#[cfg(test)]
mod delta_tests;

// 后台只持有当前清单快照。换版、撤销或改路径后，旧任务不能给新清单写入索引。
#[derive(Clone, Debug, Default)]
struct ManifestSnapshot {
    files: BTreeMap<String, (Arc<str>, Option<u64>)>,
    pins: OnceLock<PlayPins>,
}

impl ManifestSnapshot {
    fn play_pins(&self) -> &PlayPins {
        self.pins.get_or_init(|| {
            Arc::new(
                self.files
                    .values()
                    .map(|(sha, _)| Arc::clone(sha))
                    .collect(),
            )
        })
    }
}

#[derive(Debug, Default)]
pub(crate) struct RegisteredGameFiles {
    snapshot: Arc<ManifestSnapshot>,
    // 仅完整的远端版本可用于增量协商，本地导入或临时回源补录均不可。
    remote_version: Option<String>,
    pub(crate) trusted_manifest: bool,
}

impl RegisteredGameFiles {
    pub(crate) fn trusted(
        files: impl IntoIterator<Item = (String, (String, Option<u64>))>,
    ) -> Self {
        Self {
            snapshot: Arc::new(ManifestSnapshot {
                files: files
                    .into_iter()
                    .map(|(path, (sha, size))| (path, (Arc::from(sha), size)))
                    .collect(),
                pins: OnceLock::new(),
            }),
            trusted_manifest: true,
            remote_version: None,
        }
    }

    pub(crate) fn get(&self, path: &str) -> Option<&(Arc<str>, Option<u64>)> {
        self.snapshot.files.get(path)
    }

    pub(super) fn trusted_blob(&self, path: &str) -> Option<(&str, u64)> {
        if !self.trusted_manifest {
            return None;
        }
        let (sha, size) = self.get(path)?;
        Some((sha.as_ref(), (*size)?))
    }

    pub(crate) fn record_verified(&mut self, path: &str, sha: &str, size: u64) {
        if let Some((known, len)) = self.get(path) {
            if known.as_ref() == sha {
                if *len != Some(size) {
                    self.remote_version = None;
                    let snapshot = Arc::make_mut(&mut self.snapshot);
                    snapshot.files.get_mut(path).expect("verified path").1 = Some(size);
                }
                return;
            }
        }
        self.remote_version = None;
        let snapshot = Arc::make_mut(&mut self.snapshot);
        snapshot
            .files
            .insert(path.into(), (Arc::from(sha), Some(size)));
        snapshot.pins.take();
    }

    // 未预热就开玩时仍同步兜底；并发预热和开玩只构造一份索引。
    pub(super) fn play_pins(&self) -> PlayPins {
        Arc::clone(self.snapshot.play_pins())
    }

    pub(super) fn pending_pin_index(&self) -> Option<impl FnOnce()> {
        if !self.trusted_manifest || self.snapshot.pins.get().is_some() {
            return None;
        }
        let snapshot = Arc::clone(&self.snapshot);
        Some(move || {
            snapshot.play_pins();
        })
    }
}

#[test]
fn only_the_warmed_card_prepares_pins_without_activating_them() {
    let dir = tempfile::tempdir().unwrap();
    let engine = GameWarsEngine::new(dir.path(), 32 << 20, "test", None).unwrap();
    let samples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples");
    let a = engine
        .import_local_sample_dir(&samples.join("sky-blade-bastion"))
        .unwrap();
    let b = engine
        .import_local_sample_dir(&samples.join("neon-drift-circuit"))
        .unwrap();
    let ready = |game: &FeedGameItem| {
        engine.control.lock().manifests[&game.publication_id]
            .snapshot
            .pins
            .get()
            .is_some()
    };
    engine.load_feed_items(vec![a.clone(), b.clone()]);
    assert!(!ready(&a) && !ready(&b));
    assert_eq!(engine.prewarm_step(1), 1);
    assert!(ready(&a) && !ready(&b));
    engine.swipe_game(1);
    assert_eq!(engine.prewarm_parallel(2, 2), 2);
    assert!(ready(&b));
    assert_eq!(engine.storage.stats(0).pinned_blob_count, 0);
    engine.enter_play(false);
    assert!(engine.storage.stats(0).pinned_blob_count > 0);
}

#[test]
fn pending_index_is_bound_to_the_verified_manifest() {
    let mut reg = RegisteredGameFiles::trusted([("entry".into(), ("old".into(), Some(7)))]);
    let warm = reg.pending_pin_index().unwrap();
    let original = Arc::clone(&reg.snapshot);
    reg.record_verified("entry", "old", 7);
    assert!(Arc::ptr_eq(&original, &reg.snapshot));
    reg.record_verified("entry", "new", 8);
    warm();
    assert!(original.pins.get().unwrap().contains("old"));
    assert!(reg.snapshot.pins.get().is_none());
    assert!(reg.play_pins().contains("new"));
    assert!(!reg.play_pins().contains("old"));
    assert!(reg.pending_pin_index().is_none());
    assert!(RegisteredGameFiles::default().pending_pin_index().is_none());
}

#[test]
fn pin_index_reuses_verified_hashes_and_tracks_path_replacement() {
    let mut files = RegisteredGameFiles::trusted([("a".into(), ("old".into(), None))]);
    let initial = files.play_pins();
    assert!(Arc::ptr_eq(
        initial.get("old").unwrap(),
        &files.get("a").unwrap().0
    ));
    files.record_verified("a", "old", 7);
    assert!(Arc::ptr_eq(&initial, &files.play_pins()));
    files.record_verified("a", "new", 8);
    let next = files.play_pins();
    assert!(initial.contains("old") && !initial.contains("new"));
    assert!(next.contains("new") && !next.contains("old"));
}

impl GameWarsEngine {
    pub fn import_local_sample_dir(&self, source_dir: &Path) -> Result<FeedGameItem, EngineError> {
        let (bundle, blob_paths) = pack_game_directory(source_dir, None)
            .map_err(|e| EngineError::InvalidInput(e.to_string()))?;
        let pub_id = format!("local-{}", bundle.manifest.slug);
        let game_id = format!("game-{}", bundle.manifest.slug);
        let ver_id = format!("ver-{}-1", bundle.manifest.slug);

        self.storage.put_blobs_from_paths_batch(&blob_paths)?;

        let registered = RegisteredGameFiles::trusted(
            bundle
                .files
                .into_iter()
                .map(|f| (f.path, (f.sha256, Some(f.size)))),
        );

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
        ctrl.manifests.insert(pub_id, registered);
        // 本地重新导入可沿用发布 ID 但改变启动文件，不能把旧队列当作新卡的进度。
        let replace_pending = ctrl
            .feed
            .current_game()
            .is_some_and(|current| current.publication_id == item.publication_id)
            && self.scheduler.lock().has_pending_card_jobs();
        ctrl.feed.upsert_item(item.clone());
        if replace_pending {
            self.enqueue_current_card_prewarm_locked(&mut ctrl);
        }
        Ok(item)
    }

    pub fn sync_remote_feed(&self, orientation: Option<&str>) -> Result<FeedSnapshot, EngineError> {
        let orient_key = orientation.unwrap_or("").trim().to_string();
        let (client, expected_origin, expected_feed_gen, expected_play_gen, cached_etag, known) = {
            let ctrl = self.control.lock();
            if ctrl.feed.is_playing() {
                return Err(EngineError::SessionRevoked("FEED_SYNC_SUPERSEDED".into()));
            }
            let etag = ctrl
                .last_feed_etag
                .as_ref()
                .filter(|(k, _)| k == &orient_key)
                .map(|(_, tag)| tag.clone());
            let known = if etag.is_some() {
                known_manifests(&ctrl)
            } else {
                BTreeMap::new()
            };
            (
                ctrl.api_client.clone(),
                ctrl.api_client.origin().to_string(),
                ctrl.feed_generation,
                ctrl.feed.play_generation(),
                etag,
                known,
            )
        };
        // 在控制锁外直接建立最终索引；提交时再检查源、信息流和游玩代际。
        let prepared = client.fetch_prepared_feed(
            orientation,
            cached_etag.as_deref(),
            &known,
            |files, version| {
                let mut manifest = RegisteredGameFiles::trusted(
                    files
                        .into_iter()
                        .map(|f| (f.path, (f.sha256, Some(f.size)))),
                );
                manifest.remote_version = version.map(str::to_owned);
                manifest
            },
        )?;
        let mut ctrl = self.control.lock();
        if ctrl.api_client.origin() != expected_origin
            || ctrl.feed_generation != expected_feed_gen
            || ctrl.feed.play_generation() != expected_play_gen
            || (cached_etag.is_some() && ctrl.last_feed_etag.is_none())
        {
            return Err(EngineError::SessionRevoked("FEED_SYNC_SUPERSEDED".into()));
        }
        let Some(mut page) = prepared else {
            return Ok(ctrl.feed.snapshot());
        };
        // 网络请求期间清单可能因撤销或回源补录而失效；先核对整页，再原子提交。
        for id in &page.reused {
            let valid = ctrl.manifests.get(id).is_some_and(|manifest| {
                known.get(id).is_some_and(|(version, count)| {
                    manifest.remote_version.as_ref() == Some(version)
                        && manifest.snapshot.files.len() == *count
                })
            });
            if !valid || ctrl.revoked_publications.contains(id) {
                return Err(EngineError::SessionRevoked("FEED_SYNC_SUPERSEDED".into()));
            }
        }
        self.advance_feed_locked(&mut ctrl);
        ctrl.last_feed_etag = page.etag.map(|tag| (orient_key, tag));
        // 远端页不能覆盖显式本地导入；失败不变更目录，空页只移除远端卡。
        let local_items: Vec<_> = ctrl
            .feed
            .items()
            .iter()
            .filter(|item| ctrl.local_publications.contains(&item.publication_id))
            .cloned()
            .collect();
        // 仅解除远端明确重新在架发布的版本撤销记录；单页缺席不是全局下架。
        for item in &page.items {
            ctrl.revoked_publications.remove(&item.publication_id);
        }
        // 旧服务可能没有 files，仅允许同一版本保留已有记录；换版绝不沿用旧路径。
        let mut retired = std::mem::take(&mut ctrl.manifests);
        for id in &ctrl.local_publications {
            if let Some((key, files)) = retired.remove_entry(id) {
                page.manifests.insert(key, files);
            }
        }
        for item in &page.items {
            let id = &item.publication_id;
            if page.manifests.contains_key(id) {
                continue;
            }
            if page.reused.contains(id)
                || ctrl
                    .feed
                    .items()
                    .iter()
                    .any(|old| old.publication_id == *id && old.version_id == item.version_id)
            {
                if let Some((key, files)) = retired.remove_entry(id) {
                    page.manifests.insert(key, files);
                }
            }
        }
        ctrl.manifests = page.manifests;
        page.items.extend(local_items);
        ctrl.feed.replace_items(page.items);
        self.enqueue_current_card_prewarm_locked(&mut ctrl);
        let snapshot = ctrl.feed.snapshot();
        drop(ctrl);
        drop(retired);
        Ok(snapshot)
    }

    pub fn load_feed_items(&self, items: Vec<FeedGameItem>) -> FeedSnapshot {
        let mut ctrl = self.control.lock();
        self.advance_feed_locked(&mut ctrl);
        ctrl.last_feed_etag = None;
        ctrl.feed.replace_items(items);
        self.enqueue_current_card_prewarm_locked(&mut ctrl);
        ctrl.feed.snapshot()
    }
}

fn known_manifests(ctrl: &ControlState) -> BTreeMap<String, (String, usize)> {
    ctrl.feed
        .items()
        .iter()
        .filter_map(|item| {
            let id = &item.publication_id;
            let manifest = ctrl.manifests.get(id)?;
            let version = manifest.remote_version.as_ref()?;
            let count = manifest.snapshot.files.len();
            // 小清单不额外携带协商头。只发送服务端规范的公开 UUID，不发送本地路径或身份。
            (count >= 8 && version == &item.version_id && feed_uuid(id) && feed_uuid(version))
                .then(|| (id.clone(), (version.clone(), count)))
        })
        .take(20)
        .collect()
}

fn feed_uuid(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(i, byte)| match i {
            8 | 13 | 18 | 23 => byte == b'-',
            14 => byte == b'4',
            19 => matches!(byte, b'8' | b'9' | b'a' | b'b'),
            _ => byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte),
        })
}
