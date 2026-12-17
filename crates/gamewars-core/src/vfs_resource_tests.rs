use crate::engine::{EngineError, RegisteredGameFiles, GameWarsEngine};
use sha2::{Digest, Sha256};
use std::sync::atomic::Ordering;

#[test]
fn invalid_cold_range_never_starts_fetch_but_cached_ranges_use_actual_size() {
    let dir = tempfile::tempdir().unwrap();
    let engine = GameWarsEngine::new(dir.path(), 1024 * 1024, "test", None).unwrap();
    let body = b"cached bytes";
    let sha = hex::encode(Sha256::digest(body));
    engine.control.lock().manifests.insert(
        "pub-test".into(),
        RegisteredGameFiles {
            trusted_manifest: true,
            files: [("asset.bin".into(), (sha.clone(), Some(4)))].into(),
        },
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
