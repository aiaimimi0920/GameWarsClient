import CGameWarsCore
import Foundation
import UIKit

/// 桥接 Rust `gamewars-core` 代际安全 C-ABI 的控制器（内部以代际注册表管理 `Arc<GameWarsEngine>`，支持并发 VFS 读取与安全释放）。
public final class GameWarsCoreSession: @unchecked Sendable {
    private let handle: OpaquePointer
    public static let mobileDefaultQuotaBytes: UInt64 = 4 * 1024 * 1024 * 1024

    public init(apiOrigin: String = "https://gamewars.aiaimimi.com") {
        let baseDir = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
            .appendingPathComponent("GameWarsCoreStorage", isDirectory: true)
        try? FileManager.default.createDirectory(at: baseDir, withIntermediateDirectories: true)

        let platform = UIDevice.current.userInterfaceIdiom == .pad ? "ipados" : "ios"
        let ptr = baseDir.path.withCString { dirPtr in
            platform.withCString { platPtr in
                apiOrigin.withCString { originPtr in
                    gamewars_engine_new(dirPtr, Self.mobileDefaultQuotaBytes, platPtr, originPtr)
                }
            }
        }
        guard let valid = ptr else {
            fatalError("Failed to initialize GameWarsEngineHandle")
        }
        self.handle = valid
    }

    deinit {
        gamewars_engine_free(handle)
    }

    private func decodeCall<T: Decodable>(_ rawPtr: UnsafeMutablePointer<CChar>?) throws -> T {
        guard let ptr = rawPtr else {
            throw NSError(domain: "GameWarsCore", code: -1, userInfo: [NSLocalizedDescriptionKey: "NULL_FFI_RESPONSE"])
        }
        defer { gamewars_string_free(ptr) }
        let json = String(cString: ptr)
        let env = try JSONDecoder().decode(FfiEnvelope<T>.self, from: Data(json.utf8))
        if let result = env.result, env.ok {
            return result
        }
        throw NSError(
            domain: "GameWarsCore",
            code: -2,
            userInfo: [NSLocalizedDescriptionKey: env.error ?? "UNKNOWN_FFI_ERROR"]
        )
    }

    public func status() throws -> GameWarsEngineStatus {
        try decodeCall(gamewars_engine_status_json(handle))
    }

    public func syncFeed(orientation: String? = nil) throws -> GameWarsFeedSnapshot {
        let orient = orientation ?? ""
        return try orient.withCString { ptr in
            try decodeCall(gamewars_engine_sync_feed_json(handle, ptr))
        }
    }

    public func swipeGame(delta: Int32) throws -> GameWarsFeedSnapshot {
        try decodeCall(gamewars_engine_swipe_game_json(handle, delta))
    }

    public func swipeClip(delta: Int32) throws -> GameWarsFeedSnapshot {
        try decodeCall(gamewars_engine_swipe_clip_json(handle, delta))
    }

    public func enterPlay(fullCampaign: Bool) throws -> GameWarsFeedSnapshot {
        try decodeCall(gamewars_engine_enter_play_json(handle, fullCampaign))
    }

    public func markSessionReady(sessionId: String) throws -> GameWarsFeedSnapshot {
        try sessionId.withCString { sidPtr in
            try decodeCall(gamewars_engine_mark_session_ready_json(handle, sidPtr))
        }
    }

    public func exitPlay() throws -> GameWarsFeedSnapshot {
        try decodeCall(gamewars_engine_exit_play_json(handle))
    }

    public func exitPlaySession(sessionId: String) throws -> GameWarsFeedSnapshot {
        try sessionId.withCString { sidPtr in
            try decodeCall(gamewars_engine_exit_play_session_json(handle, sidPtr))
        }
    }

    public func evictPublication(_ publicationId: String) throws -> GameWarsFeedSnapshot {
        try publicationId.withCString { pubPtr in
            try decodeCall(gamewars_engine_evict_publication_json(handle, pubPtr))
        }
    }

    public func clearEvictableCache() -> Int {
        Int(gamewars_engine_clear_cache(handle))
    }

    public func startPkce(
        issuer: String = "https://auth.aiaimimi.com",
        clientId: String = "2E8a75FA90E6FDF52A56A62A6899F31e3311252fA57De7c05F861E7802EC2aCB",
        redirectUri: String = "gamewars://oauth/callback"
    ) throws -> GameWarsPkceChallenge {
        try issuer.withCString { issPtr in
            try clientId.withCString { cidPtr in
                try redirectUri.withCString { redirPtr in
                    try decodeCall(gamewars_engine_pkce_start_json(handle, issPtr, cidPtr, redirPtr))
                }
            }
        }
    }

    /// 核验单次 OAuth 事务 `state` 与 `redirect_uri`，执行 `code + code_verifier` 令牌兑换及 `/v1/me` 校验。
    public func completeOAuthCallback(callbackUrl: String) throws -> String {
        struct OAuthAck: Decodable { let principal: String }
        let ack: OAuthAck = try callbackUrl.withCString { cbPtr in
            try decodeCall(gamewars_engine_complete_oauth_json(handle, cbPtr))
        }
        return ack.principal
    }

    public func clearSession() throws {
        struct TokenAck: Decodable { let principal: String? }
        _ = try "".withCString { tokPtr -> TokenAck in
            try decodeCall(gamewars_engine_set_bearer_token_json(handle, tokPtr, false))
        }
    }

    public func saveSessionSlotRaw(sessionId: String, slot: String, dataJson: String) -> String {
        let rawPtr = sessionId.withCString { sid in
            slot.withCString { sl in
                dataJson.withCString { payload in
                    gamewars_engine_save_session_slot_json(handle, sid, sl, payload)
                }
            }
        }
        guard let ptr = rawPtr else { return "{\"ok\":false}" }
        defer { gamewars_string_free(ptr) }
        return String(cString: ptr)
    }

    public func loadSessionSlotRaw(sessionId: String, slot: String) -> String {
        let rawPtr = sessionId.withCString { sid in
            slot.withCString { sl in
                gamewars_engine_load_session_slot_json(handle, sid, sl)
            }
        }
        guard let ptr = rawPtr else { return "{\"ok\":false}" }
        defer { gamewars_string_free(ptr) }
        return String(cString: ptr)
    }

    /// 首帧握手专用本地优先读档：零网络阻塞直读本地存档，并在后台 CAS 拉取云端更新。
    public func loadSessionSlotBootstrapRaw(sessionId: String, slot: String) -> String {
        let rawPtr = sessionId.withCString { sid in
            slot.withCString { sl in
                gamewars_engine_load_session_slot_bootstrap_json(handle, sid, sl)
            }
        }
        guard let ptr = rawPtr else { return "{\"ok\":false}" }
        defer { gamewars_string_free(ptr) }
        return String(cString: ptr)
    }

    /// 信息流当前卡片后台预热（4 路有界并发，进入开玩态自动熔断）。
    public func prewarmStep(maxFiles: UInt32 = 8) -> Int {
        Int(gamewars_engine_prewarm_step(handle, maxFiles))
    }

    public func deleteSessionSlotRaw(sessionId: String, slot: String) -> String {
        let rawPtr = sessionId.withCString { sid in
            slot.withCString { sl in
                gamewars_engine_delete_session_slot_json(handle, sid, sl)
            }
        }
        guard let ptr = rawPtr else { return "{\"ok\":false}" }
        defer { gamewars_string_free(ptr) }
        return String(cString: ptr)
    }

    public func listSessionSavesRaw(sessionId: String) -> String {
        let rawPtr = sessionId.withCString { sid in
            gamewars_engine_list_session_saves_json(handle, sid)
        }
        guard let ptr = rawPtr else { return "{\"ok\":false}" }
        defer { gamewars_string_free(ptr) }
        return String(cString: ptr)
    }

    /// 零中间文件直通读取本地 4 GiB 内容寻址块仓或按需流式回源（支持单次条件协商 304、HEAD 与 HTTP 206 / 416 Range）。
    public func resolveVfs(
        publicationId: String,
        relativePath: String,
        rangeHeader: String?,
        headOnly: Bool = false,
        ifNoneMatch: String? = nil
    ) -> GameWarsVfsResolvedAsset {
        let range = rangeHeader ?? ""
        let inm = ifNoneMatch ?? ""
        var buf = publicationId.withCString { pubPtr in
            relativePath.withCString { pathPtr in
                range.withCString { rangePtr in
                    inm.withCString { inmPtr in
                        gamewars_engine_vfs_resolve_conditional(
                            handle, pubPtr, pathPtr, rangePtr, headOnly, inmPtr
                        )
                    }
                }
            }
        }
        let mime = buf.content_type != nil ? String(cString: buf.content_type) : "application/octet-stream"
        let cr = buf.content_range != nil ? String(cString: buf.content_range) : nil
        let etag = buf.etag != nil ? String(cString: buf.etag) : "\"\""
        // 零拷贝移交 Rust 堆缓冲给 Swift Data：峰值内存减半（32 MiB 块不再出现 64 MiB 双份驻留），释放由安全注册表兜底。
        let data: Data
        if let base = buf.data_ptr, buf.data_len > 0, buf._opaque_cap > 0 {
            let ownedLen = buf.data_len
            let ownedCap = buf._opaque_cap
            buf.data_ptr = nil
            buf.data_len = 0
            buf._opaque_cap = 0
            data = Data(bytesNoCopy: base, count: ownedLen, deallocator: .custom { ptr, _ in
                gamewars_vfs_data_free(ptr.assumingMemoryBound(to: UInt8.self), ownedLen, ownedCap)
            })
        } else {
            data = Data()
        }
        gamewars_vfs_buffer_free(buf)
        return GameWarsVfsResolvedAsset(
            status: Int(buf.status),
            contentType: mime,
            contentRange: cr,
            etag: etag,
            totalSize: buf.total_size,
            fromDiskCache: buf.from_disk_cache,
            data: data
        )
    }
}
