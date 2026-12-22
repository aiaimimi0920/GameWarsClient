use gamewars_core::engine::{EngineError, GameWarsEngine};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use tempfile::tempdir;

#[test]
fn remote_oauth_exchange_vfs_cache_404_vs_410_revocation_and_account_isolated_cas_conflict() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let unlisted = Arc::new(AtomicBool::new(false));
    let unlisted_srv = unlisted.clone();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_srv = stop.clone();

    let server = thread::spawn(move || {
        while !stop_srv.load(Ordering::Acquire) {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            if stop_srv.load(Ordering::Acquire) {
                break;
            }
            let mut data = Vec::new();
            let mut chunk = [0u8; 2048];
            let mut expected_total: Option<usize> = None;
            loop {
                let n = stream.read(&mut chunk).unwrap_or(0);
                if n == 0 {
                    break;
                }
                data.extend_from_slice(&chunk[..n]);
                if expected_total.is_none() {
                    if let Some(hdr_end) = data.windows(4).position(|w| w == b"\r\n\r\n") {
                        let body_start = hdr_end + 4;
                        let hdr_str = String::from_utf8_lossy(&data[..hdr_end]);
                        let cl = hdr_str
                            .lines()
                            .find_map(|l| {
                                let (k, v) = l.split_once(':')?;
                                if k.eq_ignore_ascii_case("content-length") {
                                    v.trim().parse::<usize>().ok()
                                } else {
                                    None
                                }
                            })
                            .unwrap_or(0);
                        expected_total = Some(body_start + cl);
                    }
                }
                if let Some(tot) = expected_total {
                    if data.len() >= tot {
                        break;
                    }
                }
            }
            let req = String::from_utf8_lossy(&data);
            let first_line = req.lines().next().unwrap_or("");

            let (status, content_type, body) = if first_line.starts_with("POST /oauth2/v1/token ") {
                if req.contains("grant_type=authorization_code")
                    && req.contains("code=auth_code_ok")
                    && req.contains("code_verifier=")
                {
                    (
                        "200 OK",
                        "application/json",
                        "{\"access_token\":\"exchanged-alice-jwt\",\"token_type\":\"Bearer\"}"
                            .to_string(),
                    )
                } else {
                    (
                        "400 Bad Request",
                        "application/json",
                        "{\"error\":\"INVALID_GRANT\"}".to_string(),
                    )
                }
            } else if first_line.starts_with("GET /v1/me ") {
                if req.contains("Bearer exchanged-alice-jwt") {
                    (
                        "200 OK",
                        "application/json",
                        "{\"principal\":\"user:alice\"}".to_string(),
                    )
                } else {
                    (
                        "401 Unauthorized",
                        "application/json",
                        "{\"error\":\"UNAUTHORIZED\"}".to_string(),
                    )
                }
            } else if first_line.starts_with("GET /v1/games/feed") {
                (
                    "200 OK",
                    "application/json",
                    serde_json::json!({
                        "items": [{
                            "publicationId": "pub-live-1",
                            "gameId": "game-live-1",
                            "versionId": "ver-live-1",
                            "slug": "sky-blade",
                            "label": "v1.0.0",
                            "title": "浮空刃城",
                            "summary": "云端同步验证",
                            "orientation": "landscape",
                            "controls": ["touch", "keyboard"],
                            "entryPath": "index.html",
                            "totalBytes": 34,
                            "bootFiles": ["index.html"],
                            "files": [
                                {
                                    "path": "index.html",
                                    "sha256": "a97f8bebbe98458a3a39defd4d28ef6d07144c79d2319d419f986cb9f8d5aa4c",
                                    "size": 34
                                },
                                {
                                    "path": "revoked-check.js",
                                    "sha256": "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
                                    "size": 0
                                },
                                {
                                    "path": "cold-meta-only.bin",
                                    "sha256": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
                                    "size": 4096
                                },
                                {
                                    "path": "malformed-hash.bin",
                                    "sha256": "short-invalid-sha",
                                    "size": 128
                                }
                            ],
                            "overviewClip": null,
                            "defaultSliceId": "boss-1",
                            "climaxSlices": [{
                                "id": "boss-1",
                                "title": "狂暴机械龙",
                                "loadoutTags": ["传说雷鸣双刀"],
                                "clipPath": "clips/boss.mp4",
                                "clipUrl": "/v1/games/play/pub-live-1/clips/boss.mp4",
                                "durationMs": 12000,
                                "preloadFiles": [],
                                "preloadBytes": 34,
                                "presetPath": "slices/p.json"
                            }]
                        }],
                        "nextAfter": null
                    })
                    .to_string(),
                )
            } else if first_line.starts_with("GET /v1/games/play/pub-live-1/index.html") {
                if unlisted_srv.load(Ordering::Acquire) {
                    (
                        "410 Gone",
                        "application/json",
                        "{\"error\":\"PUBLICATION_UNLISTED\"}".to_string(),
                    )
                } else {
                    (
                        "200 OK",
                        "text/html",
                        "<!doctype html><title>Live</title>".to_string(),
                    )
                }
            } else if first_line.starts_with("GET /v1/games/play/pub-live-1/cold-meta-only.bin") {
                panic!("cold HEAD on trusted manifest must NOT trigger upstream GET");
            } else if first_line.starts_with("GET /v1/games/play/pub-live-1/missing.png") {
                // 普通单个子资源 404 不应导致整款游戏被误判下架剔除
                (
                    "404 Not Found",
                    "application/json",
                    "{\"error\":\"GAME_FILE_NOT_FOUND\"}".to_string(),
                )
            } else if first_line.starts_with("GET /v1/games/play/pub-live-1/revoked-check.js") {
                (
                    "410 Gone",
                    "application/json",
                    "{\"error\":\"PUBLICATION_UNLISTED\"}".to_string(),
                )
            } else if first_line.starts_with("PUT /v1/me/games/game-live-1/saves/progress") {
                (
                    "409 Conflict",
                    "application/json",
                    "{\"error\":\"SAVE_REVISION_CONFLICT\",\"currentRevision\":3}".to_string(),
                )
            } else if first_line.starts_with("GET /v1/me/games/game-live-1/saves/progress") {
                (
                    "200 OK",
                    "application/json",
                    serde_json::json!({
                        "slot": "progress",
                        "revision": 3,
                        "size": 24,
                        "sha256": "a".repeat(64),
                        "clientPlatform": "ipados",
                        "data": { "score": 77777 }
                    })
                    .to_string(),
                )
            } else {
                (
                    "404 Not Found",
                    "application/json",
                    "{\"error\":\"NOT_FOUND\"}".to_string(),
                )
            };

            let resp = format!(
                "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes());
        }
    });

    let tmp = tempdir().unwrap();
    let origin = format!("http://{addr}");
    let engine =
        GameWarsEngine::new(tmp.path(), 64 * 1024 * 1024, "ios", Some(origin.clone())).unwrap();

    // 1. OAuth2 PKCE 单次事务绑定与 code + verifier 兑换核验（篡改 state 或重复消费均拒绝）
    let pkce = engine
        .start_naccount_pkce(Some(&origin), "gamewars-ios", "gamewars://oauth/callback")
        .unwrap();
    let principal = engine
        .complete_oauth_callback(&format!(
            "gamewars://oauth/callback?code=auth_code_ok&state={}",
            pkce.state
        ))
        .unwrap();
    assert_eq!(principal, "user:alice");
    // 同一事务二次重放必须立即失败
    assert!(engine
        .complete_oauth_callback(&format!(
            "gamewars://oauth/callback?code=auth_code_ok&state={}",
            pkce.state
        ))
        .is_err());

    let snap = engine.sync_remote_feed(None).unwrap();
    assert_eq!(snap.total_games, 1);

    // 1b. 可信远端清单冷 HEAD 零网络回源（上游收到 GET 会直接 panic），且畸形短哈希已被安全过滤返回 NotFound 绝不 panic
    let cold_head = engine
        .vfs_resolve_request("pub-live-1", "cold-meta-only.bin", Some("bytes=0-99"), true)
        .unwrap();
    assert_eq!(cold_head.status, 206);
    assert_eq!(cold_head.total_size, 4096);
    assert!(cold_head.body.is_empty());
    assert!(matches!(
        engine.vfs_resolve_request("pub-live-1", "malformed-hash.bin", None, true),
        Err(EngineError::NotFound(_))
    ));

    // 2. 首次 VFS 读取走网络回源并落盘，二次读取直接命中磁盘缓存（0 网络请求）
    let miss = engine
        .vfs_resolve("pub-live-1", "index.html", None)
        .unwrap();
    assert!(!miss.from_disk_cache);
    let hit = engine
        .vfs_resolve("pub-live-1", "index.html", Some("bytes=0-14"))
        .unwrap();
    assert!(hit.from_disk_cache);
    assert_eq!(hit.status, 206);
    assert_eq!(&hit.body, b"<!doctype html>");

    // 3. 单个不存在的普通图片资源返回 404 NotFound，绝不误删整款游戏
    assert!(matches!(
        engine.vfs_resolve("pub-live-1", "missing.png", None),
        Err(EngineError::NotFound(_))
    ));
    assert_eq!(engine.status_snapshot().feed.total_games, 1);

    // 4. 云存档 409 冲突自动拉取权威存档，并在隔离目录 save_conflicts/<namespace>/ 生成唯一冲突备份
    let conflict_err = engine.save_game_slot(
        "game-live-1",
        "progress",
        serde_json::json!({ "score": 12345 }),
    );
    assert!(conflict_err.is_err());
    let backups = engine.list_conflict_backups("game-live-1").unwrap();
    assert_eq!(backups.len(), 1);
    let authoritative = engine
        .load_game_slot("game-live-1", "progress")
        .unwrap()
        .unwrap();
    assert_eq!(authoritative.data["score"], 77777);

    // 5. 服务端紧急下架返回 410 PUBLICATION_UNLISTED：立刻剔除游戏，且原先已缓存的 index.html 也同步失效不可读！
    unlisted.store(true, Ordering::Release);
    assert!(matches!(
        engine.vfs_resolve("pub-live-1", "revoked-check.js", None),
        Err(EngineError::PublicationRevoked(_))
    ));
    assert_eq!(engine.status_snapshot().feed.total_games, 0);
    assert!(matches!(
        engine.vfs_resolve("pub-live-1", "index.html", None),
        Err(EngineError::PublicationRevoked(_))
    ));

    drop(engine);
    stop.store(true, Ordering::Release);
    let _ = std::net::TcpStream::connect(addr);
    let _ = server.join();
}

#[test]
fn guards_oauth_peek_before_take_supersede_midflight_auth_switch_and_first_save_cas() {
    use std::sync::Barrier;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_srv = stop.clone();

    let slow_oauth_entered = Arc::new(Barrier::new(2));
    let slow_oauth_release = Arc::new(Barrier::new(2));
    let slow_oauth_entered_srv = slow_oauth_entered.clone();
    let slow_oauth_release_srv = slow_oauth_release.clone();

    let slow_load_entered = Arc::new(Barrier::new(2));
    let slow_load_release = Arc::new(Barrier::new(2));
    let slow_load_entered_srv = slow_load_entered.clone();
    let slow_load_release_srv = slow_load_release.clone();

    let first_save_entered = Arc::new(Barrier::new(2));
    let first_save_release = Arc::new(Barrier::new(2));
    let first_save_entered_srv = first_save_entered.clone();
    let first_save_release_srv = first_save_release.clone();

    let server = thread::spawn(move || {
        while !stop_srv.load(Ordering::Acquire) {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            if stop_srv.load(Ordering::Acquire) {
                break;
            }
            let slow_oauth_entered_req = slow_oauth_entered_srv.clone();
            let slow_oauth_release_req = slow_oauth_release_srv.clone();
            let slow_load_entered_req = slow_load_entered_srv.clone();
            let slow_load_release_req = slow_load_release_srv.clone();
            let first_save_entered_req = first_save_entered_srv.clone();
            let first_save_release_req = first_save_release_srv.clone();

            thread::spawn(move || {
                let mut data = Vec::new();
                let mut chunk = [0u8; 2048];
                let mut expected_total: Option<usize> = None;
                loop {
                    let n = stream.read(&mut chunk).unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    data.extend_from_slice(&chunk[..n]);
                    if expected_total.is_none() {
                        if let Some(hdr_end) = data.windows(4).position(|w| w == b"\r\n\r\n") {
                            let body_start = hdr_end + 4;
                            let hdr_str = String::from_utf8_lossy(&data[..hdr_end]);
                            let cl = hdr_str
                                .lines()
                                .find_map(|l| {
                                    let (k, v) = l.split_once(':')?;
                                    if k.eq_ignore_ascii_case("content-length") {
                                        v.trim().parse::<usize>().ok()
                                    } else {
                                        None
                                    }
                                })
                                .unwrap_or(0);
                            expected_total = Some(body_start + cl);
                        }
                    }
                    if let Some(tot) = expected_total {
                        if data.len() >= tot {
                            break;
                        }
                    }
                }
                let req = String::from_utf8_lossy(&data);
                let first_line = req.lines().next().unwrap_or("");

                let (status, body) = if first_line.starts_with("POST /oauth2/v1/token ") {
                    if req.contains("code=slow_code") {
                        slow_oauth_entered_req.wait();
                        slow_oauth_release_req.wait();
                        (
                            "200 OK",
                            "{\"access_token\":\"stale-jwt\",\"token_type\":\"Bearer\"}"
                                .to_string(),
                        )
                    } else {
                        (
                            "200 OK",
                            "{\"access_token\":\"good-jwt\",\"token_type\":\"Bearer\"}".to_string(),
                        )
                    }
                } else if first_line.starts_with("GET /v1/me ") {
                    if req.contains("Bearer stale-jwt") {
                        ("200 OK", "{\"principal\":\"user:stale\"}".to_string())
                    } else if req.contains("Bearer good-jwt") {
                        ("200 OK", "{\"principal\":\"user:alice\"}".to_string())
                    } else {
                        ("200 OK", "{\"principal\":\"user:bob\"}".to_string())
                    }
                } else if first_line
                    .starts_with("GET /v1/me/games/game-sky-blade-bastion/saves/switch_slot")
                {
                    slow_load_entered_req.wait();
                    slow_load_release_req.wait();
                    (
                        "200 OK",
                        serde_json::json!({
                            "slot": "switch_slot",
                            "revision": 5,
                            "size": 24,
                            "sha256": "b".repeat(64),
                            "clientPlatform": "ios",
                            "data": { "owner": "alice-cloud" }
                        })
                        .to_string(),
                    )
                } else if first_line
                    .starts_with("GET /v1/me/games/game-sky-blade-bastion/saves/first_cas")
                {
                    first_save_entered_req.wait();
                    first_save_release_req.wait();
                    (
                        "200 OK",
                        serde_json::json!({
                            "slot": "first_cas",
                            "revision": 2,
                            "size": 24,
                            "sha256": "c".repeat(64),
                            "clientPlatform": "pc",
                            "data": { "score": 10 }
                        })
                        .to_string(),
                    )
                } else if first_line
                    .starts_with("PUT /v1/me/games/game-sky-blade-bastion/saves/first_cas")
                {
                    (
                        "200 OK",
                        "{\"revision\":3,\"updatedAtMs\":1700000000000}".to_string(),
                    )
                } else {
                    ("404 Not Found", "{\"error\":\"NOT_FOUND\"}".to_string())
                };

                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
            });
        }
    });

    let tmp = tempdir().unwrap();
    let origin = format!("http://{addr}");
    let engine =
        GameWarsEngine::new(tmp.path(), 64 * 1024 * 1024, "pc", Some(origin.clone())).unwrap();
    let sample_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("samples")
        .join("sky-blade-bastion");
    engine.import_local_sample_dir(&sample_dir).unwrap();

    // A. 错误 state 的伪造回调不得消耗待定 OAuth 事务，真实回调随后依然能兑换成功
    let pkce1 = engine
        .start_naccount_pkce(Some(&origin), "gamewars-pc", "gamewars://oauth/callback")
        .unwrap();
    assert!(engine
        .complete_oauth_callback(
            "gamewars://oauth/callback?code=good_code&state=bogus_state_12345678"
        )
        .is_err());
    let alice = engine
        .complete_oauth_callback(&format!(
            "gamewars://oauth/callback?code=good_code&state={}",
            pkce1.state
        ))
        .unwrap();
    assert_eq!(alice, "user:alice");

    // B. OAuth 兑换在途期间发生登出/身份切换，迟到结果必须丢弃且绝不回写旧身份
    let pkce_slow = engine
        .start_naccount_pkce(Some(&origin), "gamewars-pc", "gamewars://oauth/callback")
        .unwrap();
    let eng_oauth = engine.clone();
    let slow_cb = format!(
        "gamewars://oauth/callback?code=slow_code&state={}",
        pkce_slow.state
    );
    let oauth_join = thread::spawn(move || eng_oauth.complete_oauth_callback(&slow_cb));
    slow_oauth_entered.wait();
    // 在途期间执行登出
    engine.set_bearer_token(String::new(), false).unwrap();
    slow_oauth_release.wait();
    assert!(matches!(
        oauth_join.join().unwrap(),
        Err(EngineError::SessionRevoked(_))
    ));
    assert_eq!(engine.status_snapshot().authenticated_principal, None);

    // C. 在途读档期间切换账户：旧局请求必须返回 SessionRevoked，绝不污染新账户或返回旧账户记录
    engine.set_bearer_token("good-jwt".into(), true).unwrap();
    let alice_ticket = engine.enter_play(false).active_ticket.unwrap();
    let eng_load = engine.clone();
    let sid_alice = alice_ticket.session_id.clone();
    let load_join = thread::spawn(move || eng_load.load_session_slot(&sid_alice, "switch_slot"));
    slow_load_entered.wait();
    // 切换至 user:bob：原子撤销旧局票据并切换存档分仓
    engine.set_bearer_token("bob-jwt".into(), true).unwrap();
    assert!(engine.status_snapshot().feed.active_ticket.is_none());
    slow_load_release.wait();
    assert!(matches!(
        load_join.join().unwrap(),
        Err(EngineError::SessionRevoked(_))
    ));
    // bob 的分仓必须保持完全空白，未被 alice 的在途云端结果写入
    assert!(engine
        .list_local_saves("game-sky-blade-bastion")
        .unwrap()
        .is_empty());

    // D. 首存 CAS（ExpectedLocalSave::Missing）：读档发起时本地为空，返回前完成本地首存，迟到云读档绝不覆盖首存
    let bob_ticket = engine.enter_play(false).active_ticket.unwrap();
    let eng_cas = engine.clone();
    let sid_bob = bob_ticket.session_id.clone();
    let cas_load_join = thread::spawn(move || eng_cas.load_session_slot(&sid_bob, "first_cas"));
    first_save_entered.wait();
    let saved = engine
        .save_session_slot(
            &bob_ticket.session_id,
            "first_cas",
            serde_json::json!({ "score": 99999 }),
        )
        .unwrap();
    assert_eq!(saved.data["score"], 99999);
    first_save_release.wait();
    let load_after = cas_load_join.join().unwrap().unwrap().unwrap();
    assert_eq!(load_after.data["score"], 99999);

    drop(engine);
    stop.store(true, Ordering::Release);
    let _ = std::net::TcpStream::connect(addr);
    let _ = server.join();
}

#[test]
fn creator_auto_ensure_game_differential_upload_publish_unlist_and_save_delete() {
    use gamewars_core::cloud::GameWarsCloudClient;
    use std::sync::atomic::AtomicUsize;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_srv = stop.clone();
    let game_created = Arc::new(AtomicBool::new(false));
    let game_created_srv = game_created.clone();
    let blob_puts = Arc::new(AtomicUsize::new(0));
    let blob_puts_srv = blob_puts.clone();

    let sample_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("samples")
        .join("sky-blade-bastion");
    let (packed, _) = gamewars_core::manifest::pack_game_directory(&sample_dir, None).unwrap();
    let missing_blobs_srv: Vec<serde_json::Value> = packed
        .files
        .iter()
        .take(4)
        .map(|f| serde_json::json!({ "sha256": f.sha256, "size": f.size }))
        .collect();

    let server = thread::spawn(move || {
        while !stop_srv.load(Ordering::Acquire) {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            if stop_srv.load(Ordering::Acquire) {
                break;
            }
            let game_created_req = game_created_srv.clone();
            let blob_puts_req = blob_puts_srv.clone();
            let missing_req = missing_blobs_srv.clone();
            thread::spawn(move || {
                let mut data = Vec::new();
                let mut chunk = [0u8; 4096];
                let mut expected_total: Option<usize> = None;
                loop {
                    let n = stream.read(&mut chunk).unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    data.extend_from_slice(&chunk[..n]);
                    if expected_total.is_none() {
                        if let Some(hdr_end) = data.windows(4).position(|w| w == b"\r\n\r\n") {
                            let body_start = hdr_end + 4;
                            let hdr_str = String::from_utf8_lossy(&data[..hdr_end]);
                            let cl = hdr_str
                                .lines()
                                .find_map(|l| {
                                    let (k, v) = l.split_once(':')?;
                                    if k.eq_ignore_ascii_case("content-length") {
                                        v.trim().parse::<usize>().ok()
                                    } else {
                                        None
                                    }
                                })
                                .unwrap_or(0);
                            expected_total = Some(body_start + cl);
                        }
                    }
                    if let Some(tot) = expected_total {
                        if data.len() >= tot {
                            break;
                        }
                    }
                }
                let req = String::from_utf8_lossy(&data);
                let first_line = req.lines().next().unwrap_or("");

                let (status, body) = if first_line.starts_with("GET /v1/me/games ") {
                    if game_created_req.load(Ordering::Acquire) {
                        (
                            "200 OK",
                            serde_json::json!({
                                "items": [{
                                    "id": "game-auto-1",
                                    "slug": "sky-blade-bastion",
                                    "title": "浮空刃城：机械龙战",
                                    "summary": "双刀机械龙爽点秒开",
                                    "orientation": "landscape",
                                    "controls": ["touch", "keyboard"],
                                    "state": "active",
                                    "revision": 2,
                                    "publication": null
                                }]
                            })
                            .to_string(),
                        )
                    } else {
                        ("200 OK", "{\"items\":[]}".to_string())
                    }
                } else if first_line.starts_with("POST /v1/games ") {
                    game_created_req.store(true, Ordering::Release);
                    (
                        "201 Created",
                        serde_json::json!({
                            "id": "game-auto-1",
                            "slug": "sky-blade-bastion",
                            "title": "浮空刃城：机械龙战",
                            "summary": "双刀机械龙爽点秒开",
                            "orientation": "landscape",
                            "controls": ["touch", "keyboard"],
                            "state": "active",
                            "revision": 1,
                            "publication": null
                        })
                        .to_string(),
                    )
                } else if first_line.starts_with("POST /v1/games/game-auto-1/versions ") {
                    (
                        "201 Created",
                        serde_json::json!({
                            "id": "ver-auto-1",
                            "revision": 1,
                            "missingBlobs": missing_req
                        })
                        .to_string(),
                    )
                } else if first_line
                    .starts_with("PUT /v1/games/game-auto-1/versions/ver-auto-1/blobs/")
                {
                    blob_puts_req.fetch_add(1, Ordering::AcqRel);
                    ("200 OK", "{\"stored\":true}".to_string())
                } else if first_line
                    .starts_with("POST /v1/games/game-auto-1/versions/ver-auto-1/submit ")
                {
                    (
                        "200 OK",
                        "{\"id\":\"ver-auto-1\",\"state\":\"pending_review\"}".to_string(),
                    )
                } else if first_line.starts_with("GET /v1/games/game-auto-1/versions ") {
                    (
                        "200 OK",
                        serde_json::json!({
                            "items": [{
                                "id": "ver-auto-1",
                                "label": "v0.2.0",
                                "title": "浮空刃城：机械龙战",
                                "fileCount": 11,
                                "totalBytes": 4096,
                                "missingBlobCount": 0,
                                "state": "approved",
                                "revision": 3,
                                "publication": null
                            }]
                        })
                        .to_string(),
                    )
                } else if first_line.starts_with("POST /v1/game-versions/ver-auto-1/publish ") {
                    (
                        "200 OK",
                        "{\"id\":\"pub-auto-1\",\"state\":\"published\",\"revision\":1}"
                            .to_string(),
                    )
                } else if first_line.starts_with("POST /v1/game-publications/pub-auto-1/unlist ") {
                    (
                        "200 OK",
                        "{\"id\":\"pub-auto-1\",\"state\":\"unlisted\",\"revision\":2}".to_string(),
                    )
                } else if first_line.starts_with(
                    "DELETE /v1/me/games/game-auto-1/saves/checkpoint?expectedRevision=4 ",
                ) {
                    (
                        "200 OK",
                        "{\"slot\":\"checkpoint\",\"deleted\":true,\"deletedRevision\":4}"
                            .to_string(),
                    )
                } else {
                    ("404 Not Found", "{\"error\":\"NOT_FOUND\"}".to_string())
                };

                let resp = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
                let _ = stream.write_all(resp.as_bytes());
            });
        }
    });

    let client = GameWarsCloudClient::try_new(format!("http://{addr}")).unwrap();
    let token = "creator-token";

    // 首次上传：远端尚无同 slug 游戏 -> 自动创建 game-auto-1，且 4 线程并发上传 4 个缺失分块（其余 7 个去重跳过）
    let receipt = client
        .auto_upload_and_submit_dir(token, "v0.3.0", &sample_dir)
        .unwrap();
    assert_eq!(receipt.game_id, "game-auto-1");
    assert_eq!(receipt.version_id, "ver-auto-1");
    assert_eq!(receipt.uploaded_blob_count, 4);
    assert_eq!(
        receipt.deduplicated_blob_count,
        packed.unique_blob_count - 4
    );
    assert_eq!(blob_puts.load(Ordering::Acquire), 4);
    assert_eq!(receipt.state, "pending_review");

    // 二次 ensure_game_for_source：直接复用已有同 slug 游戏（revision = 2）
    let reused = client.ensure_game_for_source(token, &sample_dir).unwrap();
    assert_eq!(reused.id, "game-auto-1");
    assert_eq!(reused.revision, 2);

    let versions = client.list_game_versions(token, "game-auto-1").unwrap();
    assert_eq!(versions.len(), 1);
    assert_eq!(versions[0].state, "approved");

    let pub_res = client.publish_version(token, "ver-auto-1", 3).unwrap();
    assert_eq!(pub_res["state"], "published");

    let unlist_res = client.unlist_publication(token, "pub-auto-1", 1).unwrap();
    assert_eq!(unlist_res["state"], "unlisted");

    assert!(client
        .delete_remote_save(token, "game-auto-1", "checkpoint", Some(4))
        .unwrap());

    stop.store(true, Ordering::Release);
    let _ = std::net::TcpStream::connect(addr);
    let _ = server.join();
}
