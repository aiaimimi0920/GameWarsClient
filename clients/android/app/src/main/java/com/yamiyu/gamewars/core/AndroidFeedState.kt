package com.yamiyu.gamewars.core

import org.json.JSONArray

data class AndroidClipOption(
    val index: Int,
    val title: String,
    val kind: String,
    val sliceId: String,
    val durationSec: Int,
    val loadoutTags: List<String>,
)

data class AndroidCatalogGame(
    val gameIndex: Int,
    val publicationId: String,
    val gameId: String,
    val slug: String,
    val title: String,
    val summary: String,
    val orientation: String,
    val totalClips: Int,
    val loadoutTags: List<String>,
)

data class AndroidFeedUiState(
    val title: String = "",
    val summary: String = "",
    val slug: String = "",
    val orientation: String = "portrait",
    val publicationId: String = "",
    val gameId: String = "",
    val entryPath: String = "index.html",
    val clipKind: String = "climaxSlice",
    val clipTitle: String = "",
    val clipPath: String = "",
    val clipUrl: String = "",
    val playableClipUri: String = "",
    val sliceId: String = "",
    val clipIndex: Int = 0,
    val totalClips: Int = 0,
    val clips: List<AndroidClipOption> = emptyList(),
    val loadoutTags: List<String> = emptyList(),
    val catalogGames: List<AndroidCatalogGame> = emptyList(),
    val gameIndex: Int = 0,
    val totalGames: Int = 0,
    val catalogSyncing: Boolean = true,
    val catalogNotice: String = "正在加载游戏目录…",
    val videoPausedByTap: Boolean = false,
    val likedGameIds: Set<String> = emptySet(),
    val bookmarkedGameIds: Set<String> = emptySet(),
    val social: AndroidGameSocial? = null,
    val socialError: String? = null,
    val socialBusy: Boolean = false,
    val isPlaying: Boolean = false,
    val activeSessionId: String? = null,
    val firstFrameReady: Boolean = false,
    val playIoLocked: Boolean = false,
    val cachedBlobCount: Int = 0,
    val permanentSaveCount: Int = 0,
    val saveNamespace: String = "guest",
    val principal: String? = null,
    val authGeneration: Long = 0L,
    val banner: String = "正在加载游戏目录…",
) {
    val canPlay: Boolean get() = totalGames > 0 && publicationId.isNotBlank() && gameId.isNotBlank()
    val isLocalSample: Boolean get() = publicationId.startsWith("local-")
    val isCurrentLiked: Boolean get() = social?.liked ?: (isLocalSample && gameId in likedGameIds)
    val isCurrentFollowed: Boolean get() = social?.following == true
    val isCurrentBookmarked: Boolean get() = social?.bookmarked ?: (isLocalSample && gameId in bookmarkedGameIds)
}

internal fun parseCatalog(array: JSONArray?): List<AndroidCatalogGame> =
    List(array?.length() ?: 0) { index ->
        val item = requireNotNull(array).getJSONObject(index)
        val tags = item.getJSONArray("loadoutTags")
        AndroidCatalogGame(
            gameIndex = item.getInt("gameIndex"),
            publicationId = item.getString("publicationId"),
            gameId = item.getString("gameId"),
            slug = item.getString("slug"),
            title = item.getString("title"),
            summary = item.getString("summary"),
            orientation = item.getString("orientation"),
            totalClips = item.getInt("totalClips"),
            loadoutTags = List(tags.length()) { tags.getString(it) },
        )
    }
