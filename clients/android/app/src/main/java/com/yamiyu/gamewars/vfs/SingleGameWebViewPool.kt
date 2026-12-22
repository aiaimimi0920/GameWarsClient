package com.yamiyu.gamewars.vfs

import android.annotation.SuppressLint
import android.content.Context
import android.graphics.Color
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.view.ViewGroup
import android.webkit.RenderProcessGoneDetail
import android.webkit.WebResourceRequest
import android.webkit.WebResourceResponse
import android.webkit.WebSettings
import android.webkit.WebView
import android.webkit.WebViewClient
import androidx.webkit.JavaScriptReplyProxy
import androidx.webkit.WebViewCompat
import androidx.webkit.WebViewFeature
import com.yamiyu.gamewars.core.AndroidLaunchTicket
import com.yamiyu.gamewars.core.GameWarsCoreJni
import org.json.JSONArray
import org.json.JSONObject
import java.io.ByteArrayInputStream
import java.io.IOException
import java.nio.ByteBuffer
import java.util.UUID
import java.util.concurrent.Executors

/**
 * 全局单实例 `WebView` 环形复用池 + 按发布隔离源 `https://<pubId>.game.gamewars.local/<path>` 流式 VFS：
 * - 基于 `WebViewCompat.addWebMessageListener` + 单次 `#gamewarsBoot` 入口握手 + 文档内存态 `docToken` + 非空 `sessionId`，
 *   将请求与 `JavaScriptReplyProxy` 回包双向严格锁定至唯一入口文档，并在握手完成后阻断主帧二次导航；
 * - 存档读写调用 `nativeSaveSessionSlotJson` / `nativeLoadSessionSlotJson`，由 Core 层强制核验账户代际与命名空间；
 * - `onRenderProcessGone` 立即在主线程摘除并销毁崩溃实例、清空句柄，下次秒玩自动重建全新 `WebView`；
 * - `destroy()` 使用 `Looper.getMainLooper()` `Handler`（在主线程时同步销毁），不依赖未挂载 `View.post`。
 */
class SingleGameWebViewPool(
    appContext: Context,
    private val engineHandleProvider: () -> Long,
    private val onFirstFrameReady: (String) -> Unit,
    private val onBootFailed: (String, String) -> Unit,
    private val onRendererCrashed: (String?) -> Unit,
) {
    companion object {
        private const val BRIDGE_NAME = "GameWarsAndroidBridge"
        private const val MAX_BRIDGE_MESSAGE_CHARS = 2 * 1024 * 1024
        private const val GAME_CSP =
            "default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; media-src 'self' blob:; connect-src 'self'; font-src 'self' data:; base-uri 'none'; form-action 'none'"
    }

    private data class ActiveMountState(
        val ticket: AndroidLaunchTicket,
        val docToken: String,
        var bootstrapped: Boolean = false,
        var handshakeReplyProxy: JavaScriptReplyProxy? = null,
    )

    private val appCtx = appContext.applicationContext
    private val mainHandler = Handler(Looper.getMainLooper())
    private val ioExecutor = Executors.newFixedThreadPool(4)
    private val mountLock = Any()

    @Volatile
    private var activeMount: ActiveMountState? = null

    @Volatile
    private var allowBlankTeardown = false

    @Volatile
    private var destroyed = false

    private val webMessageSupported =
        WebViewFeature.isFeatureSupported(WebViewFeature.WEB_MESSAGE_LISTENER)

    private var _webView: WebView? = null

    val webView: WebView?
        get() {
            if (destroyed) return null
            val existing = _webView
            if (existing != null) return existing
            return if (Looper.myLooper() == Looper.getMainLooper()) {
                createConfiguredWebView().also { _webView = it }
            } else {
                null
            }
        }

    private fun runOnMain(action: () -> Unit) {
        if (Looper.myLooper() == Looper.getMainLooper()) {
            action()
        } else {
            mainHandler.post(action)
        }
    }

    fun hasActiveMount(): Boolean = currentMount() != null

    private fun currentMount(): ActiveMountState? = synchronized(mountLock) { activeMount }

    private fun claimOneTimeBootstrap(
        expectedSessionId: String,
        incomingBootToken: String,
        replyProxy: JavaScriptReplyProxy,
    ): ActiveMountState? {
        if (incomingBootToken.isEmpty()) return null
        return synchronized(mountLock) {
            val cur = activeMount ?: return@synchronized null
            if (cur.bootstrapped || cur.ticket.sessionId != expectedSessionId || cur.ticket.bootToken != incomingBootToken) {
                return@synchronized null
            }
            cur.bootstrapped = true
            cur.handshakeReplyProxy = replyProxy
            cur
        }
    }

    private fun verifyBootstrappedDocument(
        incomingSessionId: String,
        incomingDocToken: String,
        expectedReplyProxy: JavaScriptReplyProxy? = null,
    ): ActiveMountState? {
        if (incomingSessionId.isEmpty() || incomingDocToken.isEmpty()) return null
        return synchronized(mountLock) {
            val cur = activeMount ?: return@synchronized null
            if (!cur.bootstrapped || cur.ticket.sessionId != incomingSessionId || cur.docToken != incomingDocToken) {
                return@synchronized null
            }
            if (expectedReplyProxy != null && cur.handshakeReplyProxy !== expectedReplyProxy) {
                return@synchronized null
            }
            cur
        }
    }

    private fun teardownWebViewInstance(wv: WebView) {
        (wv.parent as? ViewGroup)?.removeView(wv)
        runCatching { wv.stopLoading() }
        if (webMessageSupported) {
            runCatching { WebViewCompat.removeWebMessageListener(wv, BRIDGE_NAME) }
        }
        runCatching { wv.destroy() }
    }

    private fun createConfiguredWebView(): WebView = WebView(appCtx).apply {
        layoutParams = ViewGroup.LayoutParams(
            ViewGroup.LayoutParams.MATCH_PARENT,
            ViewGroup.LayoutParams.MATCH_PARENT,
        )
        setBackgroundColor(Color.rgb(11, 15, 25))
        isVerticalScrollBarEnabled = false
        isHorizontalScrollBarEnabled = false
        configureSettings(settings)
        if (webMessageSupported) {
            WebViewCompat.addWebMessageListener(
                this,
                BRIDGE_NAME,
                setOf("https://*.game.gamewars.local"),
            ) { _, message, sourceOrigin, isMainFrame, replyProxy ->
                handleAuthenticatedWebMessage(
                    rawJson = message.data,
                    originScheme = sourceOrigin.scheme.orEmpty(),
                    originHost = sourceOrigin.host.orEmpty(),
                    isMainFrame = isMainFrame,
                    replyProxy = replyProxy,
                )
            }
        }
        webViewClient = object : WebViewClient() {
            override fun shouldOverrideUrlLoading(
                view: WebView,
                request: WebResourceRequest,
            ): Boolean {
                val uri = request.url ?: return true
                if (uri.toString() == "about:blank") {
                    val permitted = synchronized(mountLock) {
                        val ok = allowBlankTeardown
                        allowBlankTeardown = false
                        ok
                    }
                    return !permitted
                }
                val mount = currentMount() ?: return true
                val expectedHost = "${mount.ticket.publicationId.lowercase()}.game.gamewars.local"
                if (uri.scheme != "https" || uri.host?.lowercase() != expectedHost) {
                    return true
                }
                if (request.isForMainFrame) {
                    val expectedPath = "/${mount.ticket.entryPath.trimStart('/')}"
                    if (mount.bootstrapped || uri.path != expectedPath) {
                        return true
                    }
                }
                return false
            }

            override fun onRenderProcessGone(
                view: WebView,
                detail: RenderProcessGoneDetail?,
            ): Boolean {
                val crashedSid = synchronized(mountLock) {
                    val sid = activeMount?.ticket?.sessionId
                    activeMount = null
                    sid
                }
                if (_webView === view) {
                    _webView = null
                }
                teardownWebViewInstance(view)
                mainHandler.post { onRendererCrashed(crashedSid) }
                return true
            }

            override fun shouldInterceptRequest(
                view: WebView,
                request: WebResourceRequest,
            ): WebResourceResponse? {
                val uri = request.url ?: return null
                val host = uri.host?.lowercase() ?: return null
                if (!host.endsWith(".game.gamewars.local") && host != "game.gamewars.local") {
                    return emptyStatusResponse(403, "Forbidden")
                }

                val method = request.method?.uppercase() ?: "GET"
                if (method == "OPTIONS") {
                    return WebResourceResponse(
                        "text/plain",
                        "utf-8",
                        204,
                        "No Content",
                        mapOf(
                            "Access-Control-Allow-Methods" to "GET, HEAD, OPTIONS",
                            "Access-Control-Allow-Headers" to "Range, If-None-Match",
                        ),
                        ByteArrayInputStream(ByteArray(0)),
                    )
                }
                val isHead = method == "HEAD"
                if (method != "GET" && !isHead) {
                    return emptyStatusResponse(405, "Method Not Allowed", mapOf("Allow" to "GET, HEAD, OPTIONS"))
                }

                val ticket = currentMount()?.ticket ?: return emptyStatusResponse(403, "No Active Session")
                val expectedHost = "${ticket.publicationId.lowercase()}.game.gamewars.local"
                if (host != expectedHost) {
                    return emptyStatusResponse(403, "Cross Publication Blocked")
                }
                val relPath = uri.path?.trimStart('/').orEmpty()
                if (relPath.isEmpty()) {
                    return emptyStatusResponse(400, "Bad Request")
                }
                val handle = engineHandleProvider()
                if (handle <= 0L || destroyed) {
                    return emptyStatusResponse(503, "Engine Closed")
                }

                val rangeHdr = request.requestHeaders["Range"] ?: request.requestHeaders["range"] ?: ""
                val inmHdr = request.requestHeaders["If-None-Match"] ?: request.requestHeaders["if-none-match"] ?: ""
                fun reportFailure(status: Int) {
                    val reason = when (status) {
                        410 -> "该游戏已下线或被撤销，请选择其他游戏"
                        404 -> "游戏入口文件不存在，请稍后重试"
                        else -> "游戏加载失败（HTTP $status），请检查网络后重试"
                    }
                    mainHandler.post {
                        if (currentMount()?.ticket?.sessionId == ticket.sessionId) {
                            onBootFailed(ticket.sessionId, reason)
                        }
                    }
                }
                val source = VfsSource(
                    handle, ticket.publicationId, relPath,
                    active = { !destroyed && currentMount()?.ticket?.sessionId == ticket.sessionId },
                    onRevoked = { reportFailure(410) },
                )
                val response = try {
                    webResponse(source.open(rangeHdr, isHead, inmHdr), expectedHost)
                } catch (_: IOException) {
                    emptyStatusResponse(502, "Bad Gateway")
                }
                if (response.statusCode == 410 || (request.isForMainFrame && response.statusCode >= 400)) {
                    reportFailure(response.statusCode)
                }
                return response
            }
        }
    }

    @SuppressLint("SetJavaScriptEnabled")
    private fun configureSettings(s: WebSettings) {
        s.javaScriptEnabled = true
        s.domStorageEnabled = false
        s.databaseEnabled = false
        s.mediaPlaybackRequiresUserGesture = false
        s.allowFileAccess = false
        s.allowContentAccess = false
        s.setSupportMultipleWindows(false)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            s.safeBrowsingEnabled = true
        }
    }

    fun mountGame(ticket: AndroidLaunchTicket) {
        if (destroyed) return
        if (!webMessageSupported) {
            onBootFailed(ticket.sessionId, "当前系统 WebView 版本不支持安全 WebMessageListener 隔离桥")
            return
        }
        if (ticket.bootToken.isEmpty()) {
            onBootFailed(ticket.sessionId, "启动票据缺少单次 bootToken")
            return
        }
        val wv = webView ?: createConfiguredWebView().also { _webView = it }
        val freshMount = ActiveMountState(
            ticket = ticket,
            docToken = UUID.randomUUID().toString().replace("-", ""),
            bootstrapped = false,
        )
        synchronized(mountLock) {
            activeMount = freshMount
            allowBlankTeardown = false
        }
        val clean = ticket.entryPath.trimStart('/')
        val host = "${ticket.publicationId.lowercase()}.game.gamewars.local"
        wv.resumeTimers()
        wv.onResume()
        wv.loadUrl(
            "https://$host/$clean?gamewarsHosted=1&mode=${ticket.mode}&slice=${UriEncoder.encode(ticket.sliceId)}#gamewarsBoot=${UriEncoder.encode(ticket.bootToken)}",
        )
    }

    fun sendLifecycle(state: String) {
        val wv = _webView ?: return
        val safeState = if (state == "pause") "pause" else "resume"
        val mount = currentMount()
        if (state == "pause") {
            if (mount != null && mount.bootstrapped) {
                mount.handshakeReplyProxy?.postMessage(
                    JSONObject()
                        .put("protocol", "gamewars-bridge-v1")
                        .put("sessionId", mount.ticket.sessionId)
                        .put("type", "gamewars:lifecycle")
                        .put("state", safeState)
                        .toString(),
                )
            }
            wv.onPause()
        } else if (state == "resume" && mount != null) {
            wv.onResume()
            if (mount.bootstrapped) {
                mount.handshakeReplyProxy?.postMessage(
                    JSONObject()
                        .put("protocol", "gamewars-bridge-v1")
                        .put("sessionId", mount.ticket.sessionId)
                        .put("type", "gamewars:lifecycle")
                        .put("state", safeState)
                        .toString(),
                )
            }
        }
    }

    fun teardownActiveGame() {
        synchronized(mountLock) {
            if (activeMount == null) return
            activeMount = null
            allowBlankTeardown = true
        }
        val wv = _webView ?: return
        wv.stopLoading()
        wv.loadUrl("about:blank")
    }

    fun destroy() {
        if (destroyed) return
        destroyed = true
        synchronized(mountLock) {
            activeMount = null
        }
        ioExecutor.shutdown()
        val wv = _webView
        _webView = null
        if (wv != null) {
            runOnMain { teardownWebViewInstance(wv) }
        }
    }

    private fun handleAuthenticatedWebMessage(
        rawJson: String?,
        originScheme: String,
        originHost: String,
        isMainFrame: Boolean,
        replyProxy: JavaScriptReplyProxy,
    ) {
        if (!isMainFrame || destroyed || rawJson.isNullOrEmpty() || rawJson.length > MAX_BRIDGE_MESSAGE_CHARS) {
            return
        }
        val mountSnapshot = currentMount() ?: return
        val expectedHost = "${mountSnapshot.ticket.publicationId.lowercase()}.game.gamewars.local"
        if (originScheme.lowercase() != "https" || originHost.lowercase() != expectedHost) {
            return
        }
        val msg = runCatching { JSONObject(rawJson) }.getOrNull() ?: return
        if (msg.optString("protocol") != "gamewars-bridge-v1") return
        val type = msg.optString("type")

        if (type == "gamewars:sdk-hello") {
            val claimed = claimOneTimeBootstrap(
                expectedSessionId = mountSnapshot.ticket.sessionId,
                incomingBootToken = msg.optString("bootToken", ""),
                replyProxy = replyProxy,
            ) ?: return
            val ticket = claimed.ticket
            val docToken = claimed.docToken
            ioExecutor.execute {
                val handle = engineHandleProvider()
                if (handle <= 0L || verifyBootstrappedDocument(ticket.sessionId, docToken, replyProxy) == null) {
                    return@execute
                }
                var presetObj: Any = JSONObject.NULL
                if (ticket.mode == "slice" && ticket.presetPath.isNotEmpty()) {
                    val framed = GameWarsCoreJni.nativeVfsResolveFramed(
                        handle = handle,
                        publicationId = ticket.publicationId,
                        relPath = ticket.presetPath,
                        rangeHeader = "",
                        headOnly = false,
                    )
                    val parsedPreset = framed?.let { extractJsonBodyIf200(it) }
                    if (parsedPreset == null) {
                        mainHandler.post {
                            onBootFailed(ticket.sessionId, "爽点预设文件加载失败")
                        }
                        return@execute
                    }
                    presetObj = parsedPreset
                }
                val initialRaw = GameWarsCoreJni.nativeLoadSessionSlotBootstrapJson(handle, ticket.sessionId, "progress")
                val initialSaveObj = runCatching { JSONObject(initialRaw) }.getOrNull()
                    ?.optJSONObject("result")
                    ?.opt("data")
                    ?: JSONObject.NULL
                val ctx = JSONObject()
                    .put("sessionId", ticket.sessionId)
                    .put("mode", ticket.mode)
                    .put("sliceId", if (ticket.mode == "full") "" else ticket.sliceId)
                    .put("sliceTitle", ticket.sliceTitle)
                    .put("loadoutTags", JSONArray(if (ticket.mode == "full") emptyList<String>() else ticket.loadoutTags))
                    .put("presetPath", ticket.presetPath)
                    .put("preset", presetObj)
                    .put("initialSave", initialSaveObj)
                mainHandler.post {
                    if (!destroyed && verifyBootstrappedDocument(ticket.sessionId, docToken, replyProxy) != null) {
                        val payload = JSONObject()
                            .put("protocol", "gamewars-bridge-v1")
                            .put("sessionId", ticket.sessionId)
                            .put("docToken", docToken)
                            .put("type", "gamewars:init")
                            .put("context", ctx)
                        replyProxy.postMessage(payload.toString())
                    }
                }
            }
            return
        }

        // 所有特权消息强制要求已完成单次握手且同时匹配非空 sessionId + docToken + 握手同一 JavaScriptReplyProxy 文档实例
        val verified = verifyBootstrappedDocument(
            incomingSessionId = msg.optString("sessionId", ""),
            incomingDocToken = msg.optString("docToken", ""),
            expectedReplyProxy = replyProxy,
        ) ?: return
        val ticket = verified.ticket
        val docToken = verified.docToken

        fun replyIfStillAuthorized(payload: JSONObject) {
            if (destroyed || verifyBootstrappedDocument(ticket.sessionId, docToken, replyProxy) == null) return
            payload.put("protocol", "gamewars-bridge-v1")
            payload.put("sessionId", ticket.sessionId)
            replyProxy.postMessage(payload.toString())
        }

        when (type) {
            "gamewars:boot-error" -> {
                val reason = msg.optString("reason", "BOOT_ERROR")
                mainHandler.post { onBootFailed(ticket.sessionId, reason) }
            }
            "gamewars:ready" -> {
                mainHandler.post {
                    if (verifyBootstrappedDocument(ticket.sessionId, docToken) != null) {
                        onFirstFrameReady(ticket.sessionId)
                    }
                }
            }
            "gamewars:save" -> {
                val reqId = msg.optString("reqId")
                if (reqId.isEmpty()) return
                val slot = msg.optString("slot", "progress").take(64)
                val rawVal = if (msg.has("data")) msg.opt("data") else JSONObject.NULL
                val wrapped = JSONArray().put(rawVal ?: JSONObject.NULL).toString()
                val dataJson = if (wrapped.length >= 2) wrapped.substring(1, wrapped.length - 1) else "null"
                ioExecutor.execute {
                    val handle = engineHandleProvider()
                    if (handle <= 0L) return@execute
                    val ackRaw = GameWarsCoreJni.nativeSaveSessionSlotJson(handle, ticket.sessionId, slot, dataJson)
                    val parsed = runCatching { JSONObject(ackRaw) }.getOrNull()
                    val ok = parsed?.optBoolean("ok") == true
                    val rev = parsed?.optJSONObject("result")?.optInt("revision", 0) ?: 0
                    val err = parsed?.optString("error", "").orEmpty()
                    mainHandler.post {
                        replyIfStillAuthorized(
                            JSONObject()
                                .put("type", "gamewars:save:ack")
                                .put("reqId", reqId)
                                .put("ok", ok)
                                .put("revision", rev)
                                .put("error", err),
                        )
                    }
                }
            }
            "gamewars:load" -> {
                val reqId = msg.optString("reqId")
                if (reqId.isEmpty()) return
                val slot = msg.optString("slot", "progress").take(64)
                ioExecutor.execute {
                    val handle = engineHandleProvider()
                    if (handle <= 0L) return@execute
                    val loadedRaw = GameWarsCoreJni.nativeLoadSessionSlotJson(handle, ticket.sessionId, slot)
                    val parsed = runCatching { JSONObject(loadedRaw) }.getOrNull()
                    val ok = parsed?.optBoolean("ok") == true
                    val rec = parsed?.optJSONObject("result")
                    val err = parsed?.optString("error", "").orEmpty()
                    mainHandler.post {
                        replyIfStillAuthorized(
                            JSONObject()
                                .put("type", "gamewars:load:ack")
                                .put("reqId", reqId)
                                .put("ok", ok)
                                .put("slot", slot)
                                .put("revision", rec?.optInt("revision", 0) ?: 0)
                                .put("data", rec?.opt("data") ?: JSONObject.NULL)
                                .put("error", err),
                        )
                    }
                }
            }
            "gamewars:delete-save" -> {
                val reqId = msg.optString("reqId")
                if (reqId.isEmpty()) return
                val slot = msg.optString("slot", "progress").take(64)
                ioExecutor.execute {
                    val handle = engineHandleProvider()
                    if (handle <= 0L) return@execute
                    val delRaw = GameWarsCoreJni.nativeDeleteSessionSlotJson(handle, ticket.sessionId, slot)
                    val parsed = runCatching { JSONObject(delRaw) }.getOrNull()
                    val ok = parsed?.optBoolean("ok") == true
                    val deleted = parsed?.optJSONObject("result")?.optBoolean("deleted", false) == true
                    val err = parsed?.optString("error", "").orEmpty()
                    mainHandler.post {
                        replyIfStillAuthorized(
                            JSONObject()
                                .put("type", "gamewars:delete-save:ack")
                                .put("reqId", reqId)
                                .put("ok", ok)
                                .put("slot", slot)
                                .put("deleted", deleted)
                                .put("error", err),
                        )
                    }
                }
            }
            "gamewars:list-saves" -> {
                val reqId = msg.optString("reqId")
                if (reqId.isEmpty()) return
                ioExecutor.execute {
                    val handle = engineHandleProvider()
                    if (handle <= 0L) return@execute
                    val listRaw = GameWarsCoreJni.nativeListSessionSavesJson(handle, ticket.sessionId)
                    val parsed = runCatching { JSONObject(listRaw) }.getOrNull()
                    val ok = parsed?.optBoolean("ok") == true
                    val arr = parsed?.optJSONArray("result")
                    val items = JSONArray()
                    if (arr != null) {
                        for (i in 0 until arr.length()) {
                            val row = arr.optJSONObject(i) ?: continue
                            items.put(
                                JSONObject()
                                    .put("slot", row.optString("slot", ""))
                                    .put("revision", row.optInt("revision", 0))
                                    .put("updatedAt", row.optLong("updatedAtMs", 0L)),
                            )
                        }
                    }
                    val err = parsed?.optString("error", "").orEmpty()
                    mainHandler.post {
                        replyIfStillAuthorized(
                            JSONObject()
                                .put("type", "gamewars:list-saves:ack")
                                .put("reqId", reqId)
                                .put("ok", ok)
                                .put("items", items)
                                .put("error", err),
                        )
                    }
                }
            }
        }
    }

    private fun extractJsonBodyIf200(framed: ByteArray): JSONObject? {
        if (framed.size < 6) return null
        val buf = ByteBuffer.wrap(framed)
        val status = buf.short.toInt() and 0xFFFF
        val metaLen = buf.int
        if (status != 200 || metaLen !in 1..framed.size - 6) return null
        val bodyStr = String(framed, 6 + metaLen, framed.size - (6 + metaLen), Charsets.UTF_8)
        return runCatching { JSONObject(bodyStr) }.getOrNull()
    }

    private fun webResponse(resource: VfsResource, expectedHost: String): WebResourceResponse {
        val status = resource.status
        val baseMime = resource.contentType.substringBefore(';').trim()
        val headers = mutableMapOf(
            "Accept-Ranges" to "bytes",
            "Content-Length" to resource.length.toString(),
            "X-Content-Type-Options" to "nosniff",
            "Access-Control-Allow-Origin" to "https://$expectedHost",
        )
        if (resource.etag.isNotEmpty()) headers["ETag"] = resource.etag
        resource.contentRange?.let { headers["Content-Range"] = it }
        if (baseMime == "text/html") {
            headers["Content-Security-Policy"] = GAME_CSP
            headers["Referrer-Policy"] = "no-referrer"
        }

        val reason = when (status) {
            200 -> "OK"
            206 -> "Partial Content"
            304 -> "Not Modified"
            400 -> "Bad Request"
            404 -> "Not Found"
            410 -> "Gone"
            416 -> "Range Not Satisfiable"
            else -> "Gateway Error"
        }
        return WebResourceResponse(
            baseMime,
            "utf-8",
            status,
            reason,
            headers,
            resource.body,
        )
    }

    private fun emptyStatusResponse(
        status: Int,
        reason: String,
        extraHeaders: Map<String, String> = emptyMap(),
    ): WebResourceResponse {
        val headers = mapOf(
            "X-Content-Type-Options" to "nosniff",
            "Content-Length" to "0",
        ) + extraHeaders
        return WebResourceResponse(
            "application/json",
            "utf-8",
            status,
            reason,
            headers,
            ByteArrayInputStream(ByteArray(0)),
        )
    }

    private object UriEncoder {
        fun encode(raw: String): String = android.net.Uri.encode(raw)
    }
}
