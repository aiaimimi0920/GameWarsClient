//! Android JNI (`com.yamiyu.gamewars.core.GameWarsCoreJni`) 代际安全桥接层：
//! - 句柄使用 64 位代际注册表 ID，销毁与后台 I/O 线程并发重叠绝无 Use-After-Free；
//! - 全入口 `guard_ffi` (`catch_unwind`) 与 JVM pending exception 检查；
//! - `nativeVfsResolveFramed` 单帧封装状态码（200/206/400/404/410/416/502）、完整响应头 JSON 与原始字节体，零 Base64 膨胀、零元数据丢失。

use crate::registry::{get_engine, guard_ffi, register_engine, unregister_engine};
use gamewars_core::engine::GameWarsEngine;
use jni::objects::{JClass, JString};
use jni::sys::{jboolean, jint, jlong};
use jni::JNIEnv;
use serde::Serialize;
use std::path::Path;

mod vfs;
pub use vfs::*;

fn jstr(env: &mut JNIEnv, input: &JString) -> Option<String> {
    if env.exception_check().unwrap_or(true) || input.is_null() {
        return None;
    }
    env.get_string(input).ok().map(|s| s.into())
}

#[derive(Serialize)]
struct FfiOk<'a, T: Serialize> {
    ok: bool,
    result: &'a T,
}

#[derive(Serialize)]
struct FfiErr<'a> {
    ok: bool,
    error: &'a str,
}

fn jout_ok<'local, T: Serialize>(env: &mut JNIEnv<'local>, val: &T) -> JString<'local> {
    if env.exception_check().unwrap_or(true) {
        return JString::default();
    }
    let payload = serde_json::to_string(&FfiOk {
        ok: true,
        result: val,
    })
    .unwrap_or_else(|_| "{\"ok\":false,\"error\":\"SERIALIZE_FAILED\"}".into());
    env.new_string(payload)
        .unwrap_or_else(|_| JString::default())
}

fn jout_err<'local>(env: &mut JNIEnv<'local>, err: impl ToString) -> JString<'local> {
    if env.exception_check().unwrap_or(true) {
        return JString::default();
    }
    let text = err.to_string();
    let payload = serde_json::to_string(&FfiErr {
        ok: false,
        error: &text,
    })
    .unwrap_or_else(|_| "{\"ok\":false,\"error\":\"SERIALIZE_FAILED\"}".into());
    env.new_string(payload)
        .unwrap_or_else(|_| JString::default())
}

fn lookup_engine(handle: jlong) -> Option<std::sync::Arc<GameWarsEngine>> {
    if handle <= 0 {
        return None;
    }
    get_engine(handle as usize)
}

#[no_mangle]
pub extern "system" fn Java_com_yamiyu_gamewars_core_GameWarsCoreJni_nativeSocialJson<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    auth_generation: jlong,
    command: JString<'local>,
) -> JString<'local> {
    guard_ffi(JString::default(), || {
        let Some(engine) = lookup_engine(handle) else {
            return jout_err(&mut env, "INVALID_OR_CLOSED_HANDLE");
        };
        let Some(command) = jstr(&mut env, &command).filter(|s| s.len() <= 8192) else {
            return jout_err(&mut env, "INVALID_SOCIAL_COMMAND");
        };
        let Ok(command) = serde_json::from_str(&command) else {
            return jout_err(&mut env, "INVALID_SOCIAL_COMMAND");
        };
        match engine.request_social(auth_generation as u64, command) {
            Ok(result) => jout_ok(&mut env, &result),
            Err(error) => jout_err(&mut env, error),
        }
    })
}

#[no_mangle]
pub extern "system" fn Java_com_yamiyu_gamewars_core_GameWarsCoreJni_nativeCreate<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    data_dir: JString<'local>,
    quota_bytes: jlong,
    platform: JString<'local>,
    api_origin: JString<'local>,
) -> jlong {
    guard_ffi(0, || {
        let Some(dir) = jstr(&mut env, &data_dir) else {
            return 0;
        };
        let plat = jstr(&mut env, &platform).unwrap_or_else(|| "android".into());
        let origin = jstr(&mut env, &api_origin).filter(|s| !s.is_empty());
        match GameWarsEngine::new(
            Path::new(&dir),
            quota_bytes.max(1_048_576) as u64,
            plat,
            origin,
        ) {
            Ok(engine) => register_engine(engine) as jlong,
            Err(_) => 0,
        }
    })
}

#[no_mangle]
pub extern "system" fn Java_com_yamiyu_gamewars_core_GameWarsCoreJni_nativeDestroy(
    _env: JNIEnv,
    _class: JClass,
    handle: jlong,
) {
    guard_ffi((), || {
        if handle > 0 {
            let _ = unregister_engine(handle as usize);
        }
    });
}

#[no_mangle]
pub extern "system" fn Java_com_yamiyu_gamewars_core_GameWarsCoreJni_nativeStatusJson<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
) -> JString<'local> {
    guard_ffi(JString::default(), || {
        let Some(engine) = lookup_engine(handle) else {
            return jout_err(&mut env, "INVALID_OR_CLOSED_HANDLE");
        };
        jout_ok(&mut env, &engine.status_snapshot())
    })
}

#[no_mangle]
pub extern "system" fn Java_com_yamiyu_gamewars_core_GameWarsCoreJni_nativeSyncFeedJson<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    orientation: JString<'local>,
) -> JString<'local> {
    guard_ffi(JString::default(), || {
        let Some(engine) = lookup_engine(handle) else {
            return jout_err(&mut env, "INVALID_OR_CLOSED_HANDLE");
        };
        let orient = jstr(&mut env, &orientation).filter(|s| !s.is_empty());
        match engine.sync_remote_feed(orient.as_deref()) {
            Ok(snap) => jout_ok(&mut env, &snap),
            Err(e) => jout_err(&mut env, e),
        }
    })
}

#[no_mangle]
pub extern "system" fn Java_com_yamiyu_gamewars_core_GameWarsCoreJni_nativeImportSampleJson<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    sample_dir: JString<'local>,
) -> JString<'local> {
    guard_ffi(JString::default(), || {
        let Some(engine) = lookup_engine(handle) else {
            return jout_err(&mut env, "INVALID_OR_CLOSED_HANDLE");
        };
        let Some(dir) = jstr(&mut env, &sample_dir) else {
            return jout_err(&mut env, "INVALID_SAMPLE_DIR");
        };
        match engine.import_local_sample_dir(Path::new(&dir)) {
            Ok(item) => jout_ok(&mut env, &item),
            Err(e) => jout_err(&mut env, e),
        }
    })
}

#[no_mangle]
pub extern "system" fn Java_com_yamiyu_gamewars_core_GameWarsCoreJni_nativeJumpToPublication(
    mut env: JNIEnv,
    _class: JClass,
    handle: jlong,
    publication_id: JString,
) -> jboolean {
    guard_ffi(0, || {
        let (Some(engine), Some(id)) = (lookup_engine(handle), jstr(&mut env, &publication_id))
        else {
            return 0;
        };
        engine.jump_to_publication(&id) as jboolean
    })
}

#[no_mangle]
pub extern "system" fn Java_com_yamiyu_gamewars_core_GameWarsCoreJni_nativeSwipeGameJson<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    delta: jint,
) -> JString<'local> {
    guard_ffi(JString::default(), || {
        let Some(engine) = lookup_engine(handle) else {
            return jout_err(&mut env, "INVALID_OR_CLOSED_HANDLE");
        };
        jout_ok(&mut env, &engine.swipe_game(delta as isize))
    })
}

#[no_mangle]
pub extern "system" fn Java_com_yamiyu_gamewars_core_GameWarsCoreJni_nativeSwipeClipJson<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    delta: jint,
) -> JString<'local> {
    guard_ffi(JString::default(), || {
        let Some(engine) = lookup_engine(handle) else {
            return jout_err(&mut env, "INVALID_OR_CLOSED_HANDLE");
        };
        jout_ok(&mut env, &engine.swipe_clip(delta as isize))
    })
}

#[no_mangle]
pub extern "system" fn Java_com_yamiyu_gamewars_core_GameWarsCoreJni_nativeEnterPlayJson<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    full_campaign: jboolean,
) -> JString<'local> {
    guard_ffi(JString::default(), || {
        let Some(engine) = lookup_engine(handle) else {
            return jout_err(&mut env, "INVALID_OR_CLOSED_HANDLE");
        };
        jout_ok(&mut env, &engine.enter_play(full_campaign != 0))
    })
}

#[no_mangle]
pub extern "system" fn Java_com_yamiyu_gamewars_core_GameWarsCoreJni_nativeMarkReadyJson<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
) -> JString<'local> {
    guard_ffi(JString::default(), || {
        let Some(engine) = lookup_engine(handle) else {
            return jout_err(&mut env, "INVALID_OR_CLOSED_HANDLE");
        };
        jout_ok(&mut env, &engine.mark_game_ready())
    })
}

#[no_mangle]
pub extern "system" fn Java_com_yamiyu_gamewars_core_GameWarsCoreJni_nativeMarkSessionReadyJson<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    session_id: JString<'local>,
) -> JString<'local> {
    guard_ffi(JString::default(), || {
        let Some(engine) = lookup_engine(handle) else {
            return jout_err(&mut env, "INVALID_OR_CLOSED_HANDLE");
        };
        let sid = jstr(&mut env, &session_id).filter(|s| !s.is_empty());
        jout_ok(&mut env, &engine.mark_session_ready(sid.as_deref()))
    })
}

#[no_mangle]
pub extern "system" fn Java_com_yamiyu_gamewars_core_GameWarsCoreJni_nativeExitPlayJson<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
) -> JString<'local> {
    guard_ffi(JString::default(), || {
        let Some(engine) = lookup_engine(handle) else {
            return jout_err(&mut env, "INVALID_OR_CLOSED_HANDLE");
        };
        jout_ok(&mut env, &engine.exit_play_to_feed())
    })
}

#[no_mangle]
pub extern "system" fn Java_com_yamiyu_gamewars_core_GameWarsCoreJni_nativeExitPlaySessionJson<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    session_id: JString<'local>,
) -> JString<'local> {
    guard_ffi(JString::default(), || {
        let Some(engine) = lookup_engine(handle) else {
            return jout_err(&mut env, "INVALID_OR_CLOSED_HANDLE");
        };
        let sid = jstr(&mut env, &session_id).filter(|s| !s.is_empty());
        jout_ok(&mut env, &engine.exit_play_session(sid.as_deref()))
    })
}

#[no_mangle]
pub extern "system" fn Java_com_yamiyu_gamewars_core_GameWarsCoreJni_nativeSaveSlotJson<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    game_id: JString<'local>,
    slot: JString<'local>,
    data_json: JString<'local>,
) -> JString<'local> {
    guard_ffi(JString::default(), || {
        let Some(engine) = lookup_engine(handle) else {
            return jout_err(&mut env, "INVALID_OR_CLOSED_HANDLE");
        };
        let (Some(gid), Some(sl), Some(raw)) = (
            jstr(&mut env, &game_id),
            jstr(&mut env, &slot),
            jstr(&mut env, &data_json),
        ) else {
            return jout_err(&mut env, "INVALID_ARGS");
        };
        let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) else {
            return jout_err(&mut env, "INVALID_JSON");
        };
        match engine.save_game_slot(&gid, &sl, val) {
            Ok(rec) => jout_ok(&mut env, &rec),
            Err(e) => jout_err(&mut env, e),
        }
    })
}

#[no_mangle]
pub extern "system" fn Java_com_yamiyu_gamewars_core_GameWarsCoreJni_nativeSaveSessionSlotJson<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    session_id: JString<'local>,
    slot: JString<'local>,
    data_json: JString<'local>,
) -> JString<'local> {
    guard_ffi(JString::default(), || {
        let Some(engine) = lookup_engine(handle) else {
            return jout_err(&mut env, "INVALID_OR_CLOSED_HANDLE");
        };
        let (Some(sid), Some(sl), Some(raw)) = (
            jstr(&mut env, &session_id),
            jstr(&mut env, &slot),
            jstr(&mut env, &data_json),
        ) else {
            return jout_err(&mut env, "INVALID_ARGS");
        };
        let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) else {
            return jout_err(&mut env, "INVALID_JSON");
        };
        match engine.save_session_slot(&sid, &sl, val) {
            Ok(rec) => jout_ok(&mut env, &rec),
            Err(e) => jout_err(&mut env, e),
        }
    })
}

#[no_mangle]
pub extern "system" fn Java_com_yamiyu_gamewars_core_GameWarsCoreJni_nativeLoadSlotJson<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    game_id: JString<'local>,
    slot: JString<'local>,
) -> JString<'local> {
    guard_ffi(JString::default(), || {
        let Some(engine) = lookup_engine(handle) else {
            return jout_err(&mut env, "INVALID_OR_CLOSED_HANDLE");
        };
        let (Some(gid), Some(sl)) = (jstr(&mut env, &game_id), jstr(&mut env, &slot)) else {
            return jout_err(&mut env, "INVALID_ARGS");
        };
        match engine.load_game_slot(&gid, &sl) {
            Ok(rec) => jout_ok(&mut env, &rec),
            Err(e) => jout_err(&mut env, e),
        }
    })
}

#[no_mangle]
pub extern "system" fn Java_com_yamiyu_gamewars_core_GameWarsCoreJni_nativeLoadSessionSlotJson<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    session_id: JString<'local>,
    slot: JString<'local>,
) -> JString<'local> {
    guard_ffi(JString::default(), || {
        let Some(engine) = lookup_engine(handle) else {
            return jout_err(&mut env, "INVALID_OR_CLOSED_HANDLE");
        };
        let (Some(sid), Some(sl)) = (jstr(&mut env, &session_id), jstr(&mut env, &slot)) else {
            return jout_err(&mut env, "INVALID_ARGS");
        };
        match engine.load_session_slot(&sid, &sl) {
            Ok(rec) => jout_ok(&mut env, &rec),
            Err(e) => jout_err(&mut env, e),
        }
    })
}

#[no_mangle]
pub extern "system" fn Java_com_yamiyu_gamewars_core_GameWarsCoreJni_nativeLoadSessionSlotBootstrapJson<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    session_id: JString<'local>,
    slot: JString<'local>,
) -> JString<'local> {
    guard_ffi(JString::default(), || {
        let Some(engine) = lookup_engine(handle) else {
            return jout_err(&mut env, "INVALID_OR_CLOSED_HANDLE");
        };
        let (Some(sid), Some(sl)) = (jstr(&mut env, &session_id), jstr(&mut env, &slot)) else {
            return jout_err(&mut env, "INVALID_ARGS");
        };
        match engine.load_session_slot_bootstrap(&sid, &sl) {
            Ok(rec) => jout_ok(&mut env, &rec),
            Err(e) => jout_err(&mut env, e),
        }
    })
}

#[no_mangle]
pub extern "system" fn Java_com_yamiyu_gamewars_core_GameWarsCoreJni_nativePrewarmStep(
    _env: JNIEnv,
    _class: JClass,
    handle: jlong,
    max_files: jint,
) -> jint {
    guard_ffi(-1, || {
        let Some(engine) = lookup_engine(handle) else {
            return -1;
        };
        let count = (max_files.max(1) as usize).min(32);
        engine.prewarm_parallel(count, 4) as jint
    })
}

#[no_mangle]
pub extern "system" fn Java_com_yamiyu_gamewars_core_GameWarsCoreJni_nativeDeleteSlotJson<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    game_id: JString<'local>,
    slot: JString<'local>,
) -> JString<'local> {
    guard_ffi(JString::default(), || {
        let Some(engine) = lookup_engine(handle) else {
            return jout_err(&mut env, "INVALID_OR_CLOSED_HANDLE");
        };
        let (Some(gid), Some(sl)) = (jstr(&mut env, &game_id), jstr(&mut env, &slot)) else {
            return jout_err(&mut env, "INVALID_ARGS");
        };
        match engine.delete_game_slot(&gid, &sl) {
            Ok(deleted) => jout_ok(&mut env, &serde_json::json!({ "deleted": deleted })),
            Err(e) => jout_err(&mut env, e),
        }
    })
}

#[no_mangle]
pub extern "system" fn Java_com_yamiyu_gamewars_core_GameWarsCoreJni_nativeDeleteSessionSlotJson<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    session_id: JString<'local>,
    slot: JString<'local>,
) -> JString<'local> {
    guard_ffi(JString::default(), || {
        let Some(engine) = lookup_engine(handle) else {
            return jout_err(&mut env, "INVALID_OR_CLOSED_HANDLE");
        };
        let (Some(sid), Some(sl)) = (jstr(&mut env, &session_id), jstr(&mut env, &slot)) else {
            return jout_err(&mut env, "INVALID_ARGS");
        };
        match engine.delete_session_slot(&sid, &sl) {
            Ok(deleted) => jout_ok(&mut env, &serde_json::json!({ "deleted": deleted })),
            Err(e) => jout_err(&mut env, e),
        }
    })
}

#[no_mangle]
pub extern "system" fn Java_com_yamiyu_gamewars_core_GameWarsCoreJni_nativeListSessionSavesJson<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    session_id: JString<'local>,
) -> JString<'local> {
    guard_ffi(JString::default(), || {
        let Some(engine) = lookup_engine(handle) else {
            return jout_err(&mut env, "INVALID_OR_CLOSED_HANDLE");
        };
        let Some(sid) = jstr(&mut env, &session_id) else {
            return jout_err(&mut env, "INVALID_ARGS");
        };
        match engine.list_session_saves(&sid) {
            Ok(items) => jout_ok(&mut env, &items),
            Err(e) => jout_err(&mut env, e),
        }
    })
}

#[no_mangle]
pub extern "system" fn Java_com_yamiyu_gamewars_core_GameWarsCoreJni_nativePkceStartJson<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    issuer: JString<'local>,
    client_id: JString<'local>,
    redirect_uri: JString<'local>,
) -> JString<'local> {
    guard_ffi(JString::default(), || {
        let Some(engine) = lookup_engine(handle) else {
            return jout_err(&mut env, "INVALID_OR_CLOSED_HANDLE");
        };
        let (Some(cid), Some(redir)) = (jstr(&mut env, &client_id), jstr(&mut env, &redirect_uri))
        else {
            return jout_err(&mut env, "INVALID_ARGS");
        };
        let iss = jstr(&mut env, &issuer).filter(|s| !s.is_empty());
        match engine.start_naccount_pkce(iss.as_deref(), &cid, &redir) {
            Ok(pkce) => jout_ok(&mut env, &pkce),
            Err(e) => jout_err(&mut env, e),
        }
    })
}

#[no_mangle]
pub extern "system" fn Java_com_yamiyu_gamewars_core_GameWarsCoreJni_nativeCompleteOAuthJson<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    callback_url: JString<'local>,
) -> JString<'local> {
    guard_ffi(JString::default(), || {
        let Some(engine) = lookup_engine(handle) else {
            return jout_err(&mut env, "INVALID_OR_CLOSED_HANDLE");
        };
        let Some(cb) = jstr(&mut env, &callback_url) else {
            return jout_err(&mut env, "INVALID_ARGS");
        };
        match engine.complete_oauth_callback(&cb) {
            Ok(principal) => jout_ok(&mut env, &serde_json::json!({ "principal": principal })),
            Err(e) => jout_err(&mut env, e),
        }
    })
}

#[no_mangle]
pub extern "system" fn Java_com_yamiyu_gamewars_core_GameWarsCoreJni_nativeSetBearerTokenJson<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    token: JString<'local>,
    verify_remote: jboolean,
) -> JString<'local> {
    guard_ffi(JString::default(), || {
        let Some(engine) = lookup_engine(handle) else {
            return jout_err(&mut env, "INVALID_OR_CLOSED_HANDLE");
        };
        let tok = jstr(&mut env, &token).unwrap_or_default();
        match engine.set_bearer_token(tok, verify_remote != 0) {
            Ok(principal) => jout_ok(&mut env, &serde_json::json!({ "principal": principal })),
            Err(e) => jout_err(&mut env, e),
        }
    })
}

#[no_mangle]
pub extern "system" fn Java_com_yamiyu_gamewars_core_GameWarsCoreJni_nativeClearCache(
    _env: JNIEnv,
    _class: JClass,
    handle: jlong,
) -> jint {
    guard_ffi(-1, || {
        let Some(engine) = lookup_engine(handle) else {
            return -1;
        };
        engine
            .clear_evictable_cache()
            .map(|c| c as jint)
            .unwrap_or(-1)
    })
}
