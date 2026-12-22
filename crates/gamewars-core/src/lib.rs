pub mod auth;
pub mod auth_loopback;
pub mod cloud;
pub mod engine;
pub mod engine_io;
pub mod feed;
pub mod lru;
pub mod manifest;
pub mod packager;
pub mod saves;
pub mod scheduler;
pub mod social;
pub mod storage;

#[cfg(test)]
mod cache_workload_tests;
#[cfg(test)]
mod catalog_sync_tests;
#[cfg(test)]
mod engine_prewarm_tests;
#[cfg(test)]
mod vfs_resource_tests;

#[cfg(test)]
mod tests {
    use super::auth::{verify_oauth_callback_url, PkceChallenge};
    use super::engine::{parse_single_http_range, EngineError, GameWarsEngine};
    use super::feed::{FeedClipCard, FeedGameItem, LaunchMode, StageState, SwipeFeedMachine};
    use super::lru::{ContentAddressedCache, StorageError as MemStorageError};
    use super::manifest::{
        inspect_mp4_duration_ms, is_valid_object_id, pack_game_directory, validate_game_bundle,
        ClimaxSliceSpec, ClipSpec, FileEntry, GameManifest, ManifestError, Orientation,
    };
    use super::scheduler::{IoJob, IoPriority, ZeroStutterScheduler};
    use std::path::Path;
    use tempfile::tempdir;

    fn sample_mp4(timescale: u32, duration: u32) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&20u32.to_be_bytes());
        out.extend_from_slice(b"ftypisom");
        out.extend_from_slice(&0u32.to_be_bytes());
        out.extend_from_slice(b"isom");
        out.extend_from_slice(&16u32.to_be_bytes());
        out.extend_from_slice(b"mdat");
        out.extend_from_slice(&[0u8; 8]);

        let mut mvhd = vec![0u8; 100];
        mvhd[0] = 0;
        mvhd[12..16].copy_from_slice(&timescale.to_be_bytes());
        mvhd[16..20].copy_from_slice(&duration.to_be_bytes());
        let mvhd_size = (8 + mvhd.len()) as u32;

        // 最小合法 H.264 视频轨标记（vide + avc1）
        let trak_payload = b"\0\0\0\0hdlrvide\0\0\0\0avc1\0\0\0\0";
        let trak_size = (8 + trak_payload.len()) as u32;
        let moov_size = 8 + mvhd_size + trak_size;

        out.extend_from_slice(&moov_size.to_be_bytes());
        out.extend_from_slice(b"moov");
        out.extend_from_slice(&mvhd_size.to_be_bytes());
        out.extend_from_slice(b"mvhd");
        out.extend_from_slice(&mvhd);
        out.extend_from_slice(&trak_size.to_be_bytes());
        out.extend_from_slice(b"trak");
        out.extend_from_slice(trak_payload);
        out
    }

    fn base_manifest() -> (GameManifest, Vec<FileEntry>) {
        let sha = |c: char| std::iter::repeat(c).take(64).collect::<String>();
        let manifest = GameManifest {
            schema_version: 1,
            slug: "sky-blade".into(),
            title: "浮空刃城".into(),
            summary: "双刀机械龙爽点秒开".into(),
            orientation: Orientation::Landscape,
            controls: vec!["touch".into(), "keyboard".into()],
            entry: "index.html".into(),
            boot_files: vec![
                "index.html".into(),
                "gamewars-sdk.js".into(),
                "game.js".into(),
            ],
            overview_clip: Some(ClipSpec {
                title: "全景概览".into(),
                clip_path: "clips/overview.mp4".into(),
                duration_ms: 12_000,
            }),
            climax_slices: vec![ClimaxSliceSpec {
                id: "boss-thunder".into(),
                title: "狂暴机械龙 · 雷鸣双刀".into(),
                loadout_tags: vec!["传说雷鸣双刀".into(), "无限瞬步芯片".into()],
                clip_path: "clips/boss-thunder.mp4".into(),
                duration_ms: 12_500,
                preload_files: vec![
                    "slices/boss-thunder.preset.json".into(),
                    "chunks/arena.bin".into(),
                ],
                preset_path: "slices/boss-thunder.preset.json".into(),
            }],
        };
        let files = vec![
            FileEntry {
                path: "index.html".into(),
                sha256: sha('1'),
                size: 2_048,
                duration_ms: None,
            },
            FileEntry {
                path: "gamewars-sdk.js".into(),
                sha256: sha('2'),
                size: 4_096,
                duration_ms: None,
            },
            FileEntry {
                path: "game.js".into(),
                sha256: sha('3'),
                size: 120_000,
                duration_ms: None,
            },
            FileEntry {
                path: "clips/overview.mp4".into(),
                sha256: sha('4'),
                size: 800_000,
                duration_ms: Some(12_000),
            },
            FileEntry {
                path: "clips/boss-thunder.mp4".into(),
                sha256: sha('5'),
                size: 850_000,
                duration_ms: Some(12_500),
            },
            FileEntry {
                path: "slices/boss-thunder.preset.json".into(),
                sha256: sha('6'),
                size: 1_024,
                duration_ms: None,
            },
            FileEntry {
                path: "chunks/arena.bin".into(),
                sha256: sha('7'),
                size: 10_000_000,
                duration_ms: None,
            },
            FileEntry {
                path: "chunks/late_campaign.bin".into(),
                sha256: sha('8'),
                size: 30_000_000,
                duration_ms: None,
            },
        ];
        (manifest, files)
    }

    #[test]
    fn manifest_enforces_climax_slices_slug_and_25mb_preload_budget() {
        let (manifest, mut files) = base_manifest();
        let summary = validate_game_bundle(&manifest, &files).expect("valid bundle");
        assert_eq!(summary.total_bytes, 41_777_168);
        assert!(summary.slice_preload_bytes["boss-thunder"] < 26_214_400);

        files[6].size = 26_200_000;
        let err = validate_game_bundle(&manifest, &files).unwrap_err();
        assert!(matches!(
            err,
            ManifestError::SlicePreloadBudgetExceeded { .. }
        ));

        let mut bad_slug = manifest.clone();
        bad_slug.slug = "../escape".into();
        assert!(matches!(
            validate_game_bundle(&bad_slug, &files).unwrap_err(),
            ManifestError::InvalidSlug(_)
        ));
    }

    #[test]
    fn mp4_probe_rejects_64bit_overflow_and_audio_only_while_accepting_h264_samples() {
        let valid = sample_mp4(1000, 12_400);
        assert_eq!(inspect_mp4_duration_ms(&valid).unwrap(), 12_400);

        // 构造 64-bit 扩展 box size = u64::MAX 畸形包：必须平滑返回错误，绝不发生算术溢出或切片 panic
        let mut overflow_mp4 = vec![0u8; 48];
        overflow_mp4[0..4].copy_from_slice(&20u32.to_be_bytes());
        overflow_mp4[4..12].copy_from_slice(b"ftypisom");
        overflow_mp4[20..24].copy_from_slice(&1u32.to_be_bytes());
        overflow_mp4[24..28].copy_from_slice(b"moov");
        overflow_mp4[28..36].copy_from_slice(&u64::MAX.to_be_bytes());
        assert!(inspect_mp4_duration_ms(&overflow_mp4).is_err());

        let sample_dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("samples")
            .join("sky-blade-bastion");
        let out = tempdir().unwrap();
        let (packed, blobs) = pack_game_directory(&sample_dir, Some(out.path())).unwrap();
        assert_eq!(packed.manifest.slug, "sky-blade-bastion");
        assert_eq!(packed.slice_summaries.len(), 2);
        assert_eq!(blobs.len(), 11);
        assert!(out.path().join("game-bundle.json").is_file());
    }

    #[test]
    fn disk_engine_vfs_range_416_head_account_save_isolation_and_path_containment() {
        assert!(!is_valid_object_id(".."));
        assert!(!is_valid_object_id("."));
        assert!(!is_valid_object_id("game.with.dot"));
        assert!(!is_valid_object_id("CON"));
        assert!(is_valid_object_id("game-sky-blade_01"));

        let tmp = tempdir().unwrap();
        let engine = GameWarsEngine::new(tmp.path(), 64 * 1024 * 1024, "pc", None).unwrap();

        let sample_a = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("samples")
            .join("sky-blade-bastion");
        let sample_b = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("samples")
            .join("neon-drift-circuit");

        let card_a = engine.import_local_sample_dir(&sample_a).unwrap();
        let _card_b = engine.import_local_sample_dir(&sample_b).unwrap();
        let imported_blobs = engine.status_snapshot().cache.blob_count;
        assert!(imported_blobs >= 15);
        // 核验批量落盘后重新打开磁盘缓存仓仍完整恢复全部已去重分块索引
        let reopened = GameWarsEngine::new(tmp.path(), 64 * 1024 * 1024, "pc", None).unwrap();
        assert_eq!(reopened.status_snapshot().cache.blob_count, imported_blobs);
        drop(reopened);

        // 核验五端统一扁平 JSON DTO 契约（顶层 kind 字符串 + 同级 sliceId / loadoutTags / presetPath）
        let feed_json = serde_json::to_value(engine.status_snapshot().feed).unwrap();
        let clip1 = &feed_json["currentGame"]["clips"][1];
        assert_eq!(clip1["kind"], "climaxSlice");
        assert_eq!(clip1["sliceId"], "boss-dual-thunder");
        assert_eq!(clip1["presetPath"], "slices/boss-dual-thunder.preset.json");
        assert!(clip1["loadoutTags"].as_array().unwrap().len() >= 2);

        // VFS 全量、HEAD 零载荷与 HTTP Range 206 / 416 读取
        let head_res = engine
            .vfs_resolve_request(&card_a.publication_id, "index.html", None, true)
            .unwrap();
        assert_eq!(head_res.status, 200);
        assert!(head_res.body.is_empty());
        assert!(head_res.total_size > 100);

        let partial = engine
            .vfs_resolve(
                &card_a.publication_id,
                "clips/boss-dual-thunder.mp4",
                Some("bytes=0-15"),
            )
            .unwrap();
        assert_eq!(partial.status, 206);
        assert_eq!(partial.body.len(), 16);
        assert_eq!(
            parse_single_http_range(Some("bytes=-10"), 100).unwrap(),
            Some((90, 99))
        );
        assert!(matches!(
            engine.vfs_resolve(&card_a.publication_id, "index.html", Some("bytes=9999999-")),
            Err(EngineError::RangeNotSatisfiable { .. })
        ));

        // 拒绝点路径穿越存档请求
        assert!(engine
            .save_game_slot("..", "progress", serde_json::json!({"x":1}))
            .is_err());

        // 账户存档物理隔离：访客、账号 A、账号 B 三者互不可读对方本地存档
        engine
            .save_game_slot(
                &card_a.game_id,
                "progress",
                serde_json::json!({ "score": 111 }),
            )
            .unwrap();
        engine
            .set_bearer_token("token-alice".into(), false)
            .unwrap();
        assert!(engine
            .load_game_slot(&card_a.game_id, "progress")
            .unwrap()
            .is_none());
        engine
            .save_game_slot(
                &card_a.game_id,
                "progress",
                serde_json::json!({ "score": 9800 }),
            )
            .unwrap();
        engine.set_bearer_token("token-bob".into(), false).unwrap();
        assert!(engine
            .load_game_slot(&card_a.game_id, "progress")
            .unwrap()
            .is_none());

        // 切回 Alice：精准读回 Alice 的 9800 分；进入开玩态生成绑定账户代际的启动票据
        engine
            .set_bearer_token("token-alice".into(), false)
            .unwrap();
        let snap = engine.enter_play(false);
        let alice_session = snap.active_ticket.as_ref().unwrap().session_id.clone();
        assert!(engine.is_play_io_locked());
        assert!(matches!(
            snap.stage,
            StageState::Playing {
                mode: LaunchMode::Slice,
                ..
            }
        ));

        let cleared = engine.clear_evictable_cache().unwrap();
        assert_eq!(cleared, 6);
        assert_eq!(
            engine
                .load_session_slot(&alice_session, "progress")
                .unwrap()
                .unwrap()
                .data["score"],
            9800
        );

        // 切换身份至 Bob：Alice 旧局自动撤销，旧 sessionId 迟到存档请求必须被拒绝，绝不能污染 Bob 的存档仓！
        engine.set_bearer_token("token-bob".into(), false).unwrap();
        assert!(!engine.is_play_io_locked());
        assert!(matches!(
            engine.save_session_slot(
                &alice_session,
                "progress",
                serde_json::json!({ "score": 99999 })
            ),
            Err(EngineError::SessionRevoked(_))
        ));
        assert!(engine
            .load_game_slot(&card_a.game_id, "progress")
            .unwrap()
            .is_none());

        // 紧急下架撤销：即使文件原本已在磁盘缓存中，撤销后也必须立即拒绝访问！
        engine.evict_unlisted_publication(&card_a.publication_id);
        assert!(!engine.is_play_io_locked());
        assert!(matches!(
            engine.vfs_resolve(&card_a.publication_id, "index.html", None),
            Err(EngineError::PublicationRevoked(_))
        ));
    }

    #[test]
    fn pkce_csprng_state_verification_and_two_phase_lru_hold() {
        let (pkce, tx) = PkceChallenge::start_transaction(
            "https://auth.aiaimimi.com",
            "gamewars-ios",
            "gamewars://oauth/callback",
        )
        .unwrap();
        assert!(pkce.authorize_url.contains("code_challenge_method=S256"));
        assert_eq!(tx.code_verifier.len(), 43);

        // 错误 state 或裸 token 注入必须拒绝
        assert!(verify_oauth_callback_url("gamewars://oauth/callback?token=evil", &tx).is_err());
        assert!(
            verify_oauth_callback_url("gamewars://oauth/callback?code=abc&state=wrong", &tx)
                .is_err()
        );
        let code = verify_oauth_callback_url(
            &format!(
                "gamewars://oauth/callback?code=valid_code_123&state={}",
                pkce.state
            ),
            &tx,
        )
        .unwrap();
        assert_eq!(code, "valid_code_123");

        let mut sched = ZeroStutterScheduler::new(4);
        sched.enqueue(IoJob {
            id: 1,
            generation: 0,
            priority: IoPriority::P1CurrentCardPrewarm,
            key: "pub1:index.html".into(),
            bytes: 1024,
        });
        assert!(!sched.enqueue(IoJob {
            id: 2,
            generation: 0,
            priority: IoPriority::P1CurrentCardPrewarm,
            key: "pub1:index.html".into(),
            bytes: 1024,
        }));
        sched.enter_play_mode();
        assert!(sched.poll_next().is_none());

        // 验证两阶段驱逐不会在空间不足时提前误删部分块
        let mut cache = ContentAddressedCache::new(10_000);
        cache.insert_blob("pinned1".into(), 7_000).unwrap();
        cache.insert_blob("cold1".into(), 2_000).unwrap();
        cache.pin_active_game_blobs(["pinned1"]);
        assert!(matches!(
            cache.insert_blob("too_big".into(), 5_000),
            Err(MemStorageError::InsufficientUnpinnedSpace { .. })
        ));
        assert!(cache.contains_blob("cold1"));

        let item = FeedGameItem {
            publication_id: "p1".into(),
            game_id: "g1".into(),
            version_id: "v1".into(),
            slug: "s1".into(),
            label: "v1".into(),
            title: "T".into(),
            summary: String::new(),
            orientation: Orientation::Portrait,
            controls: vec!["touch".into()],
            entry_path: "index.html".into(),
            total_bytes: 100,
            boot_files: vec!["index.html".into()],
            default_climax_slice_id: "c1".into(),
            clips: vec![FeedClipCard::climax_slice(
                "C1".into(),
                "c.mp4".into(),
                "/c.mp4".into(),
                11_000,
                "c1".into(),
                vec!["Tag".into()],
                vec![],
                100,
                "p.json".into(),
            )],
        };
        let mut feed = SwipeFeedMachine::new(vec![item]);
        let ticket = feed
            .enter_play(false, "nonce1", "boot1".into(), 1, "guest".into())
            .unwrap();
        assert!(feed.is_video_decoder_active());
        assert!(!feed.mark_game_ready(Some("wrong-session")));
        assert!(feed.mark_game_ready(Some(&ticket.session_id)));
        assert!(!feed.is_video_decoder_active());
    }
}
