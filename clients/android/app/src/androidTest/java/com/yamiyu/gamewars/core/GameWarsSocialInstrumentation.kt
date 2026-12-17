package com.yamiyu.gamewars.core

import android.app.Activity
import android.app.Instrumentation
import android.os.Bundle
import kotlinx.coroutines.runBlocking
import org.json.JSONObject
import java.util.UUID

/** 仅测试 APK：经 adb reverse 访问回环上的独占 Worker 或只读资源夹具。 */
class GameWarsSocialInstrumentation : Instrumentation() {
    private lateinit var args: Bundle

    override fun onCreate(arguments: Bundle?) {
        super.onCreate(arguments)
        args = arguments ?: Bundle()
        start()
    }

    override fun onStart() {
        super.onStart()
        val result = Bundle()
        val resources = args.getString("probe") == "resources"
        try {
            if (resources) {
                val receipt = runBlocking { verifyResources(targetContext) }
                result.putString("stream", "\nGAMEWARS_RESOURCES_OK $receipt\n")
                finish(Activity.RESULT_OK, result)
                return
            }
            runBlocking { verifySocial() }
            result.putString("stream", "\nGAMEWARS_ANDROID_SOCIAL_OK\n")
            finish(Activity.RESULT_OK, result)
        } catch (error: Exception) {
            val label = if (resources) "GAMEWARS_RESOURCES_FAILED" else "GAMEWARS_ANDROID_SOCIAL_FAILED"
            result.putString("stream", "\n$label: ${error.message}\n")
            finish(Activity.RESULT_CANCELED, result)
        }
    }

    private suspend fun verifySocial() {
        val port = requireNotNull(args.getString("port")?.toIntOrNull())
        require(port in 1024..65535)
        val first = requireNotNull(args.getString("first"))
        val second = requireNotNull(args.getString("second"))
        val token = requireNotNull(args.getString("token"))
        val dir = targetContext.cacheDir.resolve("gamewars-social-test-${UUID.randomUUID()}")
        val handle = GameWarsCoreJni.nativeCreate(dir.absolutePath, 8L * 1024L * 1024L, "android", "http://127.0.0.1:$port")
        try {
            check(handle > 0) { "JNI engine could not start" }
            fun generation() = JSONObject(GameWarsCoreJni.nativeStatusJson(handle))
                .getJSONObject("result").getLong("authGeneration")
            val guest = AndroidSocialClient(handle, generation())
            val initial = guest.status(first)
            check(initial.likeCount == 0L && initial.bookmarkCount == 0L)
            check(guest.creator(initial.creator.id, null).items.size == 2)

            val login = JSONObject(GameWarsCoreJni.nativeSetBearerTokenJson(handle, token, true))
            check(login.getBoolean("ok")) { "Fixture login rejected" }
            val player = AndroidSocialClient(handle, generation())
            check(player.set(first, GameSocialKind.Like, true).liked)
            check(player.set(first, GameSocialKind.Like, true).likeCount == 1L)
            check(player.set(first, GameSocialKind.Bookmark, true).bookmarked)
            check(player.set(first, GameSocialKind.Follow, true).following)
            check(player.status(second).let { it.following && !it.liked })
            check(player.library(GameSocialKind.Like, null).items.single().publicationId == first)
            check(player.library(GameSocialKind.Bookmark, null).items.single().publicationId == first)
            check(player.library(GameSocialKind.Follow, null).items.size == 2)
            check(player.ownCreator() == null)
            check(player.updateCreator("安卓联调作者", "仅本地测试").displayName == "安卓联调作者")
            check(player.ownCreator()?.bio == "仅本地测试")
            check(player.set(first, GameSocialKind.Like, false).likeCount == 0L)
            check(gameLink(first, "second-slice")?.contains("#games?publication=$first&slice=second-slice") == true)

            GameWarsCoreJni.nativeSetBearerTokenJson(handle, "", false)
            check(runCatching { player.set(first, GameSocialKind.Bookmark, false) }.isFailure)
            check(AndroidSocialClient(handle, generation()).status(first).bookmarkCount == 1L)
        } finally {
            if (handle > 0) GameWarsCoreJni.nativeDestroy(handle)
            dir.deleteRecursively()
        }
    }
}
