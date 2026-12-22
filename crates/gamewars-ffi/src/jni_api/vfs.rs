use super::{guard_ffi, jstr, lookup_engine};
use gamewars_core::engine::{EngineError, VfsResponse};
use jni::objects::{JByteArray, JClass, JString};
use jni::sys::{jboolean, jbyte, jint, jlong};
use jni::JNIEnv;

fn error_response(status: u16, total_size: u64) -> VfsResponse {
    VfsResponse {
        status,
        content_type: "application/json".into(),
        content_range: (status == 416).then(|| format!("bytes */{total_size}")),
        etag: "\"\"".into(),
        total_size,
        from_disk_cache: false,
        body: Vec::new(),
    }
}

fn map_error(error: EngineError) -> VfsResponse {
    match error {
        EngineError::RangeNotSatisfiable { total_size } => error_response(416, total_size),
        EngineError::PublicationRevoked(_) => error_response(410, 0),
        EngineError::NotFound(_) => error_response(404, 0),
        EngineError::InvalidInput(_) => error_response(400, 0),
        _ => error_response(502, 0),
    }
}

fn signed(bytes: &[u8]) -> &[jbyte] {
    // SAFETY: jbyte 即 i8，与 u8 大小、对齐和有效位模式相同；只读借用不超过原切片生命周期。
    unsafe { std::slice::from_raw_parts(bytes.as_ptr().cast(), bytes.len()) }
}

// 只拼装帧头；正文直接写到 JVM 数组，避免在 Rust 堆再分配一个整帧。
fn frame<'a>(env: &JNIEnv<'a>, response: &VfsResponse) -> Option<JByteArray<'a>> {
    if env.exception_check().ok()? {
        return None;
    }
    let mut prefix = Vec::with_capacity(160);
    prefix.resize(6, 0);
    serde_json::to_writer(&mut prefix, response).ok()?;
    let offset = jint::try_from(prefix.len()).ok()?;
    let size = offset.checked_add(jint::try_from(response.body.len()).ok()?)?;
    prefix[..2].copy_from_slice(&response.status.to_be_bytes());
    prefix[2..6].copy_from_slice(&(offset - 6).to_be_bytes());
    let array = env.new_byte_array(size).ok()?;
    env.set_byte_array_region(&array, 0, signed(&prefix)).ok()?;
    if !response.body.is_empty() {
        env.set_byte_array_region(&array, offset, signed(&response.body))
            .ok()?;
    }
    Some(array)
}

#[no_mangle]
pub extern "system" fn Java_com_yamiyu_gamewars_core_GameWarsCoreJni_nativeVfsResolveFramed<'a>(
    mut env: JNIEnv<'a>,
    _class: JClass<'a>,
    handle: jlong,
    publication_id: JString<'a>,
    rel_path: JString<'a>,
    range_header: JString<'a>,
    head_only: jboolean,
) -> JByteArray<'a> {
    guard_ffi(JByteArray::default(), || {
        let response = match (
            lookup_engine(handle),
            jstr(&mut env, &publication_id),
            jstr(&mut env, &rel_path),
            jstr(&mut env, &range_header),
        ) {
            (None, ..) => error_response(503, 0),
            (Some(engine), Some(id), Some(path), Some(range)) => {
                let range_opt = (!range.trim().is_empty()).then_some(range.as_str());
                engine
                    .vfs_resolve_request(&id, &path, range_opt, head_only != 0)
                    .unwrap_or_else(map_error)
            }
            _ => error_response(400, 0),
        };
        frame(&env, &response).unwrap_or_default()
    })
}

/// 单次返回完整响应头（200/206/304 与归一化 Content-Range）及上限 256 KiB 的首窗正文，消除显式 Range 的双重 JNI 探测。
#[no_mangle]
pub extern "system" fn Java_com_yamiyu_gamewars_core_GameWarsCoreJni_nativeVfsOpenFirstWindow<
    'a,
>(
    mut env: JNIEnv<'a>,
    _class: JClass<'a>,
    handle: jlong,
    publication_id: JString<'a>,
    rel_path: JString<'a>,
    range_header: JString<'a>,
) -> JByteArray<'a> {
    guard_ffi(JByteArray::default(), || {
        let response = match (
            lookup_engine(handle),
            jstr(&mut env, &publication_id),
            jstr(&mut env, &rel_path),
            jstr(&mut env, &range_header),
        ) {
            (None, ..) => error_response(503, 0),
            (Some(engine), Some(id), Some(path), Some(range)) => {
                let range_opt = (!range.trim().is_empty()).then_some(range.as_str());
                engine
                    .vfs_resolve_first_window(&id, &path, range_opt)
                    .unwrap_or_else(map_error)
            }
            _ => error_response(400, 0),
        };
        frame(&env, &response).unwrap_or_default()
    })
}

/// 带 `If-None-Match` 条件协商的首窗读取：命中 304 时零磁盘载荷读取、零拷贝直接返回。
#[no_mangle]
pub extern "system" fn Java_com_yamiyu_gamewars_core_GameWarsCoreJni_nativeVfsOpenFirstWindowConditional<
    'a,
>(
    mut env: JNIEnv<'a>,
    _class: JClass<'a>,
    handle: jlong,
    publication_id: JString<'a>,
    rel_path: JString<'a>,
    range_header: JString<'a>,
    if_none_match: JString<'a>,
) -> JByteArray<'a> {
    guard_ffi(JByteArray::default(), || {
        let response = match (
            lookup_engine(handle),
            jstr(&mut env, &publication_id),
            jstr(&mut env, &rel_path),
            jstr(&mut env, &range_header),
            jstr(&mut env, &if_none_match),
        ) {
            (None, ..) => error_response(503, 0),
            (Some(engine), Some(id), Some(path), Some(range), Some(inm)) => {
                let range_opt = (!range.trim().is_empty()).then_some(range.as_str());
                let inm_opt = (!inm.trim().is_empty()).then_some(inm.as_str());
                engine
                    .vfs_resolve_first_window_conditional(&id, &path, range_opt, inm_opt)
                    .unwrap_or_else(map_error)
            }
            _ => error_response(400, 0),
        };
        frame(&env, &response).unwrap_or_default()
    })
}

/// 续读只覆盖首窗数组的前 length 字节。长度、资源身份或 Range 变化均不得交付。
#[no_mangle]
pub extern "system" fn Java_com_yamiyu_gamewars_core_GameWarsCoreJni_nativeVfsReadWindow(
    mut env: JNIEnv,
    _class: JClass,
    handle: jlong,
    publication_id: JString,
    rel_path: JString,
    etag: JString,
    total: jlong,
    start: jlong,
    length: jint,
    destination: JByteArray,
) -> jint {
    guard_ffi(502, || {
        let Some(engine) = lookup_engine(handle) else {
            return 503;
        };
        let (Some(id), Some(path), Some(tag)) = (
            jstr(&mut env, &publication_id),
            jstr(&mut env, &rel_path),
            jstr(&mut env, &etag),
        ) else {
            return 400;
        };
        if !(1..=256 * 1024).contains(&length)
            || start < 0
            || total <= start
            || total - start < i64::from(length)
            || env
                .get_array_length(&destination)
                .map_or(true, |capacity| length > capacity)
        {
            return 400;
        }
        let end = start + i64::from(length) - 1;
        let range = format!("bytes={start}-{end}");
        let res = match engine.vfs_resolve(&id, &path, Some(&range)) {
            Ok(res) => res,
            Err(error) => return map_error(error).status.into(),
        };
        if res.status != 206
            || res.etag != tag
            || res.total_size != total as u64
            || res.body.len() != length as usize
            || res.content_range.as_deref() != Some(&format!("bytes {start}-{end}/{total}"))
        {
            return 412;
        }
        match env.set_byte_array_region(&destination, 0, signed(&res.body)) {
            Ok(()) => 206,
            Err(_) => 502,
        }
    })
}
