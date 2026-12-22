package com.yamiyu.gamewars.core

/**
 * 与 `crates/gamewars-ffi/src/jni_api.rs` 逐符号对齐的代际安全 Rust `gamewars-core` JNI 桥接声明。
 * 所有 `handle` 均为 Rust 端代际注册表 ID（非裸指针），销毁与并发后台线程交叠零 Use-After-Free。
 */
object GameWarsCoreJni {
    init {
        System.loadLibrary("gamewars_ffi")
    }

    @JvmStatic
    external fun nativeCreate(
        dataDir: String,
        quotaBytes: Long,
        platform: String,
        apiOrigin: String,
    ): Long

    @JvmStatic
    external fun nativeDestroy(handle: Long)

    @JvmStatic
    external fun nativeStatusJson(handle: Long): String

    @JvmStatic
    external fun nativeSocialJson(handle: Long, authGeneration: Long, command: String): String

    @JvmStatic
    external fun nativeSyncFeedJson(handle: Long, orientation: String): String

    @JvmStatic
    external fun nativeImportSampleJson(handle: Long, sampleDir: String): String

    @JvmStatic
    external fun nativeJumpToPublication(handle: Long, publicationId: String): Boolean

    @JvmStatic
    external fun nativeSwipeGameJson(handle: Long, delta: Int): String

    @JvmStatic
    external fun nativeSwipeClipJson(handle: Long, delta: Int): String

    @JvmStatic
    external fun nativeEnterPlayJson(handle: Long, fullCampaign: Boolean): String

    @JvmStatic
    external fun nativeMarkReadyJson(handle: Long): String

    @JvmStatic
    external fun nativeMarkSessionReadyJson(handle: Long, sessionId: String): String

    @JvmStatic
    external fun nativeExitPlayJson(handle: Long): String

    @JvmStatic
    external fun nativeExitPlaySessionJson(handle: Long, sessionId: String): String

    @JvmStatic
    external fun nativeSaveSessionSlotJson(
        handle: Long,
        sessionId: String,
        slot: String,
        dataJson: String,
    ): String

    @JvmStatic
    external fun nativeLoadSessionSlotJson(
        handle: Long,
        sessionId: String,
        slot: String,
    ): String

    /** 首帧握手专用本地优先读档：零网络阻塞返回本地存档，并在后台异步 CAS 拉取云端更新。 */
    @JvmStatic
    external fun nativeLoadSessionSlotBootstrapJson(
        handle: Long,
        sessionId: String,
        slot: String,
    ): String

    /** 信息流当前卡片后台预热（4 路有界并发，进入开玩态自动熔断）。 */
    @JvmStatic
    external fun nativePrewarmStep(handle: Long, maxFiles: Int): Int

    @JvmStatic
    external fun nativeDeleteSessionSlotJson(
        handle: Long,
        sessionId: String,
        slot: String,
    ): String

    @JvmStatic
    external fun nativeListSessionSavesJson(
        handle: Long,
        sessionId: String,
    ): String

    @JvmStatic
    external fun nativeDeleteSlotJson(handle: Long, gameId: String, slot: String): String

    @JvmStatic
    external fun nativeSaveSlotJson(
        handle: Long,
        gameId: String,
        slot: String,
        dataJson: String,
    ): String

    @JvmStatic
    external fun nativeLoadSlotJson(handle: Long, gameId: String, slot: String): String

    @JvmStatic
    external fun nativePkceStartJson(
        handle: Long,
        issuer: String,
        clientId: String,
        redirectUri: String,
    ): String

    @JvmStatic
    external fun nativeCompleteOAuthJson(
        handle: Long,
        callbackUrl: String,
    ): String

    @JvmStatic
    external fun nativeSetBearerTokenJson(
        handle: Long,
        token: String,
        verifyRemote: Boolean,
    ): String

    @JvmStatic
    external fun nativeClearCache(handle: Long): Int

    /**
     * 单帧返回：`[2B status BE][4B metaLen BE][UTF-8 meta JSON][raw body bytes]`。
     */
    @JvmStatic
    external fun nativeVfsResolveFramed(
        handle: Long,
        publicationId: String,
        relPath: String,
        rangeHeader: String,
        headOnly: Boolean,
    ): ByteArray?

    /** 单次返回完整响应头与上限 256 KiB 的首窗正文，供流式读取消除显式 Range 的双重 JNI 往返。 */
    @JvmStatic
    external fun nativeVfsOpenFirstWindow(
        handle: Long,
        publicationId: String,
        relPath: String,
        rangeHeader: String,
    ): ByteArray?

    /** 带 If-None-Match 条件协商的首窗读取：命中 304 时零磁盘载荷读取、零拷贝直接返回。 */
    @JvmStatic
    external fun nativeVfsOpenFirstWindowConditional(
        handle: Long,
        publicationId: String,
        relPath: String,
        rangeHeader: String,
        ifNoneMatch: String,
    ): ByteArray?

    /** 续读复用首窗数组；仅 HTTP 206 时前 length 字节可用。 */
    @JvmStatic
    external fun nativeVfsReadWindow(
        handle: Long,
        publicationId: String,
        relPath: String,
        etag: String,
        total: Long,
        start: Long,
        length: Int,
        destination: ByteArray,
    ): Int
}
