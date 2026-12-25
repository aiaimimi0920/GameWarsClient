use super::*;
use std::net::TcpStream;
use std::time::Instant;

const LIMIT: Duration = Duration::from_secs(5);
const WINDOW: usize = 64 * 1024;

// 不发送尾部，避免把上游正常 EOF / 截断误当成引擎主动停止。
fn start_download(listener: &TcpListener, body: &[u8], with_length: bool) -> TcpStream {
    let (mut socket, _) = listener.accept().unwrap();
    socket.set_read_timeout(Some(LIMIT)).unwrap();
    socket.set_write_timeout(Some(LIMIT)).unwrap();
    let mut request = Vec::new();
    let mut b = [0];
    while !request.ends_with(b"\r\n\r\n") {
        socket.read_exact(&mut b).unwrap();
        request.push(b[0]);
    }
    assert!(request.starts_with(b"GET /v1/games/play/pub-test/large.bin "));
    write!(socket, "HTTP/1.1 200 OK\r\nConnection: close\r\n").unwrap();
    if with_length {
        write!(socket, "Content-Length: {}\r\n", body.len()).unwrap();
    }
    socket.write_all(b"\r\n").unwrap();
    socket.write_all(&body[..WINDOW / 2]).unwrap();
    socket
}

fn setup(dir: &std::path::Path, body: &[u8]) -> (GameWarsEngine, TcpListener, String) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let engine = GameWarsEngine::new(dir, 8 << 20, "test", Some(origin)).unwrap();
    let sha = register(&engine, "large.bin", body);
    enqueue(&engine, "large.bin");
    (engine, listener, sha)
}

#[test]
fn stale_large_download_releases_permit_and_partial_file_before_eof() {
    let body = vec![53; 1024 * 1024];
    for play in [true, false] {
        for with_length in [true, false] {
            let dir = tempdir().unwrap();
            let (engine, listener, sha) = setup(dir.path(), &body);
            let background = engine.clone();
            let (tx, rx) = mpsc::channel();
            let worker = std::thread::spawn(move || tx.send(background.prewarm_step(1)).unwrap());
            let mut socket = start_download(&listener, &body, with_length);
            if play {
                engine.scheduler.lock().enter_play_mode();
            } else {
                engine.scheduler.lock().bump_background_generation();
                enqueue(&engine, "next.bin");
            }
            // 响应头后就可能取消；此时对端提前关闭连接也是预期结果。
            let _ = socket.write_all(&body[WINDOW / 2..WINDOW * 3]);
            assert_eq!(rx.recv_timeout(LIMIT).unwrap(), 0);
            worker.join().unwrap();
            assert!(!engine.storage.has_blob(&sha));
            let tmp = engine.storage.root_dir().join("tmp");
            assert_eq!(std::fs::read_dir(tmp).unwrap().count(), 0);
            assert_eq!(engine.scheduler.lock().inflight_counts(), (0, 0));
            assert_eq!(engine.pending_prewarm_count(), usize::from(!play));
        }
    }
}

#[test]
fn stale_medium_download_stops_before_first_full_window() {
    let body = vec![17; 96 * 1024];
    for with_length in [true, false] {
        let dir = tempdir().unwrap();
        let (engine, listener, sha) = setup(dir.path(), &body);
        let background = engine.clone();
        let (tx, rx) = mpsc::channel();
        let worker = std::thread::spawn(move || tx.send(background.prewarm_step(1)).unwrap());
        let mut socket = start_download(&listener, &body, with_length);
        engine.scheduler.lock().bump_background_generation();
        enqueue(&engine, "next.bin");
        // 只再放行 16 KiB，不能靠满 64 KiB、尾部到达或连接关闭才退出。
        let _ = socket.write_all(&body[WINDOW / 2..48 * 1024]);
        let result = rx.recv_timeout(LIMIT);
        drop(socket);
        worker.join().unwrap();
        assert_eq!(result, Ok(0));
        assert!(!engine.storage.has_blob(&sha));
        assert_eq!(engine.scheduler.lock().inflight_counts(), (0, 0));
        assert_eq!(engine.pending_prewarm_count(), 1);
        assert_eq!(
            std::fs::read_dir(engine.storage.root_dir().join("tmp"))
                .unwrap()
                .count(),
            0
        );
    }
}

#[test]
fn foreground_stops_before_eof_on_revocation_origin_or_feed_change() {
    use crate::engine::EngineError;
    let body = vec![31; 1024 * 1024];
    for change in ["revoke", "origin", "feed"] {
        for with_length in [true, false] {
            let dir = tempdir().unwrap();
            let (engine, listener, sha) = setup(dir.path(), &body);
            let reader = engine.clone();
            let (tx, rx) = mpsc::channel();
            let worker = std::thread::spawn(move || {
                tx.send(reader.vfs_resolve("pub-test", "large.bin", Some("bytes=0-99")))
                    .unwrap();
            });
            let mut socket = start_download(&listener, &body, with_length);
            match change {
                "revoke" => {
                    engine.evict_unlisted_publication("pub-test");
                }
                "origin" => engine.set_api_origin("http://127.0.0.1:1".into()).unwrap(),
                _ => {
                    engine.load_feed_items(Vec::new());
                }
            }
            let _ = socket.write_all(&body[WINDOW / 2..WINDOW * 3]);
            let result = rx.recv_timeout(LIMIT);
            drop(socket);
            worker.join().unwrap();
            let result = result.expect("前台下载不应等待被撤销资源的尾部");
            if change == "revoke" {
                assert!(matches!(result, Err(EngineError::PublicationRevoked(_))));
            } else {
                assert!(matches!(result, Err(EngineError::SessionRevoked(_))));
            }
            assert!(!engine.storage.has_blob(&sha));
            let tmp = engine.storage.root_dir().join("tmp");
            assert_eq!(std::fs::read_dir(tmp).unwrap().count(), 0);
            assert_eq!(engine.scheduler.lock().inflight_counts(), (0, 0));
        }
    }
}

#[test]
fn feed_replacement_wakes_stale_p0_before_any_permit_is_returned() {
    use crate::engine::EngineError;
    use crate::scheduler::IoPriority;
    let dir = tempdir().unwrap();
    let (engine, listener, _) = setup(dir.path(), b"asset");
    let mut held = 0;
    while engine.scheduler.lock().try_acquire_p0() {
        held += 1;
    }
    let reader = engine.clone();
    let (tx, rx) = mpsc::channel();
    let worker = std::thread::spawn(move || {
        tx.send(reader.vfs_resolve("pub-test", "large.bin", None))
            .unwrap();
    });
    let start = Instant::now();
    while !engine
        .inflight_fetches
        .lock()
        .values()
        .any(|flight| flight.is_busy())
    {
        assert!(start.elapsed() < LIMIT);
        std::thread::yield_now();
    }
    engine.load_feed_items(Vec::new());
    let result = rx.recv_timeout(LIMIT);
    assert_eq!(engine.scheduler.lock().inflight_counts(), (held, 0));
    drop(listener);
    for _ in 0..held {
        engine
            .scheduler
            .lock()
            .complete(IoPriority::P0ActiveGameVfs);
    }
    engine.scheduler_notifier.notify_all_p0();
    worker.join().unwrap();
    assert!(matches!(result, Ok(Err(EngineError::SessionRevoked(_)))));
}

#[test]
fn horizontal_swipe_keeps_shared_entry_without_draining_new_queue() {
    let dir = tempdir().unwrap();
    let body = vec![73; 1024 * 1024];
    let (engine, listener, sha) = setup(dir.path(), &body);
    let sample =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples/sky-blade-bastion");
    let mut game = engine.import_local_sample_dir(&sample).unwrap();
    game.publication_id = "pub-test".into();
    game.entry_path = "large.bin".into();
    engine.load_feed_items(vec![game]);
    engine.select_clip(1);
    let background = engine.clone();
    let worker = std::thread::spawn(move || background.prewarm_step(32));
    let mut socket = start_download(&listener, &body, true);
    engine.select_clip(2);
    let queued = engine.pending_prewarm_count();
    assert!(queued > 1);
    drop(listener);
    socket.write_all(&body[WINDOW / 2..]).unwrap();
    drop(socket);
    assert_eq!(worker.join().unwrap(), 1);
    assert_eq!(engine.pending_prewarm_count(), queued);
    assert!(engine.storage.has_blob(&sha));
    assert_eq!(engine.prewarm_step(1), 1);
    assert_eq!(engine.scheduler.lock().inflight_counts(), (0, 0));
}

fn register_next(engine: &GameWarsEngine, sha: &str, size: usize) {
    engine.control.lock().manifests.insert(
        "pub-next".into(),
        RegisteredGameFiles::trusted([("other.bin".into(), (sha.into(), Some(size as u64)))]),
    );
}

#[test]
fn swipe_to_another_game_reuses_only_matching_trusted_launch_blob() {
    let body = vec![29; 1024 * 1024];
    for size in [body.len(), body.len() + 1] {
        let dir = tempdir().unwrap();
        let (engine, listener, sha) = setup(dir.path(), &body);
        let sample = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../samples/sky-blade-bastion");
        let mut a = engine.import_local_sample_dir(&sample).unwrap();
        a.publication_id = "pub-test".into();
        a.entry_path = "large.bin".into();
        let mut b = a.clone();
        b.publication_id = "pub-next".into();
        b.entry_path = "other.bin".into();
        register_next(&engine, &sha, size);
        engine.load_feed_items(vec![a, b]);
        let background = engine.clone();
        let worker = std::thread::spawn(move || background.prewarm_step(32));
        let mut socket = start_download(&listener, &body, true);
        engine.swipe_game(1);
        let queued = engine.pending_prewarm_count();
        assert!(queued > 0);
        drop(listener);
        let matching = size == body.len();
        let result = socket.write_all(&body[WINDOW / 2..]);
        drop(socket);
        assert_eq!(worker.join().unwrap(), usize::from(matching));
        assert_eq!(engine.pending_prewarm_count(), queued);
        assert_eq!(engine.storage.has_blob(&sha), matching);
        if matching {
            result.unwrap();
            engine.evict_unlisted_publication("pub-test");
            let hit = engine
                .vfs_resolve("pub-next", "other.bin", Some("bytes=10-19"))
                .unwrap();
            assert!(hit.from_disk_cache);
            assert_eq!(hit.body, body[10..20]);
        }
    }
}

#[test]
fn swipe_prewarm_skips_inflight_alias_without_blocking_the_next_preset() {
    let dir = tempdir().unwrap();
    let body = vec![29; 1024 * 1024];
    let (engine, listener, sha) = setup(dir.path(), &body);
    let sample =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples/sky-blade-bastion");
    let mut a = engine.import_local_sample_dir(&sample).unwrap();
    a.publication_id = "pub-test".into();
    a.entry_path = "large.bin".into();
    let mut b = a.clone();
    b.publication_id = "pub-next".into();
    b.entry_path = "other.bin".into();
    b.boot_files.clear();
    for clip in &mut b.clips {
        clip.preset_path = Some("next.json".into());
        clip.preload_files.clear();
    }
    let preset = b"next-preset";
    let preset_sha = hex::encode(Sha256::digest(preset));
    engine.control.lock().manifests.insert(
        "pub-next".into(),
        RegisteredGameFiles::trusted([
            ("other.bin".into(), (sha.clone(), Some(body.len() as u64))),
            (
                "next.json".into(),
                (preset_sha.clone(), Some(preset.len() as u64)),
            ),
        ]),
    );
    engine
        .storage
        .put_blob_verified(&preset_sha, preset, None)
        .unwrap();
    engine.load_feed_items(vec![a, b]);
    let old = engine.clone();
    let worker = std::thread::spawn(move || old.prewarm_step(1));
    let mut socket = start_download(&listener, &body, true);
    engine.swipe_game(1);
    assert_eq!(engine.pending_prewarm_count(), 2);
    let current = engine.clone();
    let (tx, rx) = mpsc::channel();
    let next = std::thread::spawn(move || tx.send(current.prewarm_parallel(8, 4)).unwrap());
    let before_tail = rx.recv_timeout(LIMIT);
    let counts = engine.scheduler.lock().inflight_counts();
    let queued = engine.pending_prewarm_count();
    drop(listener);
    socket.write_all(&body[WINDOW / 2..]).unwrap();
    drop(socket);
    assert_eq!(worker.join().unwrap(), 1);
    next.join().unwrap();
    assert_eq!(before_tail, Ok(1), "新批次不应等待共享入口的尾部");
    assert_eq!(counts, (0, 1));
    assert_eq!(queued, 1);
    assert_eq!(engine.prewarm_step(1), 1);
    assert_eq!(engine.pending_prewarm_count(), 0);
    assert!(engine.storage.has_blob(&sha));
}

#[test]
fn concurrent_cold_windows_share_verified_bytes_only_with_current_waiters() {
    let dir = tempdir().unwrap();
    let body: Vec<u8> = (0..512 * 1024).map(|i| (i % 251) as u8).collect();
    let (engine, listener, sha) = setup(dir.path(), &body);
    register_next(&engine, &sha, body.len());
    let first = engine.clone();
    let leader = std::thread::spawn(move || {
        first.vfs_resolve_first_window("pub-test", "large.bin", Some("bytes=131072-"))
    });
    let mut socket = start_download(&listener, &body, true);
    drop(listener);
    let flight = engine
        .inflight_fetches
        .lock()
        .values()
        .next()
        .unwrap()
        .clone();
    let readers: Vec<_> = (0..9)
        .map(|i| {
            let engine = engine.clone();
            std::thread::spawn(move || {
                let (start, end) = match i {
                    7 => (131083, 131173),
                    8 => (131071, 131079),
                    _ => (131072, 393215),
                };
                let range = format!("bytes={start}-{end}");
                let res = engine
                    .vfs_resolve_authorized("pub-next", "other.bin", Some(&range), false, None)
                    .unwrap();
                (start, end, res)
            })
        })
        .collect();
    let start = Instant::now();
    while flight.waiter_count() != readers.len() {
        assert!(start.elapsed() < LIMIT);
        std::thread::yield_now();
    }
    socket.write_all(&body[WINDOW / 2..]).unwrap();
    drop(socket);
    let first = leader.join().unwrap().unwrap();
    assert!(!first.from_disk_cache);
    assert_eq!(first.body, body[131072..393216]);
    for reader in readers {
        let (start, end, res) = reader.join().unwrap();
        assert_eq!(
            res.content_range,
            Some(format!("bytes {start}-{end}/524288"))
        );
        assert!(res.from_disk_cache);
        assert_eq!(res.body, body[start..=end]);
    }
    assert!(!flight.has_window());
    let read_bytes = || engine.storage.payload_bytes_read.load(Ordering::Relaxed);
    assert_eq!(read_bytes(), 9, "只有跨越窗口边界的请求需要读盘");
    engine
        .vfs_resolve("pub-test", "large.bin", Some("bytes=131072-393215"))
        .unwrap();
    assert_eq!(read_bytes(), 9 + 256 * 1024);
}

#[test]
fn revoked_waiter_drops_the_shared_window_without_delivery() {
    let dir = tempdir().unwrap();
    let body = vec![67; 512 * 1024];
    let (engine, listener, sha) = setup(dir.path(), &body);
    register_next(&engine, &sha, body.len());
    let first = engine.clone();
    let leader = std::thread::spawn(move || first.vfs_resolve("pub-test", "large.bin", None));
    let mut socket = start_download(&listener, &body, true);
    drop(listener);
    let flight = engine
        .inflight_fetches
        .lock()
        .values()
        .next()
        .unwrap()
        .clone();
    let next = engine.clone();
    let waiting = std::thread::spawn(move || {
        next.vfs_resolve_authorized("pub-next", "other.bin", None, false, None)
    });
    let start = Instant::now();
    while !flight.has_foreground_waiter() {
        assert!(start.elapsed() < LIMIT);
        std::thread::yield_now();
    }
    engine.evict_unlisted_publication("pub-next");
    socket.write_all(&body[WINDOW / 2..]).unwrap();
    drop(socket);
    assert_eq!(leader.join().unwrap().unwrap().body, body);
    assert!(matches!(
        waiting.join().unwrap(),
        Err(crate::engine::EngineError::PublicationRevoked(_))
    ));
    assert!(!flight.has_window());
}

const JOIN_RANGE: Option<&str> = Some("bytes=70000-70100");

#[test]
fn foreground_join_keeps_single_download_and_gets_verified_range() {
    check_foreground_join("pub-test", "alias.bin", false, 1024 * 1024, JOIN_RANGE);
}

#[test]
fn foreground_reuses_prewarm_write_buffer_only_within_budget() {
    check_foreground_join("pub-test", "alias.bin", false, 96 * 1024, None);
    check_foreground_join("pub-next", "other.bin", false, 256 * 1024, JOIN_RANGE);
    check_foreground_join("pub-next", "other.bin", true, 256 * 1024, JOIN_RANGE);
    check_foreground_join("pub-next", "other.bin", false, 256 * 1024 + 1, JOIN_RANGE);
}

#[test]
fn another_publication_joins_the_download_but_not_the_authorization() {
    check_foreground_join("pub-next", "other.bin", false, 1024 * 1024, JOIN_RANGE);
    check_foreground_join("pub-next", "other.bin", true, 1024 * 1024, JOIN_RANGE);
}

fn check_foreground_join(
    publication: &'static str,
    path: &'static str,
    revoke: bool,
    size: usize,
    range: Option<&'static str>,
) {
    let dir = tempdir().unwrap();
    let body: Vec<u8> = (0..size).map(|i| (i % 251) as u8).collect();
    let (engine, listener, sha) = setup(dir.path(), &body);
    register(&engine, "alias.bin", &body);
    register_next(&engine, &sha, body.len());
    let background = engine.clone();
    let worker = std::thread::spawn(move || background.prewarm_step(1));
    let mut socket = start_download(&listener, &body, true);
    let foreground = engine.clone();
    let reader = std::thread::spawn(move || {
        foreground.vfs_resolve_authorized(publication, path, range, false, None)
    });
    let flight = engine
        .inflight_fetches
        .lock()
        .values()
        .next()
        .unwrap()
        .clone();
    let start = Instant::now();
    while !flight.has_foreground_waiter() {
        assert!(start.elapsed() < LIMIT);
        std::thread::yield_now();
    }
    if revoke {
        engine.evict_unlisted_publication(publication);
    }
    engine.scheduler.lock().enter_play_mode();
    drop(listener); // 任何第二次回源都会失败。
    socket.write_all(&body[WINDOW / 2..]).unwrap();
    drop(socket);
    assert_eq!(worker.join().unwrap(), 1);
    let result = reader.join().unwrap();
    if revoke {
        assert!(matches!(
            result,
            Err(crate::engine::EngineError::PublicationRevoked(_))
        ));
    } else {
        let response = result.unwrap();
        assert!(response.from_disk_cache);
        if range.is_none() {
            assert_eq!(response.status, 200);
            assert_eq!(response.body, body);
        } else {
            assert_eq!(response.status, 206);
            assert_eq!(response.body, body[70000..=70100]);
        }
    }
    let reads = engine.storage.payload_bytes_read.load(Ordering::Relaxed);
    let requested = if range.is_none() { size as u64 } else { 101 };
    assert_eq!(
        reads,
        if revoke || size <= 256 * 1024 {
            0
        } else {
            requested
        }
    );
    assert!(engine.storage.has_blob(&sha));
    assert!(!flight.has_window());
    assert!(!flight.has_foreground_waiter());
    assert_eq!(engine.scheduler.lock().inflight_counts(), (0, 0));
}
