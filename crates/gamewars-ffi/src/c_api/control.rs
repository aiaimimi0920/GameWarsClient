//! 原生状态快照和信息流控制接口。
use super::{
    c_char, get_engine, guard_ffi, handle_to_id, json_err, json_ok, opt_cstr, ptr,
    GameWarsEngineHandle, Path,
};

#[no_mangle]
pub unsafe extern "C" fn gamewars_engine_status_json(
    handle: *const GameWarsEngineHandle,
) -> *mut c_char {
    guard_ffi(ptr::null_mut(), || {
        let Some(engine) = get_engine(handle_to_id(handle)) else {
            return json_err("INVALID_OR_CLOSED_HANDLE");
        };
        super::into_c_string(crate::status_payload(&engine))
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
