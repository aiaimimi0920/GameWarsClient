use super::*;
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::time::Duration;

const A: &str = "11111111-1111-4111-8111-111111111111";
const B: &str = "22222222-2222-4222-8222-222222222222";
const V1: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const V2: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
const V3: &str = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";
const FULL: &str = "ETag: \"11111111111111111111111111111111\"";
const DELTA: &str = "X-GameWars-Feed-ETag: \"22222222222222222222222222222222\"";

fn item(id: &str, version: &str, reuse: bool) -> Value {
    let mut card = json!({
        "publicationId":id, "versionId":version, "gameId":id, "slug":"demo", "label":"v1",
        "title":"测试", "summary":"", "orientation":"landscape", "controls":["touch"],
        "entryPath":"0.bin", "bootFiles":[], "totalBytes":8, "fileCount":8,
        "defaultSliceId":"s", "climaxSlices":[{"id":"s", "title":"挑战", "loadoutTags":[],
            "clipPath":"clip.mp4", "clipUrl":"", "durationMs":12000, "preloadFiles":[],
            "preloadBytes":1, "presetPath":"preset.json"}]
    });
    if reuse {
        card["filesUnchanged"] = json!(true);
    } else {
        card["files"] = Value::Array(
            (0..8)
                .map(|i| {
                    json!({
                        "path":format!("{i}.bin"), "sha256":version[..1].repeat(64), "size":1
                    })
                })
                .collect(),
        );
    }
    card
}

fn serve(listener: &TcpListener, tag: &str, items: Value, during: impl FnOnce()) -> String {
    let (mut stream, _) = listener.accept().unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut request = Vec::new();
    let mut buf = [0u8; 2048];
    while !request.ends_with(b"\r\n\r\n") {
        let n = stream.read(&mut buf).unwrap();
        assert!(n > 0 && request.len() < 8192);
        request.extend_from_slice(&buf[..n]);
    }
    during();
    let body = json!({"items":items}).to_string();
    write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n{tag}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
    String::from_utf8(request).unwrap().to_ascii_lowercase()
}

#[test]
fn delta_keeps_warmed_index_replaces_changed_version_and_rejects_invalid_pages() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let dir = tempfile::tempdir().unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let engine = GameWarsEngine::new(dir.path(), 64 << 20, "pc", Some(origin)).unwrap();
    let sync = |tag: &str, items: Value, revoke: bool| {
        std::thread::scope(|scope| {
            let task = scope.spawn(|| engine.sync_remote_feed(None));
            let request = serve(&listener, tag, items, || {
                if revoke {
                    engine.evict_unlisted_publication(A);
                }
            });
            (task.join().unwrap(), request)
        })
    };
    let full = json!([item(A, V1, false), item(B, V2, false)]);
    let (result, request) = sync(FULL, full.clone(), false);
    result.unwrap();
    assert!(!request.contains("x-gamewars-known-manifests"));
    let pins = || engine.control.lock().manifests[A].play_pins();
    let original = pins();
    let mixed = json!([item(B, V3, false), item(A, V1, true)]);
    let (result, request) = sync(DELTA, mixed.clone(), false);
    result.unwrap();
    assert!(request.contains(&format!("x-gamewars-known-manifests: {A}:{V1},{B}:{V2}")));
    assert!(Arc::ptr_eq(&original, &pins()));
    let generation = engine.control.lock().feed_generation;
    assert_eq!(
        engine.control.lock().manifests[B]
            .get("0.bin")
            .unwrap()
            .0
            .as_ref(),
        "c".repeat(64)
    );

    let mut mismatch = item(A, V1, true);
    mismatch["fileCount"] = json!(9);
    let mut partial = item(B, V2, false);
    partial["files"].as_array_mut().unwrap().pop();
    for invalid in [item(A, V2, true), mismatch, partial] {
        let (result, request) = sync(DELTA, json!([invalid]), false);
        assert!(request.contains("if-none-match: \"22222222222222222222222222222222\""));
        assert!(matches!(
            result,
            Err(EngineError::Cloud(CloudError::InvalidJson(_)))
        ));
        assert_eq!(engine.control.lock().feed_generation, generation);
        assert!(Arc::ptr_eq(&original, &pins()));
    }
    // 旧服忽略提示返回完整页，仍能正常替换；在途撤销禁止旧增量复活授权。
    sync(FULL, full, false).0.unwrap();
    assert!(!Arc::ptr_eq(&original, &pins()));
    assert!(matches!(
        sync(DELTA, mixed, true).0,
        Err(EngineError::SessionRevoked(_))
    ));
    assert_eq!(engine.publication_access(A), PublicationAccess::Revoked);
}
