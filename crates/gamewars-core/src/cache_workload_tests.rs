//! 同一工作负载可在优化前后对照；耗时仅作诊断，回归门槛由数据、磁盘读字节与索引一致性断言承担。
use crate::engine::{EngineError, GameWarsEngine, RegisteredGameFiles};
use crate::lru::ContentAddressedCache;
use crate::saves::AccountSaveStore;
use crate::storage::DiskStorageManager;
use sha2::{Digest, Sha256};
use std::sync::atomic::Ordering;
use std::time::Instant;

#[test]
fn first_play_after_entry_prewarm_workload() {
    let dir = tempfile::tempdir().unwrap();
    let engine = GameWarsEngine::new(dir.path(), 32 << 20, "test", None).unwrap();
    let sample =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples/sky-blade-bastion");
    let game = engine.import_local_sample_dir(&sample).unwrap();
    let id = &game.publication_id;
    let (sha, size) = engine.control.lock().manifests[id]
        .get(&game.entry_path)
        .unwrap()
        .clone();
    let mut warm = std::time::Duration::ZERO;
    let mut enter = std::time::Duration::ZERO;
    for _ in 0..24 {
        let files = (0..511)
            .map(|i| (format!("{i}.bin"), (format!("{i:064x}"), Some(4))))
            .chain([(game.entry_path.clone(), (sha.to_string(), size))]);
        let registered = RegisteredGameFiles::trusted(files);
        engine
            .control
            .lock()
            .manifests
            .insert(id.clone(), registered);
        engine.load_feed_items(vec![game.clone()]);
        let start = Instant::now();
        assert_eq!(engine.prewarm_step(1), 1);
        warm += start.elapsed();
        assert_eq!(engine.storage.stats(0).pinned_blob_count, 0);
        let start = Instant::now();
        assert!(engine.enter_play(false).active_ticket.is_some());
        enter += start.elapsed();
        assert_eq!(engine.storage.stats(0).pinned_blob_count, 512);
        engine.exit_play_to_feed();
    }
    eprintln!("512 unique hashes x 24: warm={warm:?}, first_enter={enter:?}");
}

#[test]
fn large_manifest_play_workload() {
    let dir = tempfile::tempdir().unwrap();
    let engine = GameWarsEngine::new(dir.path(), 32 << 20, "test", None).unwrap();
    let sample =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples/sky-blade-bastion");
    let game = engine.import_local_sample_dir(&sample).unwrap();
    let publication = game.publication_id;
    let mut files = (0..4096)
        .map(|i| (format!("{i}.bin"), (format!("{i:064x}"), Some(4))))
        .collect::<std::collections::BTreeMap<_, _>>();
    files.insert("alias.bin".into(), (format!("{:064x}", 1), Some(4)));
    engine
        .control
        .lock()
        .manifests
        .insert(publication.clone(), RegisteredGameFiles::trusted(files));
    let mut enter = std::time::Duration::ZERO;
    let mut exit = std::time::Duration::ZERO;
    for run in 0..=64 {
        let start = Instant::now();
        assert!(engine.enter_play(false).active_ticket.is_some());
        if run > 0 {
            enter += start.elapsed();
        }
        assert_eq!(engine.storage.stats(0).pinned_blob_count, 4096);
        let start = Instant::now();
        engine.exit_play_to_feed();
        if run > 0 {
            exit += start.elapsed();
        }
        assert_eq!(engine.storage.stats(0).pinned_blob_count, 0);
    }
    eprintln!("4096 unique hashes x 64: enter={enter:?}, exit={exit:?}");
    let body = b"resident";
    let sha = hex::encode(Sha256::digest(body));
    engine.storage.put_blob_verified(&sha, body, None).unwrap();
    let extra = b"newly fetched";
    let extra_sha = hex::encode(Sha256::digest(extra));
    {
        let mut ctrl = engine.control.lock();
        let reg = ctrl.manifests.get_mut(&publication).unwrap();
        reg.record_verified("new.bin", &sha, body.len() as u64);
    }
    engine.enter_play(false);
    assert_eq!(engine.storage.stats(0).pinned_blob_count, 4097);
    engine
        .storage
        .pin_blob_if_active_publication("another", &extra_sha);
    assert_eq!(engine.storage.stats(0).pinned_blob_count, 4097);
    engine
        .storage
        .put_blob_verified(&extra_sha, extra, Some(&publication))
        .unwrap();
    assert_eq!(engine.storage.stats(0).pinned_blob_count, 4098);
    engine.storage.clear_evictable_blobs().unwrap();
    assert!(engine.storage.has_blob(&sha) && engine.storage.has_blob(&extra_sha));
    engine.exit_play_to_feed();
    engine.enter_play(false);
    assert_eq!(
        engine.storage.stats(0).pinned_blob_count,
        4097,
        "额外补锁不得污染清单"
    );
    engine.exit_play_to_feed();
    engine.control.lock().manifests.insert(
        publication,
        RegisteredGameFiles::trusted([(
            "other.bin".into(),
            (extra_sha.clone(), Some(extra.len() as u64)),
        )]),
    );
    engine.enter_play(false);
    assert_eq!(engine.storage.stats(0).pinned_blob_count, 1);
    engine.storage.clear_evictable_blobs().unwrap();
    assert!(!engine.storage.has_blob(&sha) && engine.storage.has_blob(&extra_sha));
    engine.exit_play_to_feed();
    assert_eq!(engine.storage.clear_evictable_blobs().unwrap(), 1);
}

#[test]
fn cache_workload() {
    let dir = tempfile::tempdir().unwrap();
    let engine = GameWarsEngine::new(dir.path(), 16 << 20, "test", None).unwrap();
    let data = vec![42u8; 4096];
    let sha = hex::encode(Sha256::digest(&data));
    let expected_etag = format!("\"{}\"", &sha[..32]);
    engine.storage.put_blob_verified(&sha, &data, None).unwrap();
    engine.control.lock().manifests.insert(
        "pub-test".into(),
        RegisteredGameFiles::trusted([("asset.bin".into(), (sha, Some(4096)))]),
    );

    let start = Instant::now();
    for _ in 0..1000 {
        let res = engine
            .vfs_resolve_conditional("pub-test", "asset.bin", None, false, Some("\"stale\""))
            .unwrap();
        assert_eq!(res.status, 200);
        assert_eq!(res.body, data);
    }
    let stale = start.elapsed();

    let before_304 = engine.storage.payload_bytes_read.load(Ordering::Relaxed);
    let start = Instant::now();
    for _ in 0..1000 {
        let res = engine
            .vfs_resolve_conditional("pub-test", "asset.bin", None, false, Some(&expected_etag))
            .unwrap();
        assert_eq!(res.status, 304);
        assert!(res.body.is_empty());
    }
    let hit304 = start.elapsed();
    assert_eq!(
        engine.storage.payload_bytes_read.load(Ordering::Relaxed),
        before_304,
        "304 协商命中不得读取任何磁盘载荷字节"
    );

    let start = Instant::now();
    for _ in 0..1000 {
        let res = engine
            .vfs_resolve_request("pub-test", "asset.bin", None, true)
            .unwrap();
        assert!(res.body.is_empty());
        assert_eq!(res.total_size, 4096);
    }
    let head = start.elapsed();
    drop(engine);

    let source = dir.path().join("source");
    std::fs::create_dir(&source).unwrap();
    let mut files = Vec::new();
    for i in 0..512u32 {
        let path = source.join(i.to_string());
        std::fs::write(&path, i.to_le_bytes()).unwrap();
        files.push((hex::encode(Sha256::digest(i.to_le_bytes())), path));
    }
    let storage = DiskStorageManager::open(dir.path(), 16 << 20).unwrap();
    storage
        .put_blobs_from_paths_batch(files.iter().map(|(k, v)| (k, v)))
        .unwrap();
    drop(storage);

    let start = Instant::now();
    for _ in 0..8 {
        let reopened = DiskStorageManager::open(dir.path(), 16 << 20).unwrap();
        assert_eq!(reopened.stats(0).blob_count, 513);
    }
    let reopen = start.elapsed();

    let mut lru = ContentAddressedCache::new(8192);
    for n in 0..8192 {
        lru.insert_blob(format!("{:064x}", (n * 3571) % 8192), 1)
            .unwrap();
    }
    let start = Instant::now();
    for n in 0..64 {
        let victims = lru.insert_blob(format!("new-{n}"), 1).unwrap();
        assert_eq!(victims, [format!("{:064x}", (n * 3571) % 8192)]);
    }
    eprintln!(
        "stale={stale:?} hit304={hit304:?} head={head:?} reopen={reopen:?} eviction={:?}",
        start.elapsed()
    );
}

#[test]
fn conditional_negotiation_and_android_first_window_enforce_exact_bounds() {
    let dir = tempfile::tempdir().unwrap();
    let engine = GameWarsEngine::new(dir.path(), 8 << 20, "test", None).unwrap();
    let total = 300 * 1024usize;
    let data: Vec<u8> = (0..total).map(|i| (i % 251) as u8).collect();
    let sha = hex::encode(Sha256::digest(&data));
    let etag = format!("\"{}\"", &sha[..32]);

    // 未落盘但有可信清单时，匹配 ETag 直接走 MANIFEST 304 零回源
    engine.control.lock().manifests.insert(
        "pub-cond".into(),
        RegisteredGameFiles::trusted([("big.bin".into(), (sha.clone(), Some(total as u64)))]),
    );
    let manifest_304 = engine
        .vfs_resolve_authorized(
            "pub-cond",
            "big.bin",
            None,
            false,
            Some(&format!("W/{etag}, \"other\"")),
        )
        .unwrap();
    assert_eq!(manifest_304.status, 304);
    assert!(!manifest_304.from_disk_cache);
    assert!(manifest_304.body.is_empty());

    // 未知发布必须在单次授权接口被拦截为 UnauthorizedPublication
    assert!(matches!(
        engine.vfs_resolve_authorized("pub-unknown", "big.bin", None, false, None),
        Err(EngineError::UnauthorizedPublication(_))
    ));

    // 落盘后验证单次首窗接口（完整 GET 与显式 Range GET 均限 256 KiB）
    engine.storage.put_blob_verified(&sha, &data, None).unwrap();
    let full_first = engine
        .vfs_resolve_first_window("pub-cond", "big.bin", None)
        .unwrap();
    assert_eq!(full_first.status, 200);
    assert_eq!(full_first.content_range, None);
    assert_eq!(full_first.total_size, total as u64);
    assert_eq!(full_first.body.len(), 256 * 1024);
    assert_eq!(full_first.body, data[..256 * 1024]);

    let range_first = engine
        .vfs_resolve_first_window("pub-cond", "big.bin", Some("bytes=7-300011"))
        .unwrap();
    assert_eq!(range_first.status, 206);
    assert_eq!(
        range_first.content_range.as_deref(),
        Some("bytes 7-300011/307200")
    );
    assert_eq!(range_first.body.len(), 256 * 1024);
    assert_eq!(range_first.body, data[7..7 + 256 * 1024]);

    let suffix_first = engine
        .vfs_resolve_first_window("pub-cond", "big.bin", Some("bytes=-5"))
        .unwrap();
    assert_eq!(suffix_first.status, 206);
    assert_eq!(
        suffix_first.content_range.as_deref(),
        Some("bytes 307195-307199/307200")
    );
    assert_eq!(suffix_first.body, data[total - 5..]);

    // Android 首窗条件协商 304 快路径：命中 ETag 时 0 字节读盘
    let before_fw_304 = engine.storage.payload_bytes_read.load(Ordering::Relaxed);
    let fw_304 = engine
        .vfs_resolve_first_window_conditional("pub-cond", "big.bin", None, Some(&etag))
        .unwrap();
    assert_eq!(fw_304.status, 304);
    assert!(fw_304.body.is_empty());
    assert_eq!(
        engine.storage.payload_bytes_read.load(Ordering::Relaxed),
        before_fw_304
    );

    assert!(matches!(
        engine.vfs_resolve_first_window("pub-cond", "big.bin", Some("bytes=999999-")),
        Err(EngineError::RangeNotSatisfiable { total_size }) if total_size == total as u64
    ));

    // 撤销后立即 410，不受已缓存或 ETag 影响
    engine.evict_unlisted_publication("pub-cond");
    assert!(matches!(
        engine.vfs_resolve_authorized("pub-cond", "big.bin", None, false, Some(&etag)),
        Err(EngineError::PublicationRevoked(_))
    ));
}

#[test]
fn clean_reopen_skips_disk_rewrite_still_repairs_corruption_and_evicts_lru() {
    let dir = tempfile::tempdir().unwrap();
    let storage = DiskStorageManager::open(dir.path(), 65_536).unwrap();
    let blobs: Vec<(String, Vec<u8>)> = (0..3u8)
        .map(|i| {
            let payload = vec![i + 1; 24_000];
            let sha = hex::encode(Sha256::digest(&payload));
            (sha, payload)
        })
        .collect();
    storage
        .put_blob_verified(&blobs[0].0, &blobs[0].1, None)
        .unwrap();
    storage
        .put_blob_verified(&blobs[1].0, &blobs[1].1, None)
        .unwrap();
    // 触摸 blobs[0]，使 blobs[1] 成为最旧未锁定块
    assert!(storage
        .read_blob_slice(&blobs[0].0, None, true)
        .unwrap()
        .is_some());
    let evicted = storage
        .put_blob_verified(&blobs[2].0, &blobs[2].1, None)
        .unwrap();
    assert_eq!(evicted, vec![blobs[1].0.clone()]);
    drop(storage);

    // 干净重开不应重写 cache-index.json
    let index_path = dir.path().join("cache-index.json");
    let before_bytes = std::fs::read(&index_path).unwrap();
    let before_mtime = std::fs::metadata(&index_path).unwrap().modified().unwrap();
    let reopened = DiskStorageManager::open(dir.path(), 65_536).unwrap();
    assert_eq!(reopened.stats(0).blob_count, 2);
    assert_eq!(std::fs::read(&index_path).unwrap(), before_bytes);
    assert_eq!(
        std::fs::metadata(&index_path).unwrap().modified().unwrap(),
        before_mtime
    );
    drop(reopened);

    // 注入孤儿块并截断 blobs[0]，重开必须自动清理孤儿并修复索引
    let orphan_path = dir
        .path()
        .join("blobs")
        .join("ff")
        .join("ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff");
    std::fs::create_dir_all(orphan_path.parent().unwrap()).unwrap();
    std::fs::write(&orphan_path, b"orphan").unwrap();
    let corrupt_path = dir
        .path()
        .join("blobs")
        .join(&blobs[0].0[..2])
        .join(&blobs[0].0);
    std::fs::write(&corrupt_path, b"short").unwrap();

    let repaired = DiskStorageManager::open(dir.path(), 65_536).unwrap();
    assert!(!orphan_path.exists());
    assert!(!corrupt_path.exists());
    assert_eq!(repaired.stats(0).blob_count, 1);
    assert!(repaired.has_blob(&blobs[2].0));

    // 只读探测空存档槽不应在磁盘上创建空目录
    let saves = AccountSaveStore::open(dir.path()).unwrap();
    assert!(saves
        .read_save("guest", "game-never-saved", "progress")
        .unwrap()
        .is_none());
    assert!(saves
        .delete_local_save("guest", "game-never-saved", "progress")
        .unwrap()
        .is_none());
    assert!(!dir
        .path()
        .join("saves")
        .join("guest")
        .join("game-never-saved")
        .exists());
}
