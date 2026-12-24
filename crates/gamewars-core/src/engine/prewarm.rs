//! 当前卡片的预热队列与有界调度。
use super::{ControlState, EngineError, GameWarsEngine};
use crate::engine_io::AssetFlight;
use crate::feed::{FeedClipCard, FeedGameItem};
use crate::scheduler::{IoJob, IoPriority, SchedulerPermit};
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicUsize, Ordering};

// 小批量热启动时避免创建短命线程。较大的批次仍可从并行文件检查中获益。
const MAX_INLINE_HOT_JOBS: usize = 6;

#[derive(Eq, PartialEq, Ord, PartialOrd)]
enum LaunchKey<'a> {
    Blob(&'a str, u64),
    Path(&'a str),
}

fn launch_paths<'a>(
    item: &'a FeedGameItem,
    slice: Option<&'a FeedClipCard>,
) -> impl Iterator<Item = &'a String> {
    std::iter::once(&item.entry_path)
        .chain(slice.and_then(|clip| clip.preset_path.as_ref()))
        .chain(&item.boot_files)
        .chain(slice.into_iter().flat_map(|clip| &clip.preload_files))
}

impl GameWarsEngine {
    pub(crate) fn enqueue_current_card_prewarm_locked(&self, ctrl: &mut ControlState) {
        let mut sched = self.scheduler.lock();
        if sched.is_play_mode_locked() {
            return;
        }
        let gen = sched.bump_background_generation();
        let Some(item) = ctrl.feed.current_game() else {
            return;
        };
        let files = ctrl.manifests.get(&item.publication_id);
        let mut seen = BTreeSet::new();
        for p in launch_paths(item, ctrl.feed.launch_slice()) {
            // 保留入口、预设的先后顺序；只有可信清单中的同摘要同长度别名才共用名额。
            let key = match files.and_then(|m| m.trusted_blob(p)) {
                Some((sha, size)) => LaunchKey::Blob(sha, size),
                None => LaunchKey::Path(p),
            };
            if !seen.insert(key) {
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

    pub(crate) fn active_prewarm_generation(&self) -> Option<u64> {
        let sched = self.scheduler.lock();
        (!self.is_play_io_locked() && !sched.is_play_mode_locked())
            .then_some(sched.background_generation())
    }

    // 横滑或换游戏时只续用新卡仍需要的启动块，旧批次依旧不能取新队列。
    pub(crate) fn check_prewarm_download(
        &self,
        generation: &mut u64,
        feed_generation: u64,
        publication: &str,
        path: &str,
    ) -> Result<(), EngineError> {
        let stale = || EngineError::SessionRevoked("PREWARM_SUPERSEDED".into());
        if self.active_prewarm_generation().ok_or_else(stale)? == *generation {
            return Ok(());
        }
        // 只在换代时检查新卡片，遵守先控制面、后调度器的锁顺序。
        let ctrl = self.control.lock();
        let game = ctrl.feed.current_game().ok_or_else(stale)?;
        if ctrl.feed_generation != feed_generation
            || ctrl.revoked_publications.contains(publication)
            || ctrl.revoked_publications.contains(&game.publication_id)
        {
            return Err(stale());
        }
        let source = ctrl
            .manifests
            .get(publication)
            .and_then(|m| m.trusted_blob(path));
        let current = ctrl.manifests.get(&game.publication_id);
        if !launch_paths(game, ctrl.feed.launch_slice()).any(|p| {
            (game.publication_id == publication && p == path)
                || source.is_some_and(|id| current.and_then(|m| m.trusted_blob(p)) == Some(id))
        }) {
            return Err(stale());
        }
        *generation = self.active_prewarm_generation().ok_or_else(stale)?;
        Ok(())
    }

    pub fn pending_prewarm_count(&self) -> usize {
        self.scheduler.lock().pending_background_count()
    }

    fn prewarm_batch(&self, max_files: usize, concurrency: usize) -> (u64, usize, usize) {
        // 按控制面 → 调度器顺序获取同一批次。只查内存索引，不在锁内探盘。
        let ctrl = self.control.try_lock();
        let mut sched = self.scheduler.lock();
        let mut count = max_files.min(sched.pending_background_count());
        // 切卡后旧下载可能仍在服务新卡。先做独立任务，避免重复占用后台名额等同一把锁。
        // 仅做调度提示，控制面繁忙时沿用原路径；真正下载和前台读取仍由 VFS 串行校验。
        if count > 0 && sched.inflight_counts() != (0, 0) {
            if let Some(ctrl) = ctrl.as_ref() {
                let flights = self.inflight_fetches.lock();
                count = sched.defer_busy_prewarm(count, |job| {
                    let Some((publication, path)) = job.key.split_once(':') else {
                        return false;
                    };
                    let Some((sha, size)) = ctrl
                        .manifests
                        .get(publication)
                        .and_then(|m| m.trusted_blob(path))
                    else {
                        return false;
                    };
                    let key = AssetFlight::blob_key(ctrl.feed_generation, size, sha);
                    flights.get(&key).is_some_and(|flight| flight.is_busy())
                });
            }
        }
        let mut workers = concurrency.clamp(1, 4).min(count);
        if workers > 1 && count <= MAX_INLINE_HOT_JOBS {
            let blobs = sched.pending_background_jobs().take(count).map(|job| {
                let (publication, path) = job.key.split_once(':')?;
                ctrl.as_ref()?
                    .manifests
                    .get(publication)?
                    .trusted_blob(path)
            });
            // 仅改变线程数：文件被外部删除或截断时仍由 VFS 检测、失效和重新下载。
            if self.storage.all_indexed(blobs) {
                workers = 1;
            }
        }
        (sched.background_generation(), count, workers)
    }

    /// 多路有界并发预热当前卡片队列：
    /// - 共享 `ZeroStutterScheduler` 的后台名额上限（默认 4 路），充分利用 HTTP keep-alive 池；
    /// - 每轮逐项摘取任务并核验 `background_generation` 与 `play_io_circuit_breaker`，切卡/开玩立即止损。
    pub fn prewarm_parallel(&self, max_files: usize, concurrency: usize) -> usize {
        if max_files == 0 || self.is_play_io_locked() {
            return 0;
        }
        let (generation, count, workers) = self.prewarm_batch(max_files, concurrency);
        if count == 0 {
            return 0;
        }
        let claimed = AtomicUsize::new(0);
        let warmed = AtomicUsize::new(0);
        let run = || {
            while claimed.fetch_add(1, Ordering::Relaxed) < count {
                let (job, _permit) = {
                    let mut sched = self.scheduler.lock();
                    // 在出队前核对批次；切卡后新任务自身的代际合法，但不属于旧工作线程。
                    if self.is_play_io_locked()
                        || sched.is_play_mode_locked()
                        || generation != sched.background_generation()
                    {
                        break;
                    }
                    let Some(job) = sched.poll_next() else {
                        break;
                    };
                    let permit = SchedulerPermit::wrap(self.scheduler.clone(), job.priority);
                    (job, permit)
                };
                if let Some((pub_id, path)) = job.key.split_once(':') {
                    if self.vfs_prewarm_only(pub_id, path, generation).is_ok() {
                        warmed.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
        };
        // 调用者本就在阻塞任务中；仅为额外通道创建线程。
        if workers == 1 {
            run();
        } else {
            std::thread::scope(|scope| {
                for _ in 1..workers {
                    scope.spawn(&run);
                }
                run();
            });
        }
        let warmed = warmed.into_inner();
        if warmed > 0 {
            self.prewarm_pin_index(generation);
        }
        warmed
    }

    fn prewarm_pin_index(&self, generation: u64) {
        let build = {
            let ctrl = self.control.lock();
            if self.is_play_io_locked()
                || self.scheduler.lock().background_generation() != generation
            {
                return;
            }
            ctrl.feed
                .current_game()
                .and_then(|game| ctrl.manifests.get(&game.publication_id))
                .and_then(|files| files.pending_pin_index())
        };
        // 只准备索引，不在信息流态锁定磁盘块。遍历与哈希都不持有控制锁。
        if let Some(build) = build {
            build();
        }
    }

    pub fn prewarm_step(&self, max_files: usize) -> usize {
        self.prewarm_parallel(max_files, 1)
    }
}

#[test]
fn reselect_keeps_card_progress_but_allows_retry_and_reimport() {
    let dir = tempfile::tempdir().unwrap();
    let engine = GameWarsEngine::new(
        dir.path(),
        32 << 20,
        "test",
        Some("http://127.0.0.1:1".into()),
    )
    .unwrap();
    let sample =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples/sky-blade-bastion");
    let mut game = engine.import_local_sample_dir(&sample).unwrap();
    let id = game.publication_id.clone();
    let selected = engine.load_feed_items(vec![game.clone()]).clip_index;
    let count = engine.pending_prewarm_count();
    assert!(count > 2);
    let generation = engine.active_prewarm_generation();
    let next = engine.control.lock().next_job_id;
    for remaining in (1..count).rev() {
        assert_eq!(engine.prewarm_step(1), 1);
        assert!(engine.jump_to_publication(&id));
        assert_eq!(engine.select_clip(selected).clip_index, selected);
        assert_eq!(engine.pending_prewarm_count(), remaining);
    }
    assert_eq!(engine.active_prewarm_generation(), generation);
    assert_eq!(engine.control.lock().next_job_id, next);
    assert_eq!(engine.prewarm_step(1), 1);
    assert_eq!(engine.pending_prewarm_count(), 0);
    engine.select_clip(selected);
    assert_eq!(engine.pending_prewarm_count(), count);
    game.boot_files.push("old.bin".into());
    engine.load_feed_items(vec![game]);
    assert_eq!(engine.pending_prewarm_count(), count + 1);
    engine.import_local_sample_dir(&sample).unwrap();
    assert_eq!(engine.pending_prewarm_count(), count);
    assert!(engine
        .scheduler
        .lock()
        .pending_background_jobs()
        .all(|job| !job.key.ends_with(":old.bin")));
    let generation = engine.active_prewarm_generation();
    assert_eq!(engine.select_clip(2).clip_index, 2);
    assert_ne!(engine.active_prewarm_generation(), generation);
    engine.enter_play(false);
    assert!(engine.is_play_io_locked());
    assert!(engine.jump_to_publication(&id));
    assert!(!engine.is_play_io_locked());
    assert!(engine.pending_prewarm_count() > 0);
}

#[test]
fn hot_batch_uses_caller_and_only_trusted_aliases_share_a_slot() {
    use super::RegisteredGameFiles;
    use sha2::{Digest, Sha256};

    let dir = tempfile::tempdir().unwrap();
    let engine = GameWarsEngine::new(dir.path(), 32 << 20, "test", None).unwrap();
    let sample =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples/sky-blade-bastion");
    let mut game = engine.import_local_sample_dir(&sample).unwrap();
    game.publication_id = "pub-batch".into();
    game.entry_path = "entry.html".into();
    game.boot_files = vec!["alias.html".into(), "boot.bin".into(), "boot.bin".into()];
    for clip in &mut game.clips {
        clip.preset_path = Some("preset.json".into());
        clip.preload_files.clear();
    }
    let bodies = [b"entry", b"scene", b"extra"];
    let hashes = bodies.map(|b| hex::encode(Sha256::digest(b)));
    let files = |alias_size| {
        RegisteredGameFiles::trusted([
            ("entry.html".into(), (hashes[0].clone(), Some(5))),
            ("preset.json".into(), (hashes[1].clone(), Some(5))),
            ("alias.html".into(), (hashes[0].clone(), alias_size)),
            ("boot.bin".into(), (hashes[2].clone(), Some(5))),
        ])
    };
    let load = |manifest| {
        engine
            .control
            .lock()
            .manifests
            .insert(game.publication_id.clone(), manifest);
        engine.load_feed_items(vec![game.clone()]);
    };
    let mut untrusted = files(Some(5));
    untrusted.trusted_manifest = false;
    for other in [untrusted, files(None), files(Some(6))] {
        load(other);
        assert_eq!(engine.pending_prewarm_count(), 4);
    }
    load(files(Some(5)));
    assert_eq!(engine.pending_prewarm_count(), 3);
    assert_eq!(engine.prewarm_batch(32, 4).2, 3);
    for i in 0..2 {
        engine
            .storage
            .put_blob_verified(&hashes[i], bodies[i], None)
            .unwrap();
    }
    assert_eq!(engine.prewarm_batch(2, 4).2, 1);
    assert_eq!(engine.prewarm_batch(3, 4).2, 3);
    engine
        .storage
        .put_blob_verified(&hashes[2], bodies[2], None)
        .unwrap();
    assert_eq!(engine.prewarm_batch(32, 4).2, 1);
    {
        let _busy = engine.control.lock();
        assert_eq!(engine.prewarm_batch(32, 4).2, 3);
    }
    assert_eq!(engine.prewarm_parallel(32, 4), 3);
    assert_eq!(engine.pending_prewarm_count(), 0);
    let hit = engine.vfs_resolve("pub-batch", "alias.html", None).unwrap();
    assert_eq!(hit.body, bodies[0]);
    assert!(hit.from_disk_cache);
}
