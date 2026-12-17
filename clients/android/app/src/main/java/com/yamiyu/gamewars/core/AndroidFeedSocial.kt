package com.yamiyu.gamewars.core

import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock

/** 把发布和登录代际绑定到当前卡片；同一时刻只有一条卡片读/写在途。 */
internal class AndroidFeedSocial(
    private val scope: CoroutineScope,
    private val state: MutableStateFlow<AndroidFeedUiState>,
    private val client: (Long) -> AndroidSocialClient,
    private val notice: (String) -> Unit,
) {
    private var reader: Job? = null
    private val mutex = Mutex()

    private fun stillCurrent(snapshot: AndroidFeedUiState): Boolean = state.value.let {
        it.publicationId == snapshot.publicationId && it.authGeneration == snapshot.authGeneration
    }

    fun refresh() {
        reader?.cancel()
        val snapshot = state.value
        if (!isPublishedGame(snapshot.publicationId)) return
        reader = scope.launch {
            mutex.withLock {
                if (!stillCurrent(snapshot)) return@withLock
                try {
                    val result = client(snapshot.authGeneration).status(snapshot.publicationId)
                    check(result.gameId == snapshot.gameId)
                    if (stillCurrent(snapshot)) {
                        state.value = state.value.copy(social = result, socialError = null)
                    }
                } catch (e: CancellationException) {
                    throw e
                } catch (_: Exception) {
                    if (stillCurrent(snapshot)) {
                        state.value = state.value.copy(social = null, socialError = "互动暂不可用")
                    }
                }
            }
        }
    }

    fun toggle(kind: GameSocialKind, forceEnable: Boolean = false, onConfirmed: () -> Unit = {}) {
        val snapshot = state.value
        if (!isPublishedGame(snapshot.publicationId) || snapshot.socialBusy) return
        if (snapshot.principal == null) {
            notice("请先在主页登录 NAccount")
            return
        }
        val social = snapshot.social ?: run {
            refresh()
            notice("正在获取互动状态，请稍后再试")
            return
        }
        val previous = when (kind) {
            GameSocialKind.Like -> social.liked
            GameSocialKind.Bookmark -> social.bookmarked
            GameSocialKind.Follow -> social.following
        }
        if (forceEnable && previous) {
            onConfirmed()
            return
        }
        val enabled = forceEnable || !previous
        state.value = snapshot.copy(socialBusy = true)
        scope.launch {
            try {
                // 已点下的写独立于页面读；换页不会取消已发送的账户操作。
                mutex.withLock {
                    if (state.value.authGeneration != snapshot.authGeneration) return@withLock
                    val result = client(snapshot.authGeneration).set(snapshot.publicationId, kind, enabled)
                    check(result.gameId == snapshot.gameId)
                    if (stillCurrent(snapshot)) {
                        state.value = state.value.copy(social = result, socialError = null)
                        if (!state.value.isPlaying) onConfirmed()
                    }
                }
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                if (stillCurrent(snapshot)) {
                    notice(when {
                        e.message?.contains("CANNOT_FOLLOW_SELF") == true -> "不能关注自己"
                        e.message?.contains("(401)") == true -> "登录已失效，请重新登录"
                        else -> "${kind.label}未确认，请重试"
                    })
                    refresh()
                }
            } finally {
                state.value = state.value.copy(socialBusy = false)
            }
        }
    }
}
