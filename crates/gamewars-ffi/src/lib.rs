pub mod c_api;
pub mod jni_api;
pub mod registry;

// C 和 JNI 共用与 FfiOk 相同的信封；result 始终来自引擎的类型化 JSON 编码。
fn status_payload(engine: &gamewars_core::engine::GameWarsEngine) -> String {
    match engine.ipc_status_json() {
        Ok(status) => format!(r#"{{"ok":true,"result":{status}}}"#),
        Err(_) => r#"{"ok":false,"error":"SERIALIZE_FAILED"}"#.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::c_api::{
        gamewars_engine_delete_session_slot_json, gamewars_engine_delete_slot_json,
        gamewars_engine_enter_play_json, gamewars_engine_exit_play_session_json,
        gamewars_engine_free, gamewars_engine_import_sample_json,
        gamewars_engine_jump_to_publication, gamewars_engine_list_session_saves_json,
        gamewars_engine_load_session_slot_bootstrap_json, gamewars_engine_load_session_slot_json,
        gamewars_engine_new, gamewars_engine_prewarm_step, gamewars_engine_save_session_slot_json,
        gamewars_engine_save_slot_json, gamewars_engine_set_bearer_token_json,
        gamewars_engine_status_json, gamewars_engine_vfs_resolve,
        gamewars_engine_vfs_resolve_conditional, gamewars_engine_vfs_resolve_ex,
        gamewars_string_free, gamewars_vfs_buffer_free, gamewars_vfs_data_free,
    };
    use std::ffi::{CStr, CString};
    use std::path::Path;
    use std::ptr;
    use std::sync::Barrier;
    use std::thread;
    use tempfile::tempdir;

    #[test]
    fn c_abi_generational_registry_survives_concurrent_free_without_uaf_and_serves_416() {
        let tmp = tempdir().unwrap();
        let dir_c = CString::new(tmp.path().to_string_lossy().to_string()).unwrap();
        let plat_c = CString::new("ipados").unwrap();

        unsafe {
            let handle = gamewars_engine_new(
                dir_c.as_ptr(),
                4 * 1024 * 1024 * 1024,
                plat_c.as_ptr(),
                ptr::null(),
            );
            assert!(!handle.is_null());

            let sample_dir = Path::new(env!("CARGO_MANIFEST_DIR"))
                .parent()
                .unwrap()
                .parent()
                .unwrap()
                .join("samples")
                .join("neon-drift-circuit");
            let sample_c = CString::new(sample_dir.to_string_lossy().to_string()).unwrap();
            let imported_ptr = gamewars_engine_import_sample_json(handle, sample_c.as_ptr());
            let imported: serde_json::Value =
                serde_json::from_str(CStr::from_ptr(imported_ptr).to_str().unwrap()).unwrap();
            assert_eq!(imported["ok"], true);
            gamewars_string_free(imported_ptr);

            let play_ptr = gamewars_engine_enter_play_json(handle, false);
            let play_val: serde_json::Value =
                serde_json::from_str(CStr::from_ptr(play_ptr).to_str().unwrap()).unwrap();
            assert_eq!(play_val["result"]["stage"]["type"], "playing");
            let sid_str = play_val["result"]["activeTicket"]["sessionId"]
                .as_str()
                .unwrap()
                .to_string();
            assert!(!play_val["result"]["activeTicket"]["bootToken"]
                .as_str()
                .unwrap()
                .is_empty());
            gamewars_string_free(play_ptr);

            let status_ptr = gamewars_engine_status_json(handle);
            let status: serde_json::Value =
                serde_json::from_slice(CStr::from_ptr(status_ptr).to_bytes()).unwrap();
            gamewars_string_free(status_ptr);
            assert_eq!(status["ok"], true);
            assert_eq!(
                status["result"]["catalog"][0]["publicationId"],
                "local-neon-drift-circuit"
            );
            assert_eq!(status["result"]["feed"], play_val["result"]);

            let pub_c = CString::new("local-neon-drift-circuit").unwrap();
            let path_c = CString::new("index.html").unwrap();
            let vfs_buf =
                gamewars_engine_vfs_resolve(handle, pub_c.as_ptr(), path_c.as_ptr(), ptr::null());
            assert_eq!(vfs_buf.status, 200);
            assert!(vfs_buf.from_disk_cache);
            let etag_c = CString::new(CStr::from_ptr(vfs_buf.etag).to_str().unwrap()).unwrap();
            let slice = std::slice::from_raw_parts(vfs_buf.data_ptr, vfs_buf.data_len);
            assert!(std::str::from_utf8(slice).unwrap().contains("夜港疾风"));
            let full_len = vfs_buf.data_len;
            gamewars_vfs_buffer_free(vfs_buf);

            // 验证单次条件协商：匹配 ETag 零载荷返回 304，过期 ETag 单次返回完整 200
            let hit_304 = gamewars_engine_vfs_resolve_conditional(
                handle,
                pub_c.as_ptr(),
                path_c.as_ptr(),
                ptr::null(),
                false,
                etag_c.as_ptr(),
            );
            assert_eq!(hit_304.status, 304);
            assert_eq!(hit_304.data_len, 0);
            gamewars_vfs_buffer_free(hit_304);

            let stale_tag = CString::new("\"stale\"").unwrap();
            let miss_200 = gamewars_engine_vfs_resolve_conditional(
                handle,
                pub_c.as_ptr(),
                path_c.as_ptr(),
                ptr::null(),
                false,
                stale_tag.as_ptr(),
            );
            assert_eq!(miss_200.status, 200);
            assert_eq!(miss_200.data_len, full_len);
            gamewars_vfs_buffer_free(miss_200);

            // 验证越界 Range 精确返回 416 + bytes */N
            let bad_range = CString::new("bytes=99999999-").unwrap();
            let r416 = gamewars_engine_vfs_resolve_ex(
                handle,
                pub_c.as_ptr(),
                path_c.as_ptr(),
                bad_range.as_ptr(),
                false,
            );
            assert_eq!(r416.status, 416);
            assert!(CStr::from_ptr(r416.content_range)
                .to_str()
                .unwrap()
                .starts_with("bytes */"));
            gamewars_vfs_buffer_free(r416);

            let gid_c = CString::new("game-neon-drift-circuit").unwrap();
            let sid_c = CString::new(sid_str).unwrap();
            let slot_c = CString::new("best-run").unwrap();
            let payload_c = CString::new("{\"bestScore\":31200}").unwrap();
            let save_sess_ptr = gamewars_engine_save_session_slot_json(
                handle,
                sid_c.as_ptr(),
                slot_c.as_ptr(),
                payload_c.as_ptr(),
            );
            let save_sess_val: serde_json::Value =
                serde_json::from_str(CStr::from_ptr(save_sess_ptr).to_str().unwrap()).unwrap();
            assert_eq!(save_sess_val["ok"], true);
            assert_eq!(save_sess_val["result"]["revision"], 1);
            gamewars_string_free(save_sess_ptr);

            let load_sess_ptr =
                gamewars_engine_load_session_slot_json(handle, sid_c.as_ptr(), slot_c.as_ptr());
            let load_sess_val: serde_json::Value =
                serde_json::from_str(CStr::from_ptr(load_sess_ptr).to_str().unwrap()).unwrap();
            assert_eq!(load_sess_val["ok"], true);
            assert_eq!(load_sess_val["result"]["data"]["bestScore"], 31200);
            gamewars_string_free(load_sess_ptr);

            let list_sess_ptr = gamewars_engine_list_session_saves_json(handle, sid_c.as_ptr());
            let list_sess_val: serde_json::Value =
                serde_json::from_str(CStr::from_ptr(list_sess_ptr).to_str().unwrap()).unwrap();
            assert_eq!(list_sess_val["ok"], true);
            assert_eq!(list_sess_val["result"].as_array().unwrap().len(), 1);
            assert_eq!(list_sess_val["result"][0]["slot"], "best-run");
            gamewars_string_free(list_sess_ptr);

            let del_sess_ptr =
                gamewars_engine_delete_session_slot_json(handle, sid_c.as_ptr(), slot_c.as_ptr());
            let del_sess_val: serde_json::Value =
                serde_json::from_str(CStr::from_ptr(del_sess_ptr).to_str().unwrap()).unwrap();
            assert_eq!(del_sess_val["ok"], true);
            assert_eq!(del_sess_val["result"]["deleted"], true);
            gamewars_string_free(del_sess_ptr);

            // 身份切换后，原 C-ABI sessionId 立即失效，绝不允许跨账户写新仓或读旧仓
            let new_tok = CString::new("local-user-b").unwrap();
            let auth_ptr = gamewars_engine_set_bearer_token_json(handle, new_tok.as_ptr(), false);
            gamewars_string_free(auth_ptr);

            let stale_save_ptr = gamewars_engine_save_session_slot_json(
                handle,
                sid_c.as_ptr(),
                slot_c.as_ptr(),
                payload_c.as_ptr(),
            );
            let stale_save_val: serde_json::Value =
                serde_json::from_str(CStr::from_ptr(stale_save_ptr).to_str().unwrap()).unwrap();
            assert_eq!(stale_save_val["ok"], false);
            gamewars_string_free(stale_save_ptr);

            let exit_sess_ptr = gamewars_engine_exit_play_session_json(handle, sid_c.as_ptr());
            gamewars_string_free(exit_sess_ptr);

            let save_ptr = gamewars_engine_save_slot_json(
                handle,
                gid_c.as_ptr(),
                slot_c.as_ptr(),
                payload_c.as_ptr(),
            );
            let save_val: serde_json::Value =
                serde_json::from_str(CStr::from_ptr(save_ptr).to_str().unwrap()).unwrap();
            assert_eq!(save_val["result"]["localGeneration"], 1);
            assert_eq!(save_val["result"]["syncState"], "pendingCloud");
            gamewars_string_free(save_ptr);

            assert!(gamewars_engine_jump_to_publication(handle, pub_c.as_ptr()));
            let guest_tok = CString::new("").unwrap();
            let guest_ptr =
                gamewars_engine_set_bearer_token_json(handle, guest_tok.as_ptr(), false);
            gamewars_string_free(guest_ptr);
            let gsave_ptr = gamewars_engine_save_slot_json(
                handle,
                gid_c.as_ptr(),
                slot_c.as_ptr(),
                payload_c.as_ptr(),
            );
            gamewars_string_free(gsave_ptr);
            let gdel_ptr =
                gamewars_engine_delete_slot_json(handle, gid_c.as_ptr(), slot_c.as_ptr());
            let gdel_val: serde_json::Value =
                serde_json::from_str(CStr::from_ptr(gdel_ptr).to_str().unwrap()).unwrap();
            assert_eq!(gdel_val["ok"], true);
            assert_eq!(gdel_val["result"]["deleted"], true);
            gamewars_string_free(gdel_ptr);

            // 验证新增 C-ABI 符号：独立零拷贝 data 释放、本地优先首帧读档与多线程预热
            assert!(gamewars_engine_prewarm_step(handle, 8) >= 0);
            let boot_enter = gamewars_engine_enter_play_json(handle, false);
            let boot_val: serde_json::Value =
                serde_json::from_str(CStr::from_ptr(boot_enter).to_str().unwrap()).unwrap();
            let boot_sid = CString::new(
                boot_val["result"]["activeTicket"]["sessionId"]
                    .as_str()
                    .unwrap(),
            )
            .unwrap();
            gamewars_string_free(boot_enter);
            let boot_load_ptr = gamewars_engine_load_session_slot_bootstrap_json(
                handle,
                boot_sid.as_ptr(),
                slot_c.as_ptr(),
            );
            let boot_load_val: serde_json::Value =
                serde_json::from_str(CStr::from_ptr(boot_load_ptr).to_str().unwrap()).unwrap();
            assert_eq!(boot_load_val["ok"], true);
            gamewars_string_free(boot_load_ptr);
            let boot_exit = gamewars_engine_exit_play_session_json(handle, boot_sid.as_ptr());
            gamewars_string_free(boot_exit);
            let mut zc_buf = gamewars_engine_vfs_resolve_conditional(
                handle,
                pub_c.as_ptr(),
                CString::new("index.html").unwrap().as_ptr(),
                ptr::null(),
                false,
                ptr::null(),
            );
            assert_eq!(zc_buf.status, 200);
            assert!(!zc_buf.data_ptr.is_null() && zc_buf.data_len > 0);
            let owned_ptr = zc_buf.data_ptr;
            let owned_len = zc_buf.data_len;
            let owned_cap = zc_buf._opaque_cap;
            zc_buf.data_ptr = ptr::null_mut();
            zc_buf.data_len = 0;
            zc_buf._opaque_cap = 0;
            gamewars_vfs_buffer_free(zc_buf);
            gamewars_vfs_data_free(owned_ptr, owned_len, owned_cap);
            // 二次释放同样幂等安全
            gamewars_vfs_data_free(owned_ptr, owned_len, owned_cap);

            // 并发压测：8 条后台 VFS 线程与主线程 gamewars_engine_free 同步交叠，验证零 UAF 且关闭后平稳返回 503
            let handle_id = handle as usize;
            let barrier = std::sync::Arc::new(Barrier::new(9));
            let mut workers = Vec::new();
            for _ in 0..8 {
                let b = barrier.clone();
                workers.push(thread::spawn(move || {
                    let pub_w = CString::new("local-neon-drift-circuit").unwrap();
                    let path_w = CString::new("index.html").unwrap();
                    b.wait();
                    for _ in 0..32 {
                        let buf = gamewars_engine_vfs_resolve(
                            handle_id as *const _,
                            pub_w.as_ptr(),
                            path_w.as_ptr(),
                            ptr::null(),
                        );
                        assert!(buf.status == 200 || buf.status == 503);
                        gamewars_vfs_buffer_free(buf);
                    }
                }));
            }
            barrier.wait();
            gamewars_engine_free(handle);
            // 二次释放同样安全无害
            gamewars_engine_free(handle);
            for w in workers {
                w.join().unwrap();
            }

            let closed_status = gamewars_engine_status_json(handle);
            let closed_val: serde_json::Value =
                serde_json::from_str(CStr::from_ptr(closed_status).to_str().unwrap()).unwrap();
            assert_eq!(closed_val["ok"], false);
            gamewars_string_free(closed_status);
        }
    }
}
