//! Tauri 2 IPC 命令集：
//! - 双重校验调用方 WebView URL 来源仅限主壳 `tauri.localhost`（拒绝任何 `gamewars-game` 源）；
//! - 所有磁盘打包、回源同步与网络 I/O 统一卸载至 `spawn_blocking`，保证主壳 UI 与 VFS 零抢占。

use gamewars_core::cloud::UploadVersionReceipt;
use gamewars_core::engine::{GameWarsEngine, IpcStatusSnapshot};
use gamewars_core::feed::{FeedSnapshot, StageState};
use gamewars_core::manifest::{pack_game_directory, PackedGameBundle};
use gamewars_core::social::SocialRequest;
use gamewars_core::storage::SaveSlotRecord;
use serde::Serialize;
use std::path::PathBuf;
use std::sync::Mutex;
use tauri::{State, Webview, WebviewWindow};

pub struct DesktopAppState {
    pub engine: GameWarsEngine,
    pub startup_notice: Mutex<Option<String>>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PackInspectionReport {
    pub slug: String,
    pub title: String,
    pub total_bytes: u64,
    pub unique_blob_count: usize,
    pub bundle: PackedGameBundle,
}

fn ensure_main_shell_caller(webview: &Webview) -> Result<(), String> {
    if webview.label() != "main" {
        return Err("UNAUTHORIZED_WEBVIEW_LABEL".into());
    }
    let url = webview.url().map_err(|e| e.to_string())?;
    let scheme = url.scheme();
    let host = url.host_str().unwrap_or("");
    let trusted = (scheme == "tauri" && (host == "localhost" || host.is_empty()))
        || ((scheme == "http" || scheme == "https") && host == "tauri.localhost");
    if !trusted {
        return Err(format!("UNAUTHORIZED_CALLER_ORIGIN:{scheme}://{host}"));
    }
    Ok(())
}

async fn run_blocking<T, F>(job: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, String> + Send + 'static,
{
    tauri::async_runtime::spawn_blocking(job)
        .await
        .map_err(|e| format!("TASK_JOIN_ERROR:{e}"))?
}

fn status_response(engine: &GameWarsEngine) -> Result<tauri::ipc::Response, String> {
    json_response(engine.ipc_status_json())
}

fn json_response(json: serde_json::Result<String>) -> Result<tauri::ipc::Response, String> {
    json.map(tauri::ipc::Response::new)
        .map_err(|e| e.to_string())
}

#[test]
fn status_response_is_a_json_object_not_an_encoded_string() {
    use tauri::ipc::{InvokeResponseBody, IpcResponse};
    let data = tempfile::tempdir().unwrap();
    let engine = GameWarsEngine::new(data.path(), 64 << 20, "pc", None).unwrap();
    let response = status_response(&engine).unwrap().body().unwrap();
    let InvokeResponseBody::Json(json) = response else {
        panic!("expected JSON");
    };
    assert_eq!(
        json,
        serde_json::to_string(&engine.status_snapshot()).unwrap()
    );
}

#[tauri::command]
pub fn gamewars_get_status(
    webview: Webview,
    state: State<'_, DesktopAppState>,
) -> Result<tauri::ipc::Response, String> {
    ensure_main_shell_caller(&webview)?;
    status_response(&state.engine)
}

#[tauri::command]
pub fn gamewars_take_startup_notice(
    webview: Webview,
    state: State<'_, DesktopAppState>,
) -> Result<Option<String>, String> {
    ensure_main_shell_caller(&webview)?;
    Ok(state.startup_notice.lock().ok().and_then(|mut g| g.take()))
}

#[tauri::command]
pub fn gamewars_set_api_origin(
    webview: Webview,
    state: State<'_, DesktopAppState>,
    origin: String,
) -> Result<tauri::ipc::Response, String> {
    ensure_main_shell_caller(&webview)?;
    state
        .engine
        .set_api_origin(origin)
        .map_err(|e| e.to_string())?;
    status_response(&state.engine)
}

#[tauri::command]
pub async fn gamewars_sync_remote_feed(
    webview: Webview,
    state: State<'_, DesktopAppState>,
    orientation: Option<String>,
) -> Result<FeedSnapshot, String> {
    ensure_main_shell_caller(&webview)?;
    let engine = state.engine.clone();
    run_blocking(move || {
        engine
            .sync_remote_feed(orientation.as_deref())
            .map_err(|e| e.to_string())
    })
    .await
}

#[tauri::command]
pub async fn gamewars_import_local_sample(
    webview: Webview,
    state: State<'_, DesktopAppState>,
    sample_dir: String,
) -> Result<tauri::ipc::Response, String> {
    ensure_main_shell_caller(&webview)?;
    let engine = state.engine.clone();
    run_blocking(move || {
        engine
            .import_local_sample_dir(&PathBuf::from(sample_dir))
            .map_err(|e| e.to_string())?;
        status_response(&engine)
    })
    .await
}

#[tauri::command]
pub fn gamewars_swipe_game(
    webview: Webview,
    state: State<'_, DesktopAppState>,
    delta: i32,
) -> Result<FeedSnapshot, String> {
    ensure_main_shell_caller(&webview)?;
    Ok(state.engine.swipe_game(delta as isize))
}

#[tauri::command]
pub fn gamewars_swipe_clip(
    webview: Webview,
    state: State<'_, DesktopAppState>,
    delta: i32,
) -> Result<FeedSnapshot, String> {
    ensure_main_shell_caller(&webview)?;
    Ok(state.engine.swipe_clip(delta as isize))
}

#[tauri::command]
pub fn gamewars_select_clip(
    webview: Webview,
    state: State<'_, DesktopAppState>,
    index: usize,
) -> Result<FeedSnapshot, String> {
    ensure_main_shell_caller(&webview)?;
    Ok(state.engine.select_clip(index))
}

#[tauri::command]
pub fn gamewars_enter_play(
    webview: Webview,
    state: State<'_, DesktopAppState>,
    full_campaign: bool,
) -> Result<tauri::ipc::Response, String> {
    ensure_main_shell_caller(&webview)?;
    json_response(state.engine.enter_play_status_json(full_campaign))
}

#[tauri::command]
pub fn gamewars_mark_ready(
    webview: Webview,
    state: State<'_, DesktopAppState>,
    session_id: String,
) -> Result<FeedSnapshot, String> {
    ensure_main_shell_caller(&webview)?;
    if session_id.trim().is_empty() {
        return Err("MISSING_SESSION_ID".into());
    }
    let snap = state.engine.mark_session_ready(Some(&session_id));
    match &snap.stage {
        StageState::Playing {
            session_id: active_sid,
            first_frame_ready: true,
            ..
        } if active_sid == &session_id => Ok(snap),
        _ => Err("PLAY_SESSION_NOT_ACTIVE".into()),
    }
}

#[tauri::command]
pub fn gamewars_exit_play(
    webview: Webview,
    state: State<'_, DesktopAppState>,
    session_id: Option<String>,
) -> Result<tauri::ipc::Response, String> {
    ensure_main_shell_caller(&webview)?;
    json_response(state.engine.exit_play_status_json(session_id.as_deref()))
}

#[tauri::command]
pub async fn gamewars_prewarm_step(
    webview: Webview,
    state: State<'_, DesktopAppState>,
) -> Result<usize, String> {
    ensure_main_shell_caller(&webview)?;
    let engine = state.engine.clone();
    // 4 路有界并发排空当前卡片全部首跳预热文件（含 presetPath 与 preloadFiles），不再截断在 4 个文件。
    run_blocking(move || Ok(engine.prewarm_parallel(32, 4))).await
}

#[tauri::command]
pub async fn gamewars_save_session_slot(
    webview: Webview,
    state: State<'_, DesktopAppState>,
    session_id: String,
    slot: String,
    data: serde_json::Value,
) -> Result<SaveSlotRecord, String> {
    ensure_main_shell_caller(&webview)?;
    let engine = state.engine.clone();
    run_blocking(move || {
        engine
            .save_session_slot(&session_id, &slot, data)
            .map_err(|e| e.to_string())
    })
    .await
}

#[tauri::command]
pub async fn gamewars_load_session_slot(
    webview: Webview,
    state: State<'_, DesktopAppState>,
    session_id: String,
    slot: String,
    bootstrap_only: Option<bool>,
) -> Result<Option<SaveSlotRecord>, String> {
    ensure_main_shell_caller(&webview)?;
    let engine = state.engine.clone();
    run_blocking(move || {
        if bootstrap_only.unwrap_or(false) {
            engine.load_session_slot_bootstrap(&session_id, &slot)
        } else {
            engine.load_session_slot(&session_id, &slot)
        }
        .map_err(|e| e.to_string())
    })
    .await
}

#[tauri::command]
pub async fn gamewars_list_saves(
    webview: Webview,
    state: State<'_, DesktopAppState>,
    game_id: String,
) -> Result<Vec<SaveSlotRecord>, String> {
    ensure_main_shell_caller(&webview)?;
    let engine = state.engine.clone();
    run_blocking(move || engine.list_local_saves(&game_id).map_err(|e| e.to_string())).await
}

#[tauri::command]
pub async fn gamewars_list_session_saves(
    webview: Webview,
    state: State<'_, DesktopAppState>,
    session_id: String,
) -> Result<Vec<SaveSlotRecord>, String> {
    ensure_main_shell_caller(&webview)?;
    let engine = state.engine.clone();
    run_blocking(move || {
        engine
            .list_session_saves(&session_id)
            .map_err(|e| e.to_string())
    })
    .await
}

#[tauri::command]
pub async fn gamewars_delete_session_slot(
    webview: Webview,
    state: State<'_, DesktopAppState>,
    session_id: String,
    slot: String,
) -> Result<bool, String> {
    ensure_main_shell_caller(&webview)?;
    let engine = state.engine.clone();
    run_blocking(move || {
        engine
            .delete_session_slot(&session_id, &slot)
            .map_err(|e| e.to_string())
    })
    .await
}

#[tauri::command]
pub async fn gamewars_delete_save_slot(
    webview: Webview,
    state: State<'_, DesktopAppState>,
    game_id: String,
    slot: String,
) -> Result<bool, String> {
    ensure_main_shell_caller(&webview)?;
    let engine = state.engine.clone();
    run_blocking(move || {
        engine
            .delete_game_slot(&game_id, &slot)
            .map_err(|e| e.to_string())
    })
    .await
}

#[tauri::command]
pub async fn gamewars_request_social(
    webview: Webview,
    state: State<'_, DesktopAppState>,
    auth_generation: u64,
    command: serde_json::Value,
) -> Result<serde_json::Value, String> {
    ensure_main_shell_caller(&webview)?;
    let parsed: SocialRequest =
        serde_json::from_value(command).map_err(|e| format!("INVALID_SOCIAL_COMMAND:{e}"))?;
    let engine = state.engine.clone();
    run_blocking(move || {
        engine
            .request_social(auth_generation, parsed)
            .map_err(|e| e.to_string())
    })
    .await
}

#[tauri::command]
pub async fn gamewars_clear_blob_cache(
    webview: Webview,
    state: State<'_, DesktopAppState>,
) -> Result<(usize, IpcStatusSnapshot), String> {
    ensure_main_shell_caller(&webview)?;
    let engine = state.engine.clone();
    run_blocking(move || {
        let removed = engine.clear_evictable_cache().map_err(|e| e.to_string())?;
        Ok((removed, engine.ipc_status_snapshot()))
    })
    .await
}

#[tauri::command]
pub async fn gamewars_set_cache_quota_gb(
    webview: Webview,
    state: State<'_, DesktopAppState>,
    quota_gb: u64,
) -> Result<tauri::ipc::Response, String> {
    ensure_main_shell_caller(&webview)?;
    let engine = state.engine.clone();
    run_blocking(move || {
        let bytes = quota_gb.clamp(1, 200) * 1024 * 1024 * 1024;
        engine
            .set_cache_quota_bytes(bytes)
            .map_err(|e| e.to_string())?;
        status_response(&engine)
    })
    .await
}

#[tauri::command]
pub async fn gamewars_set_bearer_token(
    webview: Webview,
    state: State<'_, DesktopAppState>,
    token: String,
    verify_remote: bool,
) -> Result<tauri::ipc::Response, String> {
    ensure_main_shell_caller(&webview)?;
    let engine = state.engine.clone();
    run_blocking(move || {
        engine
            .set_bearer_token(token, verify_remote)
            .map_err(|e| e.to_string())?;
        status_response(&engine)
    })
    .await
}

#[tauri::command]
pub fn gamewars_start_pkce(
    webview: Webview,
    state: State<'_, DesktopAppState>,
    client_id: String,
    redirect_uri: String,
) -> Result<gamewars_core::auth::PkceChallenge, String> {
    ensure_main_shell_caller(&webview)?;
    state
        .engine
        .start_naccount_pkce(None, &client_id, &redirect_uri)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn gamewars_complete_oauth(
    webview: Webview,
    state: State<'_, DesktopAppState>,
    callback_url: String,
) -> Result<tauri::ipc::Response, String> {
    ensure_main_shell_caller(&webview)?;
    let engine = state.engine.clone();
    run_blocking(move || {
        engine
            .complete_oauth_callback(&callback_url)
            .map_err(|e| e.to_string())?;
        status_response(&engine)
    })
    .await
}

#[tauri::command]
pub async fn gamewars_browser_login(
    webview: Webview,
    state: State<'_, DesktopAppState>,
    client_id: Option<String>,
) -> Result<tauri::ipc::Response, String> {
    ensure_main_shell_caller(&webview)?;
    let engine = state.engine.clone();
    run_blocking(move || {
        engine
            .browser_login_naccount(
                None,
                client_id.as_deref(),
                std::time::Duration::from_secs(180),
            )
            .map_err(|e| e.to_string())?;
        status_response(&engine)
    })
    .await
}

#[tauri::command]
pub async fn gamewars_verify_or_pack_dir(
    webview: Webview,
    source_dir: String,
    out_dir: Option<String>,
) -> Result<PackInspectionReport, String> {
    ensure_main_shell_caller(&webview)?;
    run_blocking(move || {
        let out_path = out_dir.filter(|s| !s.trim().is_empty()).map(PathBuf::from);
        let (bundle, _) = pack_game_directory(&PathBuf::from(source_dir), out_path.as_deref())
            .map_err(|e| e.to_string())?;
        Ok(PackInspectionReport {
            slug: bundle.manifest.slug.clone(),
            title: bundle.manifest.title.clone(),
            total_bytes: bundle.total_bytes,
            unique_blob_count: bundle.unique_blob_count,
            bundle,
        })
    })
    .await
}

#[tauri::command]
pub async fn gamewars_upload_creator_version(
    webview: Webview,
    state: State<'_, DesktopAppState>,
    game_id: String,
    game_revision: u64,
    label: String,
    source_dir: String,
) -> Result<UploadVersionReceipt, String> {
    ensure_main_shell_caller(&webview)?;
    let engine = state.engine.clone();
    run_blocking(move || {
        engine
            .upload_creator_version(&game_id, game_revision, &label, &PathBuf::from(source_dir))
            .map_err(|e| e.to_string())
    })
    .await
}

#[tauri::command]
pub async fn gamewars_auto_upload_dir(
    webview: Webview,
    state: State<'_, DesktopAppState>,
    label: String,
    source_dir: String,
) -> Result<UploadVersionReceipt, String> {
    ensure_main_shell_caller(&webview)?;
    let engine = state.engine.clone();
    run_blocking(move || {
        engine
            .auto_upload_creator_dir(&label, &PathBuf::from(source_dir))
            .map_err(|e| e.to_string())
    })
    .await
}

#[tauri::command]
pub fn gamewars_toggle_fullscreen(webview: Webview, window: WebviewWindow) -> Result<bool, String> {
    ensure_main_shell_caller(&webview)?;
    let current = window.is_fullscreen().map_err(|e| e.to_string())?;
    window.set_fullscreen(!current).map_err(|e| e.to_string())?;
    Ok(!current)
}
