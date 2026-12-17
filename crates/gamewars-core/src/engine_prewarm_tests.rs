use crate::engine::{RegisteredGameFiles, GameWarsEngine};
use crate::scheduler::{IoJob, IoPriority};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::Ordering;
use std::sync::mpsc;
use std::time::Duration;
use tempfile::tempdir;

fn register(engine: &GameWarsEngine, path: &str, body: &[u8]) -> String {
    let sha = hex::encode(Sha256::digest(body));
    engine
        .control
        .lock()
        .manifests
        .entry("pub-test".into())
        .or_insert_with(|| RegisteredGameFiles {
            trusted_manifest: true,
            ..Default::default()
        })
        .files
        .insert(path.into(), (sha.clone(), Some(body.len() as u64)));
    sha
}

fn enqueue(engine: &GameWarsEngine, path: &str) {
    assert!(engine.scheduler.lock().enqueue(IoJob {
        id: 1,
        generation: 0,
        priority: IoPriority::P1CurrentCardPrewarm,
        key: format!("pub-test:{path}"),
        bytes: 0,
    }));
}

#[test]
fn cached_prewarm_reads_no_payload_and_preserves_foreground_vfs() {
    let dir = tempdir().unwrap();
    let engine = GameWarsEngine::new(dir.path(), 8 * 1024 * 1024, "test", None).unwrap();
    let body = vec![42; 4 * 1024 * 1024];
    let sha = register(&engine, "arena.bin", &body);
    engine.storage.put_blob_verified(&sha, &body, None).unwrap();
    for _ in 0..3 {
        enqueue(&engine, "arena.bin");
        assert_eq!(engine.prewarm_step(4), 1);
    }
    assert_eq!(engine.storage.payload_bytes_read.load(Ordering::Relaxed), 0);
    assert_eq!(engine.scheduler.lock().inflight_counts(), (0, 0));
    let response = engine
        .vfs_resolve("pub-test", "arena.bin", Some("bytes=10-19"))
        .unwrap();
    assert_eq!(response.body, vec![42; 10]);
    assert_eq!(
        engine.storage.payload_bytes_read.load(Ordering::Relaxed),
        10
    );
}

// 首个请求由通道控制，不靠 sleep 猜测切卡时序；后续 URL 返回 404，防止回归时测试挂起。
fn serve_first(
    listener: TcpListener,
    started: mpsc::Sender<()>,
    resume: mpsc::Receiver<()>,
    body: Vec<u8>,
) -> Vec<String> {
    let mut paths = Vec::new();
    for stream in listener.incoming() {
        let mut stream = stream.unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut request = Vec::new();
        let mut byte = [0];
        while !request.ends_with(b"\r\n\r\n") {
            stream.read_exact(&mut byte).unwrap();
            request.push(byte[0]);
        }
        let request = String::from_utf8(request).unwrap();
        if request.starts_with("GET /stop ") {
            break;
        }
        paths.push(request.lines().next().unwrap().to_string());
        let (status, data) = if paths.len() == 1 {
            started.send(()).unwrap();
            resume.recv_timeout(Duration::from_secs(5)).unwrap();
            ("200 OK", body.as_slice())
        } else {
            ("404 Not Found", b"{}".as_slice())
        };
        write!(
            stream,
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            data.len()
        )
        .unwrap();
        stream.write_all(data).unwrap();
    }
    paths
}

#[test]
fn stale_prewarm_batch_stops_after_current_request_and_releases_permits() {
    for enter_play in [false, true] {
        let dir = tempdir().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let engine = GameWarsEngine::new(
            dir.path(),
            1024 * 1024,
            "test",
            Some(format!("http://{address}")),
        )
        .unwrap();
        let body = b"first asset".to_vec();
        register(&engine, "first.bin", &body);
        register(&engine, "obsolete.bin", b"obsolete asset");
        enqueue(&engine, "first.bin");
        enqueue(&engine, "obsolete.bin");
        let (started_tx, started_rx) = mpsc::channel();
        let (resume_tx, resume_rx) = mpsc::channel();
        let server = std::thread::spawn(move || serve_first(listener, started_tx, resume_rx, body));
        let worker_engine = engine.clone();
        let worker = std::thread::spawn(move || worker_engine.prewarm_step(4));
        started_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        {
            let mut sched = engine.scheduler.lock();
            if enter_play {
                sched.enter_play_mode();
            } else {
                sched.bump_background_generation();
            }
        }
        resume_tx.send(()).unwrap();
        let warmed = worker.join().unwrap();
        let mut stop = std::net::TcpStream::connect(address).unwrap();
        stop.write_all(b"GET /stop HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .unwrap();
        let paths = server.join().unwrap();
        assert_eq!(warmed, 1);
        assert_eq!(paths.len(), 1, "旧批次不得启动第二个回源: {paths:?}");
        assert_eq!(engine.scheduler.lock().inflight_counts(), (0, 0));
    }
}

#[test]
fn missing_or_truncated_prewarm_fetches_and_still_verifies_content() {
    for (truncated, bad_upstream) in [(false, false), (true, false), (false, true)] {
        let dir = tempdir().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let engine = GameWarsEngine::new(
            dir.path(),
            1024 * 1024,
            "test",
            Some(format!("http://{address}")),
        )
        .unwrap();
        let expected = b"verified asset";
        let sha = register(&engine, "asset.bin", expected);
        if truncated {
            engine
                .storage
                .put_blob_verified(&sha, expected, None)
                .unwrap();
            std::fs::write(engine.storage.blob_path(&sha), b"short").unwrap();
        }
        enqueue(&engine, "asset.bin");
        let (started_tx, started_rx) = mpsc::channel();
        let (resume_tx, resume_rx) = mpsc::channel();
        let response = if bad_upstream {
            b"wrong content!".to_vec()
        } else {
            expected.to_vec()
        };
        let server =
            std::thread::spawn(move || serve_first(listener, started_tx, resume_rx, response));
        resume_tx.send(()).unwrap();
        let warmed = engine.prewarm_step(1);
        let mut stop = std::net::TcpStream::connect(address).unwrap();
        stop.write_all(b"GET /stop HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .unwrap();
        assert_eq!(server.join().unwrap().len(), 1);
        started_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(warmed, usize::from(!bad_upstream));
        assert_eq!(engine.storage.has_blob(&sha), !bad_upstream);
        assert_eq!(
            engine.storage.payload_bytes_read.load(Ordering::Relaxed),
            0,
            "冷回源流式落盘预热不得将已落盘块再读回内存"
        );
        if !bad_upstream {
            assert_eq!(
                engine
                    .vfs_resolve("pub-test", "asset.bin", None)
                    .unwrap()
                    .body,
                expected
            );
        }
        assert_eq!(engine.scheduler.lock().inflight_counts(), (0, 0));
    }
}

#[test]
fn prewarm_respects_budget_play_mode_and_revocation_even_on_cache_hits() {
    let dir = tempdir().unwrap();
    let engine = GameWarsEngine::new(dir.path(), 1024 * 1024, "test", None).unwrap();
    let sha = register(&engine, "asset.bin", b"cached asset");
    engine
        .storage
        .put_blob_verified(&sha, b"cached asset", None)
        .unwrap();
    enqueue(&engine, "asset.bin");
    assert_eq!(engine.prewarm_step(0), 0);
    assert_eq!(engine.prewarm_step(1), 1);
    enqueue(&engine, "asset.bin");
    engine.scheduler.lock().enter_play_mode();
    assert_eq!(engine.prewarm_step(4), 0);
    engine.scheduler.lock().return_to_feed_mode();
    enqueue(&engine, "asset.bin");
    engine
        .control
        .lock()
        .revoked_publications
        .insert("pub-test".into());
    assert_eq!(engine.prewarm_step(4), 0);
    assert_eq!(engine.storage.payload_bytes_read.load(Ordering::Relaxed), 0);
    assert_eq!(engine.scheduler.lock().inflight_counts(), (0, 0));
}

#[test]
fn feed_sync_conditional_etag_304_skips_reparse_and_preserves_feed_generation() {
    let dir = tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let engine = GameWarsEngine::new(
        dir.path(),
        1024 * 1024,
        "test",
        Some(format!("http://{address}")),
    )
    .unwrap();

    let server = std::thread::spawn(move || {
        let mut saw_inm = false;
        for idx in 0..2 {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut req = Vec::new();
            let mut byte = [0u8; 1];
            while !req.ends_with(b"\r\n\r\n") {
                stream.read_exact(&mut byte).unwrap();
                req.push(byte[0]);
            }
            let req_str = String::from_utf8_lossy(&req);
            if idx == 0 {
                let payload = r#"{"items":[{"publicationId":"pub-etag-1","gameId":"game-1","versionId":"ver-1","slug":"sky-blade","label":"v1","title":"Sky","summary":"","orientation":"landscape","controls":["touch"],"entryPath":"index.html","totalBytes":128,"bootFiles":["index.html"],"overviewClip":null,"climaxSlices":[{"id":"s1","title":"S1","loadoutTags":["Tag"],"clipPath":"c.mp4","clipUrl":"/v1/games/play/pub-etag-1/c.mp4","durationMs":11000,"preloadFiles":[],"preloadBytes":128,"presetPath":"p.json"}],"defaultSliceId":"s1","files":[{"path":"index.html","sha256":"1111111111111111111111111111111111111111111111111111111111111111","size":128}]}],"nextAfter":null}"#;
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nETag: \"feed-v1\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    payload.len(),
                    payload
                )
                .unwrap();
            } else {
                saw_inm = req_str
                    .lines()
                    .any(|l| l.to_ascii_lowercase().starts_with("if-none-match:") && l.contains("\"feed-v1\""));
                write!(
                    stream,
                    "HTTP/1.1 304 Not Modified\r\nETag: \"feed-v1\"\r\nConnection: close\r\n\r\n"
                )
                .unwrap();
            }
        }
        saw_inm
    });

    let snap1 = engine.sync_remote_feed(None).unwrap();
    assert_eq!(snap1.total_games, 1);
    let gen_after_first = engine.control.lock().feed_generation;

    let snap2 = engine.sync_remote_feed(None).unwrap();
    assert_eq!(snap2.total_games, 1);
    assert_eq!(engine.control.lock().feed_generation, gen_after_first);
    assert!(server.join().unwrap(), "第二次刷新必须携带 If-None-Match 协商头");
}
