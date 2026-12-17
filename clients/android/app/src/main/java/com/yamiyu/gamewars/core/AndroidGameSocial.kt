package com.yamiyu.gamewars.core

import android.net.Uri
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import org.json.JSONObject

internal const val ASSET_LIBRARY_ORIGIN = "https://gamewars.aiaimimi.com"
private val publishedId = Regex("[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}", RegexOption.IGNORE_CASE)
internal fun isPublishedGame(id: String) = publishedId.matches(id)

data class AndroidGameCreator(val id: String, val displayName: String, val bio: String) {
    val label: String get() = displayName.ifBlank { "未设置昵称的作者" }
}

data class AndroidGameSocial(
    val gameId: String,
    val creator: AndroidGameCreator,
    val likeCount: Long,
    val bookmarkCount: Long,
    val liked: Boolean,
    val bookmarked: Boolean,
    val following: Boolean,
)

data class AndroidPublishedWork(val publicationId: String, val title: String, val summary: String)
data class AndroidWorksPage(
    val creator: AndroidGameCreator?,
    val items: List<AndroidPublishedWork>,
    val nextAfter: String?,
)

internal enum class GameSocialKind(val wire: String, val label: String) {
    Like("like", "喜欢"),
    Bookmark("bookmark", "收藏"),
    Follow("follow", "关注"),
}

internal fun gameLink(publicationId: String, slice: String? = null): String? {
    if (!isPublishedGame(publicationId)) return null
    // 分享参数属于商店的 fragment 路由，而不是 HTTP 查询参数。
    val route = buildString {
        append("games?publication=").append(Uri.encode(publicationId))
        if (!slice.isNullOrEmpty()) append("&slice=").append(Uri.encode(slice))
    }
    return Uri.parse(ASSET_LIBRARY_ORIGIN).buildUpon().path("/").encodedFragment(route).build().toString()
}

internal class AndroidSocialClient(private val handle: Long, private val authGeneration: Long) {
    private suspend fun call(op: String, args: JSONObject.() -> Unit = {}): JSONObject =
        withContext(Dispatchers.IO) {
            val command = JSONObject().put("op", op).apply(args)
            val result = JSONObject(GameWarsCoreJni.nativeSocialJson(handle, authGeneration, command.toString()))
            if (!result.getBoolean("ok")) error(result.getString("error"))
            result.getJSONObject("result")
        }

    suspend fun status(id: String) = call("status") { put("publication", id) }.social()

    suspend fun set(id: String, kind: GameSocialKind, enabled: Boolean) = call("set") {
        put("publication", id)
        put("kind", kind.wire)
        put("enabled", enabled)
    }.social()

    suspend fun creator(id: String, after: String?) = call("creator") {
        put("id", id)
        if (after != null) put("after", after)
    }.works()

    suspend fun library(kind: GameSocialKind, after: String?) = call("library") {
        put("kind", kind.wire)
        if (after != null) put("after", after)
    }.works()

    suspend fun ownCreator() = call("ownCreator").optJSONObject("creator")?.creator()

    suspend fun updateCreator(name: String, bio: String) = call("updateCreator") {
        put("displayName", name)
        put("bio", bio)
    }.getJSONObject("creator").creator()
}

private fun JSONObject.creator() = AndroidGameCreator(
    getString("id"), getString("displayName"), getString("bio"),
)

private fun JSONObject.social() = AndroidGameSocial(
    getString("gameId"),
    getJSONObject("creator").creator(),
    getLong("likeCount").also { check(it >= 0) },
    getLong("bookmarkCount").also { check(it >= 0) },
    optBoolean("liked"),
    optBoolean("bookmarked"),
    optBoolean("following"),
)

private fun JSONObject.works(): AndroidWorksPage {
    val items = getJSONArray("items")
    return AndroidWorksPage(
        optJSONObject("creator")?.creator(),
        List(items.length()) {
            val item = items.getJSONObject(it)
            AndroidPublishedWork(item.getString("publicationId"), item.getString("title"), item.getString("summary"))
        },
        if (isNull("nextAfter")) null else getString("nextAfter"),
    )
}
