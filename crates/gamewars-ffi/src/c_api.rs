//! iOS / iPadOS Swift (`CGameWarsCore`) 与跨平台代际安全 C-ABI 导出接口（全入口 `catch_unwind` 保护）。

use crate::registry::{
    claim_cstring_ptr, claim_vfs_ptr, get_engine, guard_ffi, register_engine, track_cstring_ptr,
    track_vfs_ptr, unregister_engine,
};
use gamewars_core::engine::{EngineError, GameWarsEngine};
use serde::Serialize;
use std::ffi::{CStr, CString};
use std::os::raw::c_char;
use std::path::Path;
use std::ptr;

#[repr(C)]
pub struct GameWarsEngineHandle {
    _opaque: [u8; 0],
}

#[repr(C)]
pub struct GameWarsVfsBuffer {
    pub status: u16,
    pub data_ptr: *mut u8,
    pub data_len: usize,
    pub _opaque_cap: usize,
    pub total_size: u64,
    pub content_type: *mut c_char,
    pub content_range: *mut c_char,
    pub etag: *mut c_char,
    pub from_disk_cache: bool,
}

impl GameWarsVfsBuffer {
    fn status_only(status: u16, total_size: u64, content_range: Option<String>) -> Self {
        Self {
            status,
            data_ptr: ptr::null_mut(),
            data_len: 0,
            _opaque_cap: 0,
            total_size,
            content_type: into_c_string("application/json; charset=utf-8".to_string()),
            content_range: content_range.map(into_c_string).unwrap_or(ptr::null_mut()),
            etag: ptr::null_mut(),
            from_disk_cache: false,
        }
    }
}

#[inline]
fn handle_to_id(handle: *const GameWarsEngineHandle) -> usize {
    handle as usize
}

#[inline]
fn id_to_handle(id: usize) -> *mut GameWarsEngineHandle {
    id as *mut GameWarsEngineHandle
}

unsafe fn opt_cstr<'a>(ptr: *const c_char) -> Option<&'a str> {
    if ptr.is_null() {
        return None;
    }
    CStr::from_ptr(ptr).to_str().ok()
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

fn into_c_string(s: String) -> *mut c_char {
    let clean = if s.as_bytes().contains(&0) {
        s.replace('\0', "")
    } else {
        s
    };
    let raw = CString::new(clean)
        .unwrap_or_else(|_| CString::new("{\"ok\":false}").unwrap())
        .into_raw();
    track_cstring_ptr(raw as usize);
    raw
}

fn json_ok<T: Serialize>(value: &T) -> *mut c_char {
    let encoded = serde_json::to_string(&FfiOk {
        ok: true,
        result: value,
    })
    .unwrap_or_else(|_| "{\"ok\":false,\"error\":\"SERIALIZE_FAILED\"}".into());
    into_c_string(encoded)
}

fn json_err(msg: impl ToString) -> *mut c_char {
    let text = msg.to_string();
    let encoded = serde_json::to_string(&FfiErr {
        ok: false,
        error: &text,
    })
    .unwrap_or_else(|_| "{\"ok\":false,\"error\":\"SERIALIZE_FAILED\"}".into());
    into_c_string(encoded)
}

#[no_mangle]
pub unsafe extern "C" fn gamewars_engine_new(
    data_dir: *const c_char,
    quota_bytes: u64,
    platform: *const c_char,
    api_origin: *const c_char,
) -> *mut GameWarsEngineHandle {
    guard_ffi(ptr::null_mut(), || {
        let Some(dir) = opt_cstr(data_dir) else {
            return ptr::null_mut();
        };
        let plat = opt_cstr(platform).unwrap_or("ios");
        let origin = opt_cstr(api_origin)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string());
        match GameWarsEngine::new(Path::new(dir), quota_bytes, plat, origin) {
            Ok(engine) => id_to_handle(register_engine(engine)),
            Err(_) => ptr::null_mut(),
        }
    })
}

#[no_mangle]
pub unsafe extern "C" fn gamewars_engine_free(handle: *mut GameWarsEngineHandle) {
    guard_ffi((), || {
        let _ = unregister_engine(handle_to_id(handle));
    });
}

#[no_mangle]
pub unsafe extern "C" fn gamewars_string_free(ptr: *mut c_char) {
    guard_ffi((), || {
        if !ptr.is_null() && claim_cstring_ptr(ptr as usize) {
            drop(CString::from_raw(ptr));
        }
    });
}

#[no_mangle]
pub unsafe extern "C" fn gamewars_vfs_data_free(
    data_ptr: *mut u8,
    data_len: usize,
    opaque_cap: usize,
) {
    guard_ffi((), || {
        if !data_ptr.is_null() && opaque_cap > 0 && claim_vfs_ptr(data_ptr as usize) {
            drop(Vec::from_raw_parts(data_ptr, data_len, opaque_cap));
        }
    });
}

#[no_mangle]
pub unsafe extern "C" fn gamewars_vfs_buffer_free(buf: GameWarsVfsBuffer) {
    guard_ffi((), || {
        if !buf.data_ptr.is_null() && buf._opaque_cap > 0 && claim_vfs_ptr(buf.data_ptr as usize) {
            drop(Vec::from_raw_parts(
                buf.data_ptr,
                buf.data_len,
                buf._opaque_cap,
            ));
        }
        if !buf.content_type.is_null() && claim_cstring_ptr(buf.content_type as usize) {
            drop(CString::from_raw(buf.content_type));
        }
        if !buf.content_range.is_null() && claim_cstring_ptr(buf.content_range as usize) {
            drop(CString::from_raw(buf.content_range));
        }
        if !buf.etag.is_null() && claim_cstring_ptr(buf.etag as usize) {
            drop(CString::from_raw(buf.etag));
        }
    });
}

#[no_mangle]
pub unsafe extern "C" fn gamewars_engine_status_json(
    handle: *const GameWarsEngineHandle,
) -> *mut c_char {
    guard_ffi(ptr::null_mut(), || {
        let Some(engine) = get_engine(handle_to_id(handle)) else {
            return json_err("INVALID_OR_CLOSED_HANDLE");
        };
        json_ok(&engine.status_snapshot())
    })
}

#[no_mangle]
pub unsafe extern "C" fn gamewars_engine_set_bearer_token_json(
    handle: *const GameWarsEngineHandle,
    bearer_token: *const c_char,
    verify_remote: bool,
) -> *mut c_char {
    guard_ffi(ptr::null_mut(), || {
        let Some(engine) = get_engine(handle_to_id(handle)) else {
            return json_err("INVALID_OR_CLOSED_HANDLE");
        };
        let tok = opt_cstr(bearer_token).unwrap_or("");
        match engine.set_bearer_token(tok.to_string(), verify_remote) {
            Ok(principal) => json_ok(&serde_json::json!({ "principal": principal })),
            Err(e) => json_err(e),
        }
    })
}

#[no_mangle]
pub unsafe extern "C" fn gamewars_engine_pkce_start_json(
    handle: *const GameWarsEngineHandle,
    issuer: *const c_char,
    client_id: *const c_char,
    redirect_uri: *const c_char,
) -> *mut c_char {
    guard_ffi(ptr::null_mut(), || {
        let Some(engine) = get_engine(handle_to_id(handle)) else {
            return json_err("INVALID_OR_CLOSED_HANDLE");
        };
        let Some(cid) = opt_cstr(client_id) else {
            return json_err("MISSING_CLIENT_ID");
        };
        let Some(redir) = opt_cstr(redirect_uri) else {
            return json_err("MISSING_REDIRECT_URI");
        };
        let iss = opt_cstr(issuer).filter(|s| !s.is_empty());
        match engine.start_naccount_pkce(iss, cid, redir) {
            Ok(challenge) => json_ok(&challenge),
            Err(e) => json_err(e),
        }
    })
}

#[no_mangle]
pub unsafe extern "C" fn gamewars_engine_complete_oauth_json(
    handle: *const GameWarsEngineHandle,
    callback_url: *const c_char,
) -> *mut c_char {
    guard_ffi(ptr::null_mut(), || {
        let Some(engine) = get_engine(handle_to_id(handle)) else {
            return json_err("INVALID_OR_CLOSED_HANDLE");
        };
        let Some(cb) = opt_cstr(callback_url) else {
            return json_err("MISSING_CALLBACK_URL");
        };
        match engine.complete_oauth_callback(cb) {
            Ok(principal) => json_ok(&serde_json::json!({ "principal": principal })),
            Err(e) => json_err(e),
        }
    })
}

#[no_mangle]
pub unsafe extern "C" fn gamewars_engine_sync_feed_json(
    handle: *const GameWarsEngineHandle,
    orientation: *const c_char,
) -> *mut c_char {
    guard_ffi(ptr::null_mut(), || {
        let Some(engine) = get_engine(handle_to_id(handle)) else {
            return json_err("INVALID_OR_CLOSED_HANDLE");
        };
        let orient = opt_cstr(orientation).filter(|s| !s.is_empty());
        match engine.sync_remote_feed(orient) {
            Ok(snap) => json_ok(&snap),
            Err(e) => json_err(e),
        }
    })
}

#[no_mangle]
pub unsafe extern "C" fn gamewars_engine_import_sample_json(
    handle: *const GameWarsEngineHandle,
    sample_dir: *const c_char,
) -> *mut c_char {
    guard_ffi(ptr::null_mut(), || {
        let Some(engine) = get_engine(handle_to_id(handle)) else {
            return json_err("INVALID_OR_CLOSED_HANDLE");
        };
        let Some(dir) = opt_cstr(sample_dir) else {
            return json_err("MISSING_SAMPLE_DIR");
        };
        match engine.import_local_sample_dir(Path::new(dir)) {
            Ok(item) => json_ok(&item),
            Err(e) => json_err(e),
        }
    })
}

#[no_mangle]
pub unsafe extern "C" fn gamewars_engine_swipe_game_json(
    handle: *const GameWarsEngineHandle,
    delta: i32,
) -> *mut c_char {
    guard_ffi(ptr::null_mut(), || {
        let Some(engine) = get_engine(handle_to_id(handle)) else {
            return json_err("INVALID_OR_CLOSED_HANDLE");
        };
        json_ok(&engine.swipe_game(delta as isize))
    })
}

#[no_mangle]
pub unsafe extern "C" fn gamewars_engine_swipe_clip_json(
    handle: *const GameWarsEngineHandle,
    delta: i32,
) -> *mut c_char {
    guard_ffi(ptr::null_mut(), || {
        let Some(engine) = get_engine(handle_to_id(handle)) else {
            return json_err("INVALID_OR_CLOSED_HANDLE");
        };
        json_ok(&engine.swipe_clip(delta as isize))
    })
}

#[no_mangle]
pub unsafe extern "C" fn gamewars_engine_enter_play_json(
    handle: *const GameWarsEngineHandle,
    full_campaign: bool,
) -> *mut c_char {
    guard_ffi(ptr::null_mut(), || {
        let Some(engine) = get_engine(handle_to_id(handle)) else {
            return json_err("INVALID_OR_CLOSED_HANDLE");
        };
        json_ok(&engine.enter_play(full_campaign))
    })
}

#[no_mangle]
pub unsafe extern "C" fn gamewars_engine_mark_ready_json(
    handle: *const GameWarsEngineHandle,
) -> *mut c_char {
    guard_ffi(ptr::null_mut(), || {
        let Some(engine) = get_engine(handle_to_id(handle)) else {
            return json_err("INVALID_OR_CLOSED_HANDLE");
        };
        json_ok(&engine.mark_game_ready())
    })
}

#[no_mangle]
pub unsafe extern "C" fn gamewars_engine_mark_session_ready_json(
    handle: *const GameWarsEngineHandle,
    session_id: *const c_char,
) -> *mut c_char {
    guard_ffi(ptr::null_mut(), || {
        let Some(engine) = get_engine(handle_to_id(handle)) else {
            return json_err("INVALID_OR_CLOSED_HANDLE");
        };
        let sid = opt_cstr(session_id).filter(|s| !s.is_empty());
        json_ok(&engine.mark_session_ready(sid))
    })
}

#[no_mangle]
pub unsafe extern "C" fn gamewars_engine_exit_play_json(
    handle: *const GameWarsEngineHandle,
) -> *mut c_char {
    guard_ffi(ptr::null_mut(), || {
        let Some(engine) = get_engine(handle_to_id(handle)) else {
            return json_err("INVALID_OR_CLOSED_HANDLE");
        };
        json_ok(&engine.exit_play_to_feed())
    })
}

#[no_mangle]
pub unsafe extern "C" fn gamewars_engine_exit_play_session_json(
    handle: *const GameWarsEngineHandle,
    session_id: *const c_char,
) -> *mut c_char {
    guard_ffi(ptr::null_mut(), || {
        let Some(engine) = get_engine(handle_to_id(handle)) else {
            return json_err("INVALID_OR_CLOSED_HANDLE");
        };
        let sid = opt_cstr(session_id).filter(|s| !s.is_empty());
        json_ok(&engine.exit_play_session(sid))
    })
}

#[no_mangle]
pub unsafe extern "C" fn gamewars_engine_evict_publication_json(
    handle: *const GameWarsEngineHandle,
    publication_id: *const c_char,
) -> *mut c_char {
    guard_ffi(ptr::null_mut(), || {
        let Some(engine) = get_engine(handle_to_id(handle)) else {
            return json_err("INVALID_OR_CLOSED_HANDLE");
        };
        let Some(pub_id) = opt_cstr(publication_id) else {
            return json_err("MISSING_PUBLICATION_ID");
        };
        json_ok(&engine.evict_unlisted_publication(pub_id))
    })
}

#[no_mangle]
pub unsafe extern "C" fn gamewars_engine_save_slot_json(
    handle: *const GameWarsEngineHandle,
    game_id: *const c_char,
    slot: *const c_char,
    data_json: *const c_char,
) -> *mut c_char {
    guard_ffi(ptr::null_mut(), || {
        let Some(engine) = get_engine(handle_to_id(handle)) else {
            return json_err("INVALID_OR_CLOSED_HANDLE");
        };
        let (Some(gid), Some(sl), Some(raw)) =
            (opt_cstr(game_id), opt_cstr(slot), opt_cstr(data_json))
        else {
            return json_err("INVALID_ARGUMENTS");
        };
        let Ok(val) = serde_json::from_str::<serde_json::Value>(raw) else {
            return json_err("INVALID_JSON_PAYLOAD");
        };
        match engine.save_game_slot(gid, sl, val) {
            Ok(rec) => json_ok(&rec),
            Err(e) => json_err(e),
        }
    })
}

#[no_mangle]
pub unsafe extern "C" fn gamewars_engine_save_session_slot_json(
    handle: *const GameWarsEngineHandle,
    session_id: *const c_char,
    slot: *const c_char,
    data_json: *const c_char,
) -> *mut c_char {
    guard_ffi(ptr::null_mut(), || {
        let Some(engine) = get_engine(handle_to_id(handle)) else {
            return json_err("INVALID_OR_CLOSED_HANDLE");
        };
        let (Some(sid), Some(sl), Some(raw)) =
            (opt_cstr(session_id), opt_cstr(slot), opt_cstr(data_json))
        else {
            return json_err("INVALID_ARGUMENTS");
        };
        let Ok(val) = serde_json::from_str::<serde_json::Value>(raw) else {
            return json_err("INVALID_JSON_PAYLOAD");
        };
        match engine.save_session_slot(sid, sl, val) {
            Ok(rec) => json_ok(&rec),
            Err(e) => json_err(e),
        }
    })
}

#[no_mangle]
pub unsafe extern "C" fn gamewars_engine_load_slot_json(
    handle: *const GameWarsEngineHandle,
    game_id: *const c_char,
    slot: *const c_char,
) -> *mut c_char {
    guard_ffi(ptr::null_mut(), || {
        let Some(engine) = get_engine(handle_to_id(handle)) else {
            return json_err("INVALID_OR_CLOSED_HANDLE");
        };
        let (Some(gid), Some(sl)) = (opt_cstr(game_id), opt_cstr(slot)) else {
            return json_err("INVALID_ARGUMENTS");
        };
        match engine.load_game_slot(gid, sl) {
            Ok(rec) => json_ok(&rec),
            Err(e) => json_err(e),
        }
    })
}

#[no_mangle]
pub unsafe extern "C" fn gamewars_engine_load_session_slot_json(
    handle: *const GameWarsEngineHandle,
    session_id: *const c_char,
    slot: *const c_char,
) -> *mut c_char {
    guard_ffi(ptr::null_mut(), || {
        let Some(engine) = get_engine(handle_to_id(handle)) else {
            return json_err("INVALID_OR_CLOSED_HANDLE");
        };
        let (Some(sid), Some(sl)) = (opt_cstr(session_id), opt_cstr(slot)) else {
            return json_err("INVALID_ARGUMENTS");
        };
        match engine.load_session_slot(sid, sl) {
            Ok(rec) => json_ok(&rec),
            Err(e) => json_err(e),
        }
    })
}

#[no_mangle]
pub unsafe extern "C" fn gamewars_engine_load_session_slot_bootstrap_json(
    handle: *const GameWarsEngineHandle,
    session_id: *const c_char,
    slot: *const c_char,
) -> *mut c_char {
    guard_ffi(ptr::null_mut(), || {
        let Some(engine) = get_engine(handle_to_id(handle)) else {
            return json_err("INVALID_OR_CLOSED_HANDLE");
        };
        let (Some(sid), Some(sl)) = (opt_cstr(session_id), opt_cstr(slot)) else {
            return json_err("INVALID_ARGUMENTS");
        };
        match engine.load_session_slot_bootstrap(sid, sl) {
            Ok(rec) => json_ok(&rec),
            Err(e) => json_err(e),
        }
    })
}

#[no_mangle]
pub unsafe extern "C" fn gamewars_engine_prewarm_step(
    handle: *const GameWarsEngineHandle,
    max_files: u32,
) -> i32 {
    guard_ffi(-1, || {
        let Some(engine) = get_engine(handle_to_id(handle)) else {
            return -1;
        };
        let count = (max_files as usize).clamp(1, 32);
        engine.prewarm_parallel(count, 4) as i32
    })
}

#[no_mangle]
pub unsafe extern "C" fn gamewars_engine_delete_slot_json(
    handle: *const GameWarsEngineHandle,
    game_id: *const c_char,
    slot: *const c_char,
) -> *mut c_char {
    guard_ffi(ptr::null_mut(), || {
        let Some(engine) = get_engine(handle_to_id(handle)) else {
            return json_err("INVALID_OR_CLOSED_HANDLE");
        };
        let (Some(gid), Some(sl)) = (opt_cstr(game_id), opt_cstr(slot)) else {
            return json_err("INVALID_ARGUMENTS");
        };
        match engine.delete_game_slot(gid, sl) {
            Ok(deleted) => json_ok(&serde_json::json!({ "deleted": deleted })),
            Err(e) => json_err(e),
        }
    })
}

#[no_mangle]
pub unsafe extern "C" fn gamewars_engine_delete_session_slot_json(
    handle: *const GameWarsEngineHandle,
    session_id: *const c_char,
    slot: *const c_char,
) -> *mut c_char {
    guard_ffi(ptr::null_mut(), || {
        let Some(engine) = get_engine(handle_to_id(handle)) else {
            return json_err("INVALID_OR_CLOSED_HANDLE");
        };
        let (Some(sid), Some(sl)) = (opt_cstr(session_id), opt_cstr(slot)) else {
            return json_err("INVALID_ARGUMENTS");
        };
        match engine.delete_session_slot(sid, sl) {
            Ok(deleted) => json_ok(&serde_json::json!({ "deleted": deleted })),
            Err(e) => json_err(e),
        }
    })
}

#[no_mangle]
pub unsafe extern "C" fn gamewars_engine_list_session_saves_json(
    handle: *const GameWarsEngineHandle,
    session_id: *const c_char,
) -> *mut c_char {
    guard_ffi(ptr::null_mut(), || {
        let Some(engine) = get_engine(handle_to_id(handle)) else {
            return json_err("INVALID_OR_CLOSED_HANDLE");
        };
        let Some(sid) = opt_cstr(session_id) else {
            return json_err("INVALID_ARGUMENTS");
        };
        match engine.list_session_saves(sid) {
            Ok(items) => json_ok(&items),
            Err(e) => json_err(e),
        }
    })
}

#[no_mangle]
pub unsafe extern "C" fn gamewars_engine_social_json(
    handle: *const GameWarsEngineHandle,
    auth_generation: u64,
    command_json: *const c_char,
) -> *mut c_char {
    guard_ffi(ptr::null_mut(), || {
        let Some(engine) = get_engine(handle_to_id(handle)) else {
            return json_err("INVALID_OR_CLOSED_HANDLE");
        };
        let Some(raw) = opt_cstr(command_json).filter(|s| s.len() <= 8192) else {
            return json_err("INVALID_SOCIAL_COMMAND");
        };
        let Ok(cmd) = serde_json::from_str(raw) else {
            return json_err("INVALID_SOCIAL_COMMAND");
        };
        match engine.request_social(auth_generation, cmd) {
            Ok(res) => json_ok(&res),
            Err(e) => json_err(e),
        }
    })
}

#[no_mangle]
pub unsafe extern "C" fn gamewars_engine_jump_to_publication(
    handle: *const GameWarsEngineHandle,
    publication_id: *const c_char,
) -> bool {
    guard_ffi(false, || {
        let (Some(engine), Some(pub_id)) =
            (get_engine(handle_to_id(handle)), opt_cstr(publication_id))
        else {
            return false;
        };
        engine.jump_to_publication(pub_id)
    })
}

#[no_mangle]
pub unsafe extern "C" fn gamewars_engine_clear_cache(handle: *const GameWarsEngineHandle) -> i32 {
    guard_ffi(-1, || {
        let Some(engine) = get_engine(handle_to_id(handle)) else {
            return -1;
        };
        engine
            .clear_evictable_cache()
            .map(|c| c as i32)
            .unwrap_or(-1)
    })
}

#[no_mangle]
pub unsafe extern "C" fn gamewars_engine_vfs_resolve(
    handle: *const GameWarsEngineHandle,
    publication_id: *const c_char,
    rel_path: *const c_char,
    range_header: *const c_char,
) -> GameWarsVfsBuffer {
    gamewars_engine_vfs_resolve_ex(handle, publication_id, rel_path, range_header, false)
}

#[no_mangle]
pub unsafe extern "C" fn gamewars_engine_vfs_resolve_ex(
    handle: *const GameWarsEngineHandle,
    publication_id: *const c_char,
    rel_path: *const c_char,
    range_header: *const c_char,
    head_only: bool,
) -> GameWarsVfsBuffer {
    gamewars_engine_vfs_resolve_conditional(
        handle,
        publication_id,
        rel_path,
        range_header,
        head_only,
        ptr::null(),
    )
}

#[no_mangle]
pub unsafe extern "C" fn gamewars_engine_vfs_resolve_conditional(
    handle: *const GameWarsEngineHandle,
    publication_id: *const c_char,
    rel_path: *const c_char,
    range_header: *const c_char,
    head_only: bool,
    if_none_match: *const c_char,
) -> GameWarsVfsBuffer {
    guard_ffi(
        GameWarsVfsBuffer {
            status: 500,
            data_ptr: ptr::null_mut(),
            data_len: 0,
            _opaque_cap: 0,
            total_size: 0,
            content_type: ptr::null_mut(),
            content_range: ptr::null_mut(),
            etag: ptr::null_mut(),
            from_disk_cache: false,
        },
        || {
            let Some(engine) = get_engine(handle_to_id(handle)) else {
                return GameWarsVfsBuffer::status_only(503, 0, None);
            };
            let (Some(pub_id), Some(path)) = (opt_cstr(publication_id), opt_cstr(rel_path)) else {
                return GameWarsVfsBuffer::status_only(400, 0, None);
            };
            let range = opt_cstr(range_header).filter(|s| !s.is_empty());
            let inm = opt_cstr(if_none_match).filter(|s| !s.is_empty());
            match engine.vfs_resolve_conditional(pub_id, path, range, head_only, inm) {
                Ok(res) => {
                    let mut body = res.body;
                    let (data_ptr, data_len, cap) = if body.capacity() == 0 {
                        (ptr::null_mut(), 0, 0)
                    } else {
                        let ptr = body.as_mut_ptr();
                        let len = body.len();
                        let c = body.capacity();
                        std::mem::forget(body);
                        track_vfs_ptr(ptr as usize);
                        (ptr, len, c)
                    };
                    GameWarsVfsBuffer {
                        status: res.status,
                        data_ptr,
                        data_len,
                        _opaque_cap: cap,
                        total_size: res.total_size,
                        content_type: into_c_string(res.content_type),
                        content_range: res
                            .content_range
                            .map(into_c_string)
                            .unwrap_or(ptr::null_mut()),
                        etag: into_c_string(res.etag),
                        from_disk_cache: res.from_disk_cache,
                    }
                }
                Err(EngineError::RangeNotSatisfiable { total_size }) => {
                    GameWarsVfsBuffer::status_only(
                        416,
                        total_size,
                        Some(format!("bytes */{total_size}")),
                    )
                }
                Err(EngineError::PublicationRevoked(_)) => {
                    GameWarsVfsBuffer::status_only(410, 0, None)
                }
                Err(EngineError::NotFound(_)) => GameWarsVfsBuffer::status_only(404, 0, None),
                Err(EngineError::InvalidInput(_)) => GameWarsVfsBuffer::status_only(400, 0, None),
                Err(_) => GameWarsVfsBuffer::status_only(502, 0, None),
            }
        },
    )
}
