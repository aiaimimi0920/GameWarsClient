#ifndef GAMEWARS_CORE_H
#define GAMEWARS_CORE_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/**
 * 不透明代际引擎句柄（内部以 64 位单调代际注册表管理 `Arc<GameWarsEngine>`，
 * 支持销毁与后台 VFS/JNI 线程安全并发交叠，无 Use-After-Free 风险，禁止二次释放）。
 */
typedef struct GameWarsEngineHandle GameWarsEngineHandle;

/**
 * Rust 单次移交所有权的只读 VFS 响应缓冲区：
 * 调用方在读取 `data_ptr[0..data_len]` 及各 NUL 结尾 UTF-8 字符串后，
 * 必须且仅可原样调用一次 `gamewars_vfs_buffer_free(buf)`，严禁篡改内部指针或长度字段。
 */
typedef struct GameWarsVfsBuffer {
    uint16_t status;
    uint8_t* data_ptr;
    size_t data_len;
    size_t _opaque_cap;
    uint64_t total_size;
    char* content_type;
    char* content_range;
    char* etag;
    bool from_disk_cache;
} GameWarsVfsBuffer;

GameWarsEngineHandle* gamewars_engine_new(
    const char* data_dir,
    uint64_t quota_bytes,
    const char* platform,
    const char* api_origin
);

void gamewars_engine_free(GameWarsEngineHandle* handle);
void gamewars_string_free(char* ptr);
void gamewars_vfs_buffer_free(GameWarsVfsBuffer buf);
void gamewars_vfs_data_free(uint8_t* data_ptr, size_t data_len, size_t opaque_cap);

char* gamewars_engine_status_json(const GameWarsEngineHandle* handle);
char* gamewars_engine_set_bearer_token_json(
    const GameWarsEngineHandle* handle,
    const char* bearer_token,
    bool verify_remote
);
char* gamewars_engine_pkce_start_json(
    const GameWarsEngineHandle* handle,
    const char* issuer,
    const char* client_id,
    const char* redirect_uri
);
char* gamewars_engine_complete_oauth_json(
    const GameWarsEngineHandle* handle,
    const char* callback_url
);
char* gamewars_engine_sync_feed_json(const GameWarsEngineHandle* handle, const char* orientation);
char* gamewars_engine_import_sample_json(const GameWarsEngineHandle* handle, const char* sample_dir);
char* gamewars_engine_swipe_game_json(const GameWarsEngineHandle* handle, int32_t delta);
char* gamewars_engine_swipe_clip_json(const GameWarsEngineHandle* handle, int32_t delta);
char* gamewars_engine_enter_play_json(const GameWarsEngineHandle* handle, bool full_campaign);
char* gamewars_engine_mark_ready_json(const GameWarsEngineHandle* handle);
char* gamewars_engine_mark_session_ready_json(
    const GameWarsEngineHandle* handle,
    const char* session_id
);
char* gamewars_engine_exit_play_json(const GameWarsEngineHandle* handle);
char* gamewars_engine_exit_play_session_json(
    const GameWarsEngineHandle* handle,
    const char* session_id
);
char* gamewars_engine_evict_publication_json(
    const GameWarsEngineHandle* handle,
    const char* publication_id
);
char* gamewars_engine_save_slot_json(
    const GameWarsEngineHandle* handle,
    const char* game_id,
    const char* slot,
    const char* data_json
);
char* gamewars_engine_save_session_slot_json(
    const GameWarsEngineHandle* handle,
    const char* session_id,
    const char* slot,
    const char* data_json
);
char* gamewars_engine_load_slot_json(
    const GameWarsEngineHandle* handle,
    const char* game_id,
    const char* slot
);
char* gamewars_engine_load_session_slot_json(
    const GameWarsEngineHandle* handle,
    const char* session_id,
    const char* slot
);
char* gamewars_engine_load_session_slot_bootstrap_json(
    const GameWarsEngineHandle* handle,
    const char* session_id,
    const char* slot
);
int32_t gamewars_engine_prewarm_step(
    const GameWarsEngineHandle* handle,
    uint32_t max_files
);
char* gamewars_engine_delete_slot_json(
    const GameWarsEngineHandle* handle,
    const char* game_id,
    const char* slot
);
char* gamewars_engine_delete_session_slot_json(
    const GameWarsEngineHandle* handle,
    const char* session_id,
    const char* slot
);
char* gamewars_engine_list_session_saves_json(
    const GameWarsEngineHandle* handle,
    const char* session_id
);
char* gamewars_engine_social_json(
    const GameWarsEngineHandle* handle,
    uint64_t auth_generation,
    const char* command_json
);
bool gamewars_engine_jump_to_publication(
    const GameWarsEngineHandle* handle,
    const char* publication_id
);
int32_t gamewars_engine_clear_cache(const GameWarsEngineHandle* handle);

GameWarsVfsBuffer gamewars_engine_vfs_resolve(
    const GameWarsEngineHandle* handle,
    const char* publication_id,
    const char* rel_path,
    const char* range_header
);

GameWarsVfsBuffer gamewars_engine_vfs_resolve_ex(
    const GameWarsEngineHandle* handle,
    const char* publication_id,
    const char* rel_path,
    const char* range_header,
    bool head_only
);

GameWarsVfsBuffer gamewars_engine_vfs_resolve_conditional(
    const GameWarsEngineHandle* handle,
    const char* publication_id,
    const char* rel_path,
    const char* range_header,
    bool head_only,
    const char* if_none_match
);

#ifdef __cplusplus
}
#endif

#endif /* GAMEWARS_CORE_H */
