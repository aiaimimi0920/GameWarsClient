package com.yamiyu.gamewars.core

import android.app.Application
import android.content.Context
import android.net.Uri
import android.widget.Toast
import androidx.browser.customtabs.CustomTabsIntent
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.viewModelScope
import com.yamiyu.gamewars.vfs.SingleGameWebViewPool
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import org.json.JSONObject
import java.util.concurrent.atomic.AtomicLong

data class AndroidLaunchTicket(
    val sessionId: String,
    val bootToken: String,
    val generation: Long,
    val publicationId: String,
    val gameId: String,
    val entryPath: String,
    val mode: String,
    val sliceId: String,
    val sliceTitle: String,
    val loadoutTags: List<String>,
    val presetPath: String,
)

class GameWarsAndroidViewModel(app: Application) : AndroidViewModel(app) {
    private val isTablet = app.resources.configuration.smallestScreenWidthDp >= 600
    private val prefs = app.getSharedPreferences("gamewars_douyin_lite_prefs", Context.MODE_PRIVATE)

    private val handleRef = AtomicLong(
        GameWarsCoreJni.nativeCreate(
            dataDir = app.filesDir.resolve("gamewars_core").apply { mkdirs() }.absolutePath,
            quotaBytes = 4L * 1024L * 1024L * 1024L,
            platform = if (isTablet) "android-tablet" else "android",
            apiOrigin = catalogApiOrigin(),
        ),
    )

    private val _uiState = MutableStateFlow(
        AndroidFeedUiState(
            likedGameIds = prefs.getStringSet("liked", emptySet())?.toSet().orEmpty(),
            bookmarkedGameIds = prefs.getStringSet("bookmarked", emptySet())?.toSet().orEmpty(),
        ),
    )
    val uiState: StateFlow<AndroidFeedUiState> = _uiState

    private val _selectedTab = MutableStateFlow(0)
    val selectedTab: StateFlow<Int> = _selectedTab

    private var bootWatchdogJob: Job? = null
    private var prewarmJob: Job? = null
    internal fun socialClient(authGeneration: Long) = AndroidSocialClient(handleRef.get(), authGeneration)
    private val feedSocial = AndroidFeedSocial(viewModelScope, _uiState, ::socialClient) {
        Toast.makeText(app, it, Toast.LENGTH_SHORT).show()
    }

    val webPool = SingleGameWebViewPool(
        appContext = app,
        engineHandleProvider = { handleRef.get() },
        onFirstFrameReady = { sessionId -> markSessionReady(sessionId) },
        onBootFailed = { sessionId, reason -> handleBootFailure(sessionId, reason) },
        onRendererCrashed = { crashedSid -> handleRendererCrash(crashedSid) },
    )

    init {
        refreshFromNative()
        bootstrapSamplesAndSyncRemote()
    }

    private fun bootstrapSamplesAndSyncRemote() {
        viewModelScope.launch {
            val h = handleRef.get()
            if (h <= 0L) {
                _uiState.value = _uiState.value.copy(
                    catalogSyncing = false,
                    catalogNotice = "游戏引擎尚未就绪，请重启后重试",
                )
                return@launch
            }
            val app = getApplication<Application>()
            val seedError = withContext(Dispatchers.IO) {
                runCatching { seedBundledSamples(app, h) }.exceptionOrNull()?.message
            }
            refreshFromNative()
            syncCatalog(h, seedError)
        }
    }

    fun selectTab(index: Int) {
        _selectedTab.value = index
        if (index != 0) {
            prewarmJob?.cancel()
            prewarmJob = null
            if (_uiState.value.isPlaying) {
                webPool.sendLifecycle("pause")
            }
        } else {
            if (_uiState.value.isPlaying) {
                webPool.sendLifecycle("resume")
            } else {
                scheduleCurrentCardPrewarm()
            }
        }
    }

    private fun scheduleCurrentCardPrewarm() {
        prewarmJob?.cancel()
        val h = handleRef.get()
        if (h <= 0L || _uiState.value.isPlaying || _selectedTab.value != 0 || !_uiState.value.canPlay) {
            prewarmJob = null
            return
        }
        prewarmJob = viewModelScope.launch(Dispatchers.IO) {
            // 信息流卡片停留期间排空全部 P1 首跳预热队列（含 presetPath 与 preloadFiles）；进入开玩态或切卡自动取消。
            for (round in 0 until 8) {
                if (_uiState.value.isPlaying || _selectedTab.value != 0) break
                val warmed = GameWarsCoreJni.nativePrewarmStep(h, 8)
                if (warmed <= 0) break
            }
        }
    }

    fun toggleVideoPauseByTap() {
        if (_uiState.value.isPlaying || !_uiState.value.canPlay) return
        _uiState.value = _uiState.value.copy(videoPausedByTap = !_uiState.value.videoPausedByTap)
    }

    fun toggleLikeCurrent(forceLikeOnly: Boolean = false, onConfirmed: () -> Unit = {}) {
        if (!_uiState.value.isLocalSample) {
            feedSocial.toggle(GameSocialKind.Like, forceLikeOnly, onConfirmed)
            return
        }
        val gid = _uiState.value.gameId
        if (gid.isEmpty()) return
        val next = _uiState.value.likedGameIds.toMutableSet()
        if (forceLikeOnly) {
            next.add(gid)
        } else if (!next.add(gid)) {
            next.remove(gid)
        }
        prefs.edit().putStringSet("liked", next).apply()
        _uiState.value = _uiState.value.copy(likedGameIds = next)
        onConfirmed()
    }

    fun toggleFollowCurrent() = feedSocial.toggle(GameSocialKind.Follow)

    fun toggleBookmarkCurrent() {
        if (!_uiState.value.isLocalSample) {
            feedSocial.toggle(GameSocialKind.Bookmark)
            return
        }
        val gid = _uiState.value.gameId
        if (gid.isEmpty()) return
        val next = _uiState.value.bookmarkedGameIds.toMutableSet()
        if (!next.add(gid)) next.remove(gid)
        prefs.edit().putStringSet("bookmarked", next).apply()
        _uiState.value = _uiState.value.copy(bookmarkedGameIds = next)
    }

    fun refreshSocial() = feedSocial.refresh()

    fun jumpToGame(publicationId: String): Boolean {
        val handle = handleRef.get()
        val found = handle > 0L && GameWarsCoreJni.nativeJumpToPublication(handle, publicationId)
        refreshFromNative()
        if (!found || _uiState.value.publicationId != publicationId) {
            showPlayError("该游戏已不在当前目录，请刷新后重试")
            return false
        }
        return true
    }

    fun selectClipIndex(targetClipIndex: Int) {
        val delta = targetClipIndex - _uiState.value.clipIndex
        if (delta != 0) {
            swipeClip(delta)
        }
    }

    private fun parseTicket(ticketObj: JSONObject?): AndroidLaunchTicket? {
        if (ticketObj == null) return null
        val tags = mutableListOf<String>()
        val arr = ticketObj.optJSONArray("loadoutTags")
        if (arr != null) {
            for (i in 0 until arr.length()) tags.add(arr.optString(i))
        }
        return AndroidLaunchTicket(
            sessionId = ticketObj.optString("sessionId"),
            bootToken = ticketObj.optString("bootToken"),
            generation = ticketObj.optLong("generation", 0L),
            publicationId = ticketObj.optString("publicationId"),
            gameId = ticketObj.optString("gameId"),
            entryPath = ticketObj.optString("entryPath", "index.html"),
            mode = ticketObj.optString("mode", "slice"),
            sliceId = ticketObj.optString("sliceId", ""),
            sliceTitle = ticketObj.optString("sliceTitle", ""),
            loadoutTags = tags,
            presetPath = ticketObj.optString("presetPath", ""),
        )
    }

    fun refreshFromNative(bannerOverride: String? = null) {
        val h = handleRef.get()
        if (h <= 0L) return
        val raw = GameWarsCoreJni.nativeStatusJson(h)
        val env = runCatching { JSONObject(raw) }.getOrNull() ?: return
        if (!env.optBoolean("ok")) return
        val root = env.optJSONObject("result") ?: return
        val feed = root.optJSONObject("feed") ?: JSONObject()
        val game = feed.optJSONObject("currentGame")
        val clip = feed.optJSONObject("currentClip")
        val stage = feed.optJSONObject("stage")
        val ticket = feed.optJSONObject("activeTicket")
        val cache = root.optJSONObject("cache")

        val clipOptions = mutableListOf<AndroidClipOption>()
        val clipsArr = game?.optJSONArray("clips")
        if (clipsArr != null) {
            for (i in 0 until clipsArr.length()) {
                val c = clipsArr.optJSONObject(i) ?: continue
                val cTags = mutableListOf<String>()
                val cTagArr = c.optJSONArray("loadoutTags")
                if (cTagArr != null) {
                    for (j in 0 until cTagArr.length()) cTags.add(cTagArr.optString(j))
                }
                clipOptions.add(
                    AndroidClipOption(
                        index = i,
                        title = c.optString("title"),
                        kind = c.optString("kind", "climaxSlice"),
                        sliceId = c.optString("sliceId", ""),
                        durationSec = maxOf(1, (c.optInt("durationMs", 12_000) + 500) / 1000),
                        loadoutTags = cTags,
                    ),
                )
            }
        }

        val tags = mutableListOf<String>()
        val tagArr = clip?.optJSONArray("loadoutTags")
        if (tagArr != null && tagArr.length() > 0) {
            for (i in 0 until tagArr.length()) tags.add(tagArr.optString(i))
        } else {
            clipOptions.firstOrNull { it.kind == "climaxSlice" }?.loadoutTags?.let { tags.addAll(it) }
        }

        val nowPlaying = stage?.optString("type") == "playing"
        if (!nowPlaying && webPool.hasActiveMount()) {
            bootWatchdogJob?.cancel()
            webPool.teardownActiveGame()
        }

        val gIdx = feed.optInt("gameIndex", 0)
        val pubId = game?.optString("publicationId").orEmpty()
        val gid = game?.optString("gameId").orEmpty()
        val slug = game?.optString("slug").orEmpty()
        val orientation = game?.optString("orientation", "landscape") ?: "landscape"
        val catalog = parseCatalog(root.optJSONArray("catalog"))

        val cPath = clip?.optString("clipPath").orEmpty()
        val cUrl = clip?.optString("clipUrl").orEmpty()
        val playable = if (cUrl.startsWith("https://") || cUrl.startsWith("http://")) cUrl
            else bundledClipUri(pubId, cPath)

        val principal = root.optString("authenticatedPrincipal").takeUnless { it.isEmpty() || it == "null" }
        val authGeneration = root.getLong("authGeneration")
        val socialChanged = pubId != _uiState.value.publicationId || authGeneration != _uiState.value.authGeneration
        _uiState.value = _uiState.value.copy(
            title = game?.optString("title").orEmpty(),
            summary = game?.optString("summary").orEmpty(),
            slug = slug,
            orientation = orientation,
            publicationId = pubId,
            gameId = gid,
            entryPath = game?.optString("entryPath", "index.html") ?: "index.html",
            clipKind = clip?.optString("kind", "climaxSlice") ?: "climaxSlice",
            clipTitle = clip?.optString("title").orEmpty(),
            clipPath = cPath,
            clipUrl = cUrl,
            playableClipUri = playable,
            sliceId = clip?.optString("sliceId").takeUnless { it.isNullOrEmpty() }
                ?: game?.optString("defaultClimaxSliceId").orEmpty(),
            clipIndex = feed.optInt("clipIndex", 0),
            totalClips = clipOptions.size,
            clips = clipOptions,
            loadoutTags = tags,
            catalogGames = catalog,
            gameIndex = gIdx,
            totalGames = feed.optInt("totalGames", 0),
            videoPausedByTap = false,
            isPlaying = nowPlaying,
            activeSessionId = ticket?.optString("sessionId")?.takeIf { it.isNotEmpty() },
            firstFrameReady = stage?.optBoolean("firstFrameReady") == true,
            playIoLocked = root.optBoolean("playModeIoLocked"),
            cachedBlobCount = cache?.optInt("blobCount") ?: 0,
            permanentSaveCount = cache?.optInt("permanentSaveCount") ?: 0,
            saveNamespace = root.optString("saveNamespace", "guest"),
            principal = principal,
            authGeneration = authGeneration,
            social = if (socialChanged) null else _uiState.value.social,
            socialError = if (socialChanged) null else _uiState.value.socialError,
            banner = bannerOverride ?: _uiState.value.banner,
        )
        if (socialChanged) refreshSocial()
        if (nowPlaying) {
            prewarmJob?.cancel()
            prewarmJob = null
        } else if (_selectedTab.value == 0 && pubId.isNotEmpty()) {
            scheduleCurrentCardPrewarm()
        }
    }

    fun syncRemoteFeed() {
        if (_uiState.value.catalogSyncing || _uiState.value.isPlaying) return
        _uiState.value = _uiState.value.copy(catalogSyncing = true)
        viewModelScope.launch {
            val h = handleRef.get()
            if (h <= 0L) {
                _uiState.value = _uiState.value.copy(catalogSyncing = false)
                showPlayError("游戏引擎尚未就绪，请重启后重试")
                return@launch
            }
            syncCatalog(h)
        }
    }

    private suspend fun syncCatalog(handle: Long, seedError: String? = null) {
        val raw = withContext(Dispatchers.IO) { GameWarsCoreJni.nativeSyncFeedJson(handle, "") }
        val parsed = runCatching { JSONObject(raw) }.getOrNull()
        refreshFromNative()
        val state = _uiState.value
        if (parsed?.optString("error")?.contains("FEED_SYNC_SUPERSEDED") == true) {
            _uiState.value = state.copy(catalogSyncing = false, catalogNotice = "目录刷新已取消，可继续当前游戏")
            return
        }
        val localCount = state.catalogGames.count { it.publicationId.startsWith("local-") }
        val remoteCount = state.totalGames - localCount
        val notice = if (parsed?.optBoolean("ok") == true) {
            if (remoteCount == 0) {
                if (localCount > 0) "云端目录暂无游戏，可玩 $localCount 款内置样例"
                else "云端目录暂无游戏，当前没有可玩项，请稍后刷新"
            } else "已同步 $remoteCount 款云端游戏" + if (localCount > 0) "，保留 $localCount 款内置样例" else ""
        } else {
            val error = parsed?.optString("error")?.takeIf { it.isNotBlank() } ?: "目录响应无法解析"
            "目录请求失败（可能超时或网络异常）：" + error +
                if (state.canPlay) "；保留当前可玩目录" else "；当前没有可玩项，请重试"
        } + (seedError?.let { "；内置样例载入失败：$it" } ?: "")
        _uiState.value = state.copy(
            catalogSyncing = false, catalogNotice = notice,
            banner = if (state.isPlaying) state.banner else notice,
        )
    }

    fun swipeGame(delta: Int) {
        val h = handleRef.get()
        if (h <= 0L) return
        bootWatchdogJob?.cancel()
        webPool.teardownActiveGame()
        GameWarsCoreJni.nativeSwipeGameJson(h, delta)
        refreshFromNative()
    }

    fun swipeClip(delta: Int) {
        val h = handleRef.get()
        if (h <= 0L || _uiState.value.isPlaying) return
        GameWarsCoreJni.nativeSwipeClipJson(h, delta)
        refreshFromNative()
    }

    fun enterPlay(fullCampaign: Boolean, expectedPublicationId: String? = null) {
        val requestedPublication = expectedPublicationId ?: _uiState.value.publicationId
        val h = handleRef.get()
        refreshFromNative()
        if (h <= 0L || !_uiState.value.canPlay) {
            showPlayError(if (h <= 0L) "游戏引擎尚未就绪，请重启后重试" else _uiState.value.catalogNotice)
            return
        }
        if (_uiState.value.publicationId != requestedPublication) {
            showPlayError("该游戏已不在当前目录，请重新选择游戏")
            return
        }
        bootWatchdogJob?.cancel()
        prewarmJob?.cancel()
        prewarmJob = null
        val raw = GameWarsCoreJni.nativeEnterPlayJson(h, fullCampaign)
        val envelope = runCatching { JSONObject(raw) }.getOrNull()
        val snap = envelope?.takeIf { it.optBoolean("ok") }?.optJSONObject("result")
        val ticket = parseTicket(snap?.optJSONObject("activeTicket"))
        if (ticket == null || ticket.publicationId.isEmpty()) {
            refreshFromNative()
            showPlayError(envelope?.optString("error")?.takeIf { it.isNotBlank() } ?: "当前没有可启动的游戏，请刷新目录")
            return
        }
        if (ticket.publicationId != requestedPublication) {
            GameWarsCoreJni.nativeExitPlaySessionJson(h, ticket.sessionId)
            refreshFromNative()
            showPlayError("目录已更新，请重新选择游戏")
            return
        }
        refreshFromNative(if (fullCampaign) "已启动完整战役（后台预下载已熔断）" else "正在直达爽点场景并注入承诺装备…")
        webPool.mountGame(ticket)
        bootWatchdogJob = viewModelScope.launch {
            delay(6_000)
            val cur = _uiState.value
            if (cur.isPlaying && cur.activeSessionId == ticket.sessionId && !cur.firstFrameReady) {
                handleBootFailure(ticket.sessionId, "首帧超时（6 秒未就绪）")
            }
        }
    }

    private fun showPlayError(reason: String) {
        _uiState.value = _uiState.value.copy(banner = reason)
        Toast.makeText(getApplication(), reason, Toast.LENGTH_LONG).show()
    }

    private fun markSessionReady(sessionId: String) {
        val h = handleRef.get()
        if (h <= 0L || sessionId.isEmpty() || _uiState.value.activeSessionId != sessionId) return
        val raw = GameWarsCoreJni.nativeMarkSessionReadyJson(h, sessionId)
        val stage = runCatching { JSONObject(raw).optJSONObject("result")?.optJSONObject("stage") }.getOrNull()
        if (stage?.optString("sessionId") == sessionId && stage.optBoolean("firstFrameReady")) {
            bootWatchdogJob?.cancel()
            refreshFromNative("首帧已就绪（0 黑屏切换完成）")
        }
    }

    private fun handleBootFailure(sessionId: String, reason: String) {
        if (sessionId.isEmpty() || (_uiState.value.activeSessionId != null && _uiState.value.activeSessionId != sessionId)) return
        bootWatchdogJob?.cancel()
        webPool.teardownActiveGame()
        val h = handleRef.get()
        if (h > 0L) GameWarsCoreJni.nativeExitPlaySessionJson(h, sessionId)
        refreshFromNative("游戏启动未完成（已退回短片流）：$reason")
        if (!_uiState.value.canPlay) {
            _uiState.value = _uiState.value.copy(catalogNotice = reason)
        }
        showPlayError(reason)
    }

    private fun handleRendererCrash(crashedSessionId: String?) {
        if (crashedSessionId.isNullOrEmpty()) return
        if (_uiState.value.activeSessionId == crashedSessionId) {
            bootWatchdogJob?.cancel()
        }
        val h = handleRef.get()
        if (h > 0L) GameWarsCoreJni.nativeExitPlaySessionJson(h, crashedSessionId)
        refreshFromNative("系统 WebView 渲染进程已安全隔离回收，可重新秒玩")
    }

    fun exitPlayToFeed() {
        bootWatchdogJob?.cancel()
        webPool.teardownActiveGame()
        val h = handleRef.get()
        if (h > 0L) GameWarsCoreJni.nativeExitPlayJson(h)
        refreshFromNative("已退回短片流并释放 WebGL 画布")
    }

    fun clearBlobCache() {
        viewModelScope.launch {
            val h = handleRef.get()
            if (h <= 0L) return@launch
            val removed = withContext(Dispatchers.IO) { GameWarsCoreJni.nativeClearCache(h) }
            if (removed >= 0) {
                refreshFromNative("已清理 $removed 个冷游戏块，账户永久存档 100% 保留")
            } else {
                refreshFromNative("缓存清理执行失败")
            }
        }
    }

    fun signOut() {
        bootWatchdogJob?.cancel()
        webPool.teardownActiveGame()
        viewModelScope.launch {
            val h = handleRef.get()
            if (h <= 0L) return@launch
            withContext(Dispatchers.IO) { GameWarsCoreJni.nativeSetBearerTokenJson(h, "", false) }
            refreshFromNative("已退出登录，切回独立本地访客存档命名空间")
        }
    }

    fun launchNAccountPkce(activityContext: Context) {
        val h = handleRef.get()
        if (h <= 0L) return
        val raw = GameWarsCoreJni.nativePkceStartJson(
            h,
            "https://auth.aiaimimi.com",
            "2E8a75FA90E6FDF52A56A62A6899F31e3311252fA57De7c05F861E7802EC2aCB",
            "gamewars://oauth/callback",
        )
        val url = runCatching {
            JSONObject(raw).optJSONObject("result")?.optString("authorizeUrl")
        }.getOrNull()?.takeIf { it.isNotEmpty() } ?: return
        CustomTabsIntent.Builder().build().launchUrl(activityContext, Uri.parse(url))
    }

    fun handleOAuthCallback(uri: Uri) {
        val callbackStr = uri.toString()
        if (!callbackStr.startsWith("gamewars://oauth/callback") &&
            !callbackStr.startsWith("https://auth.aiaimimi.com/oauth/mobile/gamewars/callback")
        ) {
            return
        }
        viewModelScope.launch {
            val h = handleRef.get()
            if (h <= 0L) return@launch
            val raw = withContext(Dispatchers.IO) {
                GameWarsCoreJni.nativeCompleteOAuthJson(h, callbackStr)
            }
            val parsed = runCatching { JSONObject(raw) }.getOrNull()
            if (parsed?.optBoolean("ok") == true) {
                val principal = parsed.optJSONObject("result")?.optString("principal").orEmpty()
                refreshFromNative("OAuth2 授权核验成功：$principal")
            } else {
                val err = parsed?.optString("error", "OAUTH_REJECTED").orEmpty()
                refreshFromNative("OAuth2 回调未通过安全核验：$err")
            }
        }
    }

    override fun onCleared() {
        bootWatchdogJob?.cancel()
        prewarmJob?.cancel()
        val oldHandle = handleRef.getAndSet(0L)
        webPool.destroy()
        if (oldHandle > 0L) {
            GameWarsCoreJni.nativeDestroy(oldHandle)
        }
        super.onCleared()
    }
}
