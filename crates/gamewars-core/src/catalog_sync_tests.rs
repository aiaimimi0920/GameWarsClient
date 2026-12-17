use crate::cloud::CloudError;
use crate::engine::{EngineError, PublicationAccess, GameWarsEngine};
use serde_json::json;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::Arc;
use std::thread;

struct CatalogServer {
    origin: String,
    mode: Arc<AtomicU8>,
    waiting: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

impl CatalogServer {
    fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let mode = Arc::new(AtomicU8::new(0));
        let control = mode.clone();
        let waiting = Arc::new(AtomicBool::new(false));
        let server_waiting = waiting.clone();
        let thread = thread::spawn(move || {
            for connection in listener.incoming() {
                let mut stream = connection.unwrap();
                let mode = control.load(Ordering::Acquire);
                if mode == 255 {
                    break;
                }
                stream
                    .set_read_timeout(Some(std::time::Duration::from_secs(2)))
                    .unwrap();
                let mut request = [0; 4096];
                let size = stream.read(&mut request).unwrap();
                let path = String::from_utf8_lossy(&request[..size]);
                if mode == 6 {
                    server_waiting.store(true, Ordering::Release);
                    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
                    while control.load(Ordering::Acquire) == 6 {
                        assert!(std::time::Instant::now() < deadline);
                        thread::sleep(std::time::Duration::from_millis(5));
                    }
                }
                let (status, body) = if path.starts_with("GET /v1/games/play/") {
                    (410, json!({"error": "PUBLICATION_UNLISTED"}).to_string())
                } else {
                    match mode {
                        0 | 6 => (200, json!({"items": [], "nextAfter": null}).to_string()),
                        1 | 4 => {
                            let id = if mode == 4 {
                                "local-forged"
                            } else {
                                "pub-catalog"
                            };
                            (200, json!({
                                "items": [{
                                    "publicationId": id, "gameId": "game-catalog",
                                    "versionId": "ver-catalog", "slug": "catalog",
                                    "label": "test", "title": "目录夹具", "summary": "",
                                    "orientation": "portrait", "controls": ["touch"],
                                    "entryPath": "index.html", "totalBytes": 1,
                                    "bootFiles": [], "overviewClip": null, "files": [],
                                    "defaultSliceId": "test", "climaxSlices": [{
                                        "id": "test", "title": "测试", "loadoutTags": [],
                                        "clipPath": "clip.mp4", "clipUrl": "", "durationMs": 12000,
                                        "preloadFiles": [], "preloadBytes": 0, "presetPath": "p.json"
                                    }]
                                }], "nextAfter": null
                            }).to_string())
                        }
                        2 => (
                            503,
                            json!({"error": "CATALOG_TEMPORARY_FAILURE"}).to_string(),
                        ),
                        3 => continue, // 传输中断，不是合法空目录。
                        _ => (200, "{\"items\":".to_owned()),
                    }
                };
                let response = format!(
                    "HTTP/1.1 {status} Test\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes());
            }
        });
        Self {
            origin,
            mode,
            waiting,
            thread: Some(thread),
        }
    }

    fn set_mode(&self, mode: u8) {
        self.mode.store(mode, Ordering::Release);
    }
}

#[test]
fn delayed_catalog_response_cannot_interrupt_a_new_local_game() {
    let server = CatalogServer::new();
    let data = tempfile::tempdir().unwrap();
    let engine = GameWarsEngine::new(
        data.path(),
        64 * 1024 * 1024,
        "android",
        Some(server.origin.clone()),
    )
    .unwrap();
    import_sample(&engine);
    server.set_mode(6);
    let reader = engine.clone();
    let task = thread::spawn(move || reader.sync_remote_feed(None));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !server.waiting.load(Ordering::Acquire) {
        assert!(std::time::Instant::now() < deadline);
        thread::sleep(std::time::Duration::from_millis(5));
    }
    let ticket = engine.enter_play(false).active_ticket.unwrap();
    server.set_mode(0);
    assert!(matches!(
        task.join().unwrap(),
        Err(EngineError::SessionRevoked(_))
    ));
    assert_eq!(engine.status_snapshot().feed.active_ticket.unwrap(), ticket);
    assert!(engine.is_play_io_locked());
    assert!(matches!(
        engine.sync_remote_feed(None),
        Err(EngineError::SessionRevoked(_))
    ));
    assert_eq!(engine.status_snapshot().feed.active_ticket.unwrap(), ticket);
}

#[test]
fn starting_play_does_not_discard_an_inflight_explicit_revocation() {
    let server = CatalogServer::new();
    let data = tempfile::tempdir().unwrap();
    let engine = GameWarsEngine::new(
        data.path(),
        64 * 1024 * 1024,
        "android",
        Some(server.origin.clone()),
    )
    .unwrap();
    server.set_mode(1);
    engine.sync_remote_feed(None).unwrap();
    server.set_mode(6);
    let reader = engine.clone();
    let task = thread::spawn(move || reader.vfs_resolve("pub-catalog", "index.html", None));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !server.waiting.load(Ordering::Acquire) {
        assert!(std::time::Instant::now() < deadline);
        thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(engine.enter_play(false).active_ticket.is_some());
    server.set_mode(0);
    assert!(matches!(
        task.join().unwrap(),
        Err(EngineError::PublicationRevoked(_))
    ));
    assert!(engine.status_snapshot().feed.active_ticket.is_none());
    assert_eq!(
        engine.publication_access("pub-catalog"),
        PublicationAccess::Revoked
    );
}

impl Drop for CatalogServer {
    fn drop(&mut self) {
        self.set_mode(255);
        let _ = TcpStream::connect(self.origin.trim_start_matches("http://"));
        let _ = self.thread.take().unwrap().join();
    }
}

fn import_sample(engine: &GameWarsEngine) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples/sky-blade-bastion");
    engine.import_local_sample_dir(&path).unwrap().game_id
}

#[test]
fn direct_selection_only_warms_the_destination_and_stale_clicks_do_not_exit_play() {
    let data = tempfile::tempdir().unwrap();
    let engine = GameWarsEngine::new(data.path(), 64 * 1024 * 1024, "android", None).unwrap();
    import_sample(&engine);
    let sample = engine.status_snapshot().feed.current_game.unwrap();
    let items = (0..20)
        .map(|i| {
            let mut item = sample.clone();
            item.publication_id = format!("pub-{i}");
            item
        })
        .collect();
    engine.load_feed_items(items);
    let before = engine.control.lock().next_job_id;
    assert!(engine.jump_to_publication("pub-19"));
    let after = engine.control.lock().next_job_id;
    let mut jobs = 0;
    let mut scheduler = engine.scheduler.lock();
    while let Some(job) = scheduler.poll_next() {
        assert!(job.key.starts_with("pub-19:"));
        scheduler.complete(job.priority);
        jobs += 1;
    }
    drop(scheduler);
    assert!(jobs > 0);
    assert_eq!(after - before, jobs, "中间作品不得入队");
    let selection = engine.status_snapshot().feed;
    assert_eq!(selection.game_index, 19);
    assert_eq!(
        selection.current_clip.unwrap().slice_id.unwrap(),
        sample.default_climax_slice_id
    );
    let chosen = engine.select_clip(2).clip_index;
    assert_eq!(chosen, 2);
    let ticket = engine.enter_play(false).active_ticket.unwrap();
    engine.evict_unlisted_publication("pub-2");
    assert!(!engine.jump_to_publication("pub-2"));
    assert!(!engine.jump_to_publication("../bad"));
    assert_eq!(engine.status_snapshot().feed.active_ticket.unwrap(), ticket);
    assert!(engine.is_play_io_locked());
    assert!(engine.jump_to_publication("pub-19"));
    let state = engine.status_snapshot();
    assert_eq!(state.feed.game_index, 18);
    assert_eq!(state.feed.clip_index, chosen);
    assert!(state.feed.active_ticket.is_none());
    assert!(!state.play_mode_io_locked);
    assert!(engine.jump_to_publication("pub-0"));
    assert_eq!(engine.status_snapshot().feed.game_index, 0);
}

#[test]
fn catalog_empty_error_normal_refresh_restart_and_local_save_preservation() {
    let server = CatalogServer::new();
    let data = tempfile::tempdir().unwrap();
    let open = || {
        GameWarsEngine::new(
            data.path(),
            64 * 1024 * 1024,
            "android",
            Some(server.origin.clone()),
        )
        .unwrap()
    };
    let engine = open();
    let game_id = import_sample(&engine);
    engine
        .save_game_slot(&game_id, "progress", json!({"score": 123}))
        .unwrap();
    let saved = engine
        .load_game_slot(&game_id, "progress")
        .unwrap()
        .unwrap();

    for mode in [0, 0, 1, 2, 3, 5, 4, 0] {
        server.set_mode(mode);
        let before = engine.status_snapshot().catalog;
        let synced = engine.sync_remote_feed(None);
        if mode <= 1 {
            assert_eq!(synced.unwrap().total_games, if mode == 1 { 2 } else { 1 });
        } else {
            assert!(
                synced.is_err(),
                "mode {mode} must not become an empty success"
            );
            assert_eq!(engine.status_snapshot().catalog, before);
        }
        let catalog = engine.status_snapshot().catalog;
        let local = catalog
            .iter()
            .find(|item| item.publication_id.starts_with("local-"))
            .unwrap();
        if local.game_index != 0 {
            engine.swipe_game(1);
        }
        let ticket = engine.enter_play(false).active_ticket.unwrap();
        assert_eq!(ticket.game_id, game_id);
        assert_eq!(
            engine
                .vfs_resolve(&ticket.publication_id, &ticket.entry_path, None)
                .unwrap()
                .status,
            200
        );
        engine.exit_play_to_feed();
    }
    drop(engine);
    let engine = open();
    assert_eq!(
        engine.status_snapshot().feed.total_games,
        0,
        "do not restore stale remote publications from blobs"
    );
    import_sample(&engine);
    assert_eq!(engine.sync_remote_feed(None).unwrap().total_games, 1);
    let restored = engine
        .load_game_slot(&game_id, "progress")
        .unwrap()
        .unwrap();
    assert_eq!(restored.data, saved.data);
    assert_eq!(restored.revision, saved.revision);
    assert_eq!(restored.sha256, saved.sha256);
}

#[test]
fn catalog_true_empty_click_and_explicit_revocation_are_not_sample_fallback() {
    let server = CatalogServer::new();
    let data = tempfile::tempdir().unwrap();
    let engine = GameWarsEngine::new(
        data.path(),
        64 * 1024 * 1024,
        "android",
        Some(server.origin.clone()),
    )
    .unwrap();
    assert_eq!(engine.sync_remote_feed(None).unwrap().total_games, 0);
    assert!(engine.enter_play(false).active_ticket.is_none());
    assert!(!engine.is_play_io_locked());
    server.set_mode(1);
    engine.sync_remote_feed(None).unwrap();
    assert!(engine.enter_play(false).active_ticket.is_some());
    assert!(matches!(
        engine.vfs_resolve("pub-catalog", "index.html", None),
        Err(EngineError::PublicationRevoked(_))
    ));
    assert_eq!(
        engine.publication_access("pub-catalog"),
        PublicationAccess::Revoked
    );
    server.set_mode(0);
    assert_eq!(engine.sync_remote_feed(None).unwrap().total_games, 0);
    assert!(engine.enter_play(false).active_ticket.is_none());
    server.set_mode(2);
    assert!(matches!(
        engine.sync_remote_feed(None),
        Err(EngineError::Cloud(CloudError::ApiRejected {
            status: 503,
            ..
        }))
    ));
    assert_eq!(
        engine.publication_access("pub-catalog"),
        PublicationAccess::Revoked
    );
    import_sample(&engine);
    engine.evict_unlisted_publication("local-sky-blade-bastion");
    server.set_mode(0);
    assert_eq!(
        engine.sync_remote_feed(None).unwrap().total_games,
        0,
        "explicitly evicted imports must not reappear"
    );
}
