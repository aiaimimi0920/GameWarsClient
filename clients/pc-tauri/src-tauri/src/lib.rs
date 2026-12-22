pub mod commands;
pub mod protocol;

use commands::DesktopAppState;
use gamewars_core::engine::GameWarsEngine;
use gamewars_core::storage::DESKTOP_DEFAULT_CACHE_QUOTA_BYTES;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use tauri::Manager;

fn resolve_data_dir() -> PathBuf {
    if let Ok(custom) = std::env::var("GAMEWARS_DATA_DIR") {
        if !custom.trim().is_empty() {
            return PathBuf::from(custom);
        }
    }
    dirs::data_local_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("GameWarsDesktop")
}

/// 优先从 Tauri 正式 Bundle `resource_dir` 加载内置示例游戏，开发调试态回退至工作区 `samples/`，并显式记录任何导入错误。
fn seed_bundled_samples(engine: &GameWarsEngine, resource_dir: Option<PathBuf>) -> Option<String> {
    let mut candidates = Vec::new();
    if let Some(res_root) = resource_dir {
        candidates.push(res_root.join("samples"));
    }
    #[cfg(debug_assertions)]
    {
        let workspace_samples = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .and_then(Path::parent)
            .map(|p| p.join("samples"));
        if let Some(ws) = workspace_samples {
            candidates.push(ws);
        }
    }

    for samples_root in candidates {
        let sky = samples_root.join("sky-blade-bastion");
        let neon = samples_root.join("neon-drift-circuit");
        if sky.join("gamewars.game.json").is_file() {
            let has_neon = neon.join("gamewars.game.json").is_file();
            let (sky_res, neon_res) = std::thread::scope(|s| {
                let sky_handle = s.spawn(|| engine.import_local_sample_dir(&sky));
                let neon_opt = has_neon.then(|| s.spawn(|| engine.import_local_sample_dir(&neon)));
                (sky_handle.join().ok(), neon_opt.and_then(|h| h.join().ok()))
            });
            let mut errors = Vec::new();
            if let Some(Err(e)) = sky_res {
                errors.push(format!("sky-blade-bastion: {e}"));
            }
            if let Some(Err(e)) = neon_res {
                errors.push(format!("neon-drift-circuit: {e}"));
            }
            return if errors.is_empty() {
                None
            } else {
                Some(format!("内置样本部分导入失败：{}", errors.join("; ")))
            };
        }
    }
    None
}

pub fn run() {
    let data_dir = resolve_data_dir();
    let api_origin = std::env::var("GAMEWARS_API_ORIGIN").ok();
    let engine = GameWarsEngine::new(
        &data_dir,
        DESKTOP_DEFAULT_CACHE_QUOTA_BYTES,
        "pc",
        api_origin,
    )
    .expect("failed to initialize GameWarsEngine");

    let protocol_engine = engine.clone();

    tauri::Builder::default()
        .manage(DesktopAppState {
            engine: engine.clone(),
            startup_notice: Mutex::new(None),
        })
        .setup(move |app| {
            let res_dir = app.path().resource_dir().ok();
            if let Some(warn_msg) = seed_bundled_samples(&engine, res_dir) {
                if let Ok(mut slot) = app.state::<DesktopAppState>().startup_notice.lock() {
                    *slot = Some(warn_msg);
                }
            }
            Ok(())
        })
        .register_asynchronous_uri_scheme_protocol(
            "gamewars-game",
            move |_ctx, request, responder| {
                let eng = protocol_engine.clone();
                // 使用有界 Tokio blocking 池代替每请求无界裸线程创建
                tauri::async_runtime::spawn_blocking(move || {
                    let response = protocol::build_vfs_http_response(&eng, request);
                    responder.respond(response);
                });
            },
        )
        .invoke_handler(tauri::generate_handler![
            commands::gamewars_get_status,
            commands::gamewars_take_startup_notice,
            commands::gamewars_set_api_origin,
            commands::gamewars_sync_remote_feed,
            commands::gamewars_import_local_sample,
            commands::gamewars_swipe_game,
            commands::gamewars_swipe_clip,
            commands::gamewars_select_clip,
            commands::gamewars_enter_play,
            commands::gamewars_mark_ready,
            commands::gamewars_exit_play,
            commands::gamewars_prewarm_step,
            commands::gamewars_save_session_slot,
            commands::gamewars_load_session_slot,
            commands::gamewars_list_saves,
            commands::gamewars_list_session_saves,
            commands::gamewars_delete_session_slot,
            commands::gamewars_delete_save_slot,
            commands::gamewars_request_social,
            commands::gamewars_clear_blob_cache,
            commands::gamewars_set_cache_quota_gb,
            commands::gamewars_set_bearer_token,
            commands::gamewars_start_pkce,
            commands::gamewars_complete_oauth,
            commands::gamewars_browser_login,
            commands::gamewars_verify_or_pack_dir,
            commands::gamewars_upload_creator_version,
            commands::gamewars_auto_upload_dir,
            commands::gamewars_toggle_fullscreen,
        ])
        .run(tauri::generate_context!())
        .expect("error while running GameWars PC desktop application");
}
