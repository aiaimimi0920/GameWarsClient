//! 原生状态快照和信息流控制接口。
use super::{
    guard_ffi, jboolean, jint, jlong, jout_err, jout_ok, jstr, lookup_engine, JClass, JNIEnv,
    JString, Path,
};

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
        if env.exception_check().unwrap_or(true) {
            return JString::default();
        }
        env.new_string(crate::status_payload(&engine))
            .unwrap_or_default()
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
