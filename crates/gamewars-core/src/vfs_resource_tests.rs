use crate::engine::{EngineError, GameWarsEngine, RegisteredGameFiles};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::Ordering;

#[test]
fn continuation_checks_strong_identity_and_bounds_before_reading_cached_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let engine = GameWarsEngine::new(dir.path(), 1024 * 1024, "test", None).unwrap();
    let body: Vec<_> = (0..524301).map(|i| (i % 251) as u8).collect();
    let total = body.len() as u64;
    let sha = hex::encode(Sha256::digest(&body));
    let tag = format!("\"{}\"", &sha[..32]);
    engine.control.lock().manifests.insert(
        "pub-test".into(),
        RegisteredGameFiles::trusted([("asset.bin".into(), (sha.clone(), Some(total)))]),
    );
    engine.storage.put_blob_verified(&sha, &body, None).unwrap();
    let read = |etag: &str, size, start, len| {
        engine.vfs_read_window("pub-test", "/asset.bin", etag, size, start, len)
    };
    for bad in ["*", &sha[..32], &format!("W/{tag}"), &format!("{tag} ")] {
        assert_eq!(read(bad, total, 262144, 262144).unwrap(), None);
    }
    assert_eq!(read(&tag, total + 1, 262144, 262144).unwrap(), None);
    assert!(matches!(
        read(&tag, total + 1, total, 1),
        Err(EngineError::RangeNotSatisfiable { .. })
    ));
    for (start, len) in [(0, 0), (1, 262145), (total - 1, 2), (u64::MAX, 1)] {
        assert!(matches!(
            read(&tag, total, start, len),
            Err(EngineError::InvalidInput(_))
        ));
    }
    assert_eq!(engine.storage.payload_bytes_read.load(Ordering::Relaxed), 0);
    assert_eq!(
        read(&tag, total, 262144, 262144).unwrap().unwrap(),
        body[262144..524288]
    );
    assert_eq!(
        read(&tag, total, 524288, 13).unwrap().unwrap(),
        body[524288..]
    );
    engine.evict_unlisted_publication("pub-test");
    assert!(matches!(
        read("bad", total, 0, 1),
        Err(EngineError::PublicationRevoked(_))
    ));
    assert_eq!(
        engine.storage.payload_bytes_read.load(Ordering::Relaxed),
        262144 + 13
    );
}

#[test]
fn borrowed_windows_reuse_one_buffer_without_exposing_previous_or_in_flight_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let engine = GameWarsEngine::new(dir.path(), 1024 * 1024, "test", None).unwrap();
    let body: Vec<_> = (0..524301).map(|i| (i % 251) as u8).collect();
    let total = body.len() as u64;
    let sha = hex::encode(Sha256::digest(&body));
    let tag = format!("\"{}\"", &sha[..32]);
    engine.control.lock().manifests.insert(
        "pub-test".into(),
        RegisteredGameFiles::trusted([("asset.bin".into(), (sha.clone(), Some(total)))]),
    );
    engine.storage.put_blob_verified(&sha, &body, None).unwrap();
    let check = |span: std::ops::Range<u64>| {
        let expected = &body[span.start as usize..span.end as usize];
        engine
            .with_vfs_window("pub-test", "asset.bin", &tag, total, span, |bytes| {
                assert_eq!(bytes, expected);
                bytes.as_ptr() as usize
            })
            .unwrap()
            .unwrap()
    };
    let allocation = check(0..262144);
    assert_eq!(check(262144..524288), allocation);
    assert_eq!(check(524288..total), allocation);
    assert_eq!(check(0..262144), allocation);
    let rejected = engine.with_vfs_window("pub-test", "asset.bin", "bad", total, 1..10, |_| {
        panic!("stale window delivered")
    });
    assert!(rejected.unwrap().is_none());
    let outer = engine.with_vfs_window("pub-test", "asset.bin", &tag, total, 1..262145, |bytes| {
        assert_eq!(bytes.as_ptr() as usize, allocation);
        assert_ne!(check(7..1031), allocation);
        assert_eq!(bytes, &body[1..262145]);
    });
    assert_eq!(outer.unwrap(), Some(()));
    assert_eq!(check(262144..524288), allocation);
    engine.evict_unlisted_publication("pub-test");
    assert!(matches!(
        engine.with_vfs_window("pub-test", "asset.bin", &tag, total, 0..64, |_| panic!(
            "revoked window delivered"
        )),
        Err(EngineError::PublicationRevoked(_))
    ));
}

#[test]
fn invalid_cold_range_never_starts_fetch_but_cached_ranges_use_actual_size() {
    let dir = tempfile::tempdir().unwrap();
    let engine = GameWarsEngine::new(dir.path(), 1024 * 1024, "test", None).unwrap();
    let body = b"cached bytes";
    let sha = hex::encode(Sha256::digest(body));
    engine.control.lock().manifests.insert(
        "pub-test".into(),
        RegisteredGameFiles::trusted([("asset.bin".into(), (sha.clone(), Some(4)))]),
    );
    for head in [false, true] {
        for range in ["bytes=4-", "bytes=7-9", "bytes=-0", "bytes=0-1,2-3"] {
            assert!(matches!(
                engine.vfs_resolve_request("pub-test", "asset.bin", Some(range), head),
                Err(EngineError::RangeNotSatisfiable { total_size: 4 })
            ));
        }
    }
    assert!(engine.inflight_fetches.lock().is_empty());
    assert_eq!(engine.storage.stats(0).blob_count, 0);
    assert_eq!(engine.storage.payload_bytes_read.load(Ordering::Relaxed), 0);
    engine.storage.put_blob_verified(&sha, body, None).unwrap();
    let result = engine
        .vfs_resolve("pub-test", "asset.bin", Some("bytes=4-5"))
        .unwrap();
    assert_eq!(result.body, &body[4..6]);
    assert_eq!(result.total_size, body.len() as u64);
    engine
        .control
        .lock()
        .revoked_publications
        .insert("pub-test".into());
    assert!(matches!(
        engine.vfs_resolve("pub-test", "asset.bin", Some("bytes=99-")),
        Err(EngineError::PublicationRevoked(_))
    ));
}

#[test]
fn trusted_metadata_skips_disk_but_body_still_rejects_truncated_blob() {
    let dir = tempfile::tempdir().unwrap();
    let engine = GameWarsEngine::new(dir.path(), 1024 * 1024, "test", None).unwrap();
    let body = b"cached bytes";
    let sha = hex::encode(Sha256::digest(body));
    let total = body.len() as u64;
    engine.control.lock().manifests.insert(
        "pub-test".into(),
        RegisteredGameFiles::trusted([("asset.bin".into(), (sha.clone(), Some(total)))]),
    );
    engine.storage.put_blob_verified(&sha, body, None).unwrap();
    // 模拟索引建立后文件被截断：元数据请求不触盘，正文读取必须检测并剔除坏块。
    std::fs::write(engine.storage.blob_path(&sha), b"short").unwrap();
    let tag = format!("W/\"{}\", \"other\"", &sha[..32]);
    for response in [
        engine.vfs_resolve_authorized("pub-test", "asset.bin", None, false, Some(&tag)),
        engine.vfs_resolve_first_window_conditional("pub-test", "asset.bin", None, Some("*")),
    ] {
        let response = response.unwrap();
        assert_eq!(response.status, 304);
        assert_eq!(response.total_size, total);
        assert!(response.body.is_empty());
    }
    let head = engine
        .vfs_resolve_request("pub-test", "asset.bin", Some("bytes=2-4"), true)
        .unwrap();
    assert_eq!(head.status, 206);
    assert_eq!(head.content_range.as_deref(), Some("bytes 2-4/12"));
    assert!(head.body.is_empty());
    assert_eq!(engine.storage.blob_size(&sha), Some(total));
    assert_eq!(engine.storage.payload_bytes_read.load(Ordering::Relaxed), 0);
    assert!(engine
        .storage
        .read_blob_slice(&sha, None, false)
        .unwrap()
        .is_none());
    assert_eq!(engine.storage.blob_size(&sha), None);
    engine.evict_unlisted_publication("pub-test");
    assert!(matches!(
        engine.vfs_resolve_authorized("pub-test", "asset.bin", None, true, Some("*")),
        Err(EngineError::PublicationRevoked(_))
    ));
}

fn cold_request(
    range: &str,
    first_window: bool,
    corrupt: bool,
) -> (Result<crate::engine_io::VfsResponse, EngineError>, u64) {
    with_cold_asset(corrupt, |engine, _| {
        if first_window {
            engine.vfs_resolve_first_window("pub-test", "asset.bin", Some(range))
        } else {
            engine.vfs_resolve("pub-test", "asset.bin", Some(range))
        }
    })
}

fn with_cold_asset<T>(corrupt: bool, load: impl FnOnce(&GameWarsEngine, &str) -> T) -> (T, u64) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let dir = tempfile::tempdir().unwrap();
    let engine = GameWarsEngine::new(
        dir.path(),
        4 * 1024 * 1024,
        "test",
        Some(format!("http://{}", listener.local_addr().unwrap())),
    )
    .unwrap();
    let mut body: Vec<u8> = (0..900_000).map(|i| (i % 251) as u8).collect();
    let sha = hex::encode(Sha256::digest(&body));
    engine.control.lock().manifests.insert(
        "pub-test".into(),
        RegisteredGameFiles::trusted([(
            "asset.bin".into(),
            (sha.clone(), Some(body.len() as u64)),
        )]),
    );
    if corrupt {
        *body.last_mut().unwrap() ^= 1;
    }
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .unwrap();
        let mut req = Vec::new();
        let mut byte = [0];
        while !req.ends_with(b"\r\n\r\n") {
            stream.read_exact(&mut byte).unwrap();
            req.push(byte[0]);
        }
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .unwrap();
        stream.write_all(&body).unwrap();
    });
    let result = load(&engine, &sha);
    server.join().unwrap();
    assert_eq!(
        engine.storage.stats(0).blob_count,
        if corrupt { 0 } else { 1 }
    );
    (
        result,
        engine.storage.payload_bytes_read.load(Ordering::Relaxed),
    )
}

#[test]
fn continuation_recovers_truncated_blob_only_after_full_verification() {
    for corrupt in [false, true] {
        let (result, reread) = with_cold_asset(corrupt, |engine, sha| {
            let body: Vec<_> = (0..900_000).map(|i| (i % 251) as u8).collect();
            engine.storage.put_blob_verified(sha, &body, None).unwrap();
            std::fs::write(engine.storage.blob_path(sha), b"short").unwrap();
            let tag = format!("\"{}\"", &sha[..32]);
            engine.vfs_read_window("pub-test", "asset.bin", &tag, 900_000, 262144, 17)
        });
        if corrupt {
            assert!(matches!(result, Err(EngineError::IntegrityViolation(_))));
        } else {
            assert_eq!(
                result.unwrap().unwrap(),
                (262144..262161)
                    .map(|i| (i % 251) as u8)
                    .collect::<Vec<_>>()
            );
        }
        assert_eq!(reread, 0);
    }
}

#[test]
fn cold_ranges_capture_only_the_planned_window_after_full_verification() {
    let mut reread = 0;
    for (range, window, start, end, count) in [
        ("bytes=0-0", false, 0, 0, 1),
        ("bytes=65529-131079", false, 65529, 131079, 65551),
        ("bytes=-17", false, 899983, 899999, 17),
        ("bytes=12345-", true, 12345, 899999, 256 * 1024),
        ("bytes=899990-999999", false, 899990, 899999, 10),
        ("bytes=7-524294", false, 7, 524294, 512 * 1024),
    ] {
        let (result, bytes) = cold_request(range, window, false);
        let response = result.unwrap();
        assert_eq!(response.status, 206);
        assert_eq!(
            response.content_range,
            Some(format!("bytes {start}-{end}/900000"))
        );
        assert_eq!(response.body.len(), count);
        assert!(response
            .body
            .iter()
            .enumerate()
            .all(|(i, b)| *b == ((start + i) % 251) as u8));
        reread += bytes;
    }
    assert_eq!(reread, 0, "冷区间不应在提交后重读正文");
}

#[test]
fn large_cold_range_falls_back_and_corruption_outside_window_is_rejected() {
    let (result, bytes) = cold_request("bytes=7-524295", false, false);
    assert_eq!(result.unwrap().body.len(), 512 * 1024 + 1);
    assert_eq!(bytes, 512 * 1024 + 1);
    let (result, bytes) = cold_request("bytes=0-0", false, true);
    assert!(matches!(result, Err(EngineError::IntegrityViolation(_))));
    assert_eq!(bytes, 0);
}
