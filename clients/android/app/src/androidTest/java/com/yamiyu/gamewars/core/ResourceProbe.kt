package com.yamiyu.gamewars.core

import android.app.Application
import android.content.Context
import android.os.Debug
import androidx.lifecycle.ViewModelProvider
import androidx.lifecycle.ViewModelStore
import com.yamiyu.gamewars.BuildConfig
import com.yamiyu.gamewars.vfs.VfsSource
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeout
import org.json.JSONObject
import java.io.File
import java.io.IOException
import java.security.MessageDigest
import kotlin.system.measureNanoTime

private const val PROBE_BYTES = 32 * 1024 * 1024

/** 每次 am instrument 新进程；首次预热专用块仓，后续只比较磁盘热读。 */
internal suspend fun verifyResources(context: Context): JSONObject {
    check(BuildConfig.CATALOG_FIXTURE && context.packageName == "com.yamiyu.gamewars.catalogfixture")
    val result = JSONObject()
    val dir = context.cacheDir.resolve("vfs-resource-probe")
    val handle = GameWarsCoreJni.nativeCreate(dir.absolutePath, 64L * 1024 * 1024, "android", catalogApiOrigin())
    check(handle > 0)
    try {
        val feed = JSONObject(GameWarsCoreJni.nativeSyncFeedJson(handle, "")).getJSONObject("result")
        check(feed.getInt("totalGames") == 20)
        check(feed.getJSONObject("currentGame").getString("publicationId") == "pub-probe-0")
        val source = VfsSource(handle, "pub-probe-0", "probe.bin", { true }, { error("意外撤销") })
        val header = checkNotNull(GameWarsCoreJni.nativeVfsResolveFramed(handle, "pub-probe-0", "probe.bin", "", true))
        val meta = JSONObject(String(header, 6, header.size - 6, Charsets.UTF_8))
        check(meta.getInt("totalSize") == PROBE_BYTES)
        result.put("hot", meta.getBoolean("fromDiskCache"))
        val digest = MessageDigest.getInstance("SHA-256")
        val scratch = ByteArray(32 * 1024)
        result.put("pssBeforeKiB", Debug.getPss())
        result.put("peakBeforeKiB", peakRssKiB())
        val start = System.nanoTime()
        val response = source.open()
        val stream = response.body
        result.put("openUs", (System.nanoTime() - start) / 1000)
        result.put("pssOpenKiB", Debug.getPss())
        check(response.status == 200 && response.length == PROBE_BYTES.toLong() && response.contentRange == null)
        check(stream.available() in 1..256 * 1024)
        var bytes = 0
        val read = measureNanoTime {
            stream.use {
                while (true) {
                    val n = it.read(scratch)
                    if (n == -1) break
                    check(n > 0)
                    bytes += n
                    digest.update(scratch, 0, n)
                }
            }
        }
        result.put("readDigestUs", read / 1000)
        result.put("peakAfterKiB", peakRssKiB())
        check(bytes == PROBE_BYTES)
        val sha = digest.digest().joinToString("") { "%02x".format(it) }
        check(sha == "e09320c5b00b34bb704802136c599a95b3996332ba84d7c7f21112b6231b6bd0")
        check(meta.getString("etag") == "\"${sha.take(32)}\"")
        result.put("sha256", sha)
        verifyRanges(handle, source)
    } finally {
        GameWarsCoreJni.nativeDestroy(handle)
    }

    withContext(Dispatchers.Main) {
        val store = ViewModelStore()
        try {
            val factory = ViewModelProvider.AndroidViewModelFactory(context.applicationContext as Application)
            val vm = ViewModelProvider(store, factory)[GameWarsAndroidViewModel::class.java]
            withTimeout(15_000) { vm.uiState.first { !it.catalogSyncing } }
            check(vm.uiState.value.publicationId == "pub-probe-0")
            val times = List(7) { i ->
                val id = if (i % 2 == 0) "pub-probe-19" else "pub-probe-0"
                measureNanoTime { check(vm.jumpToGame(id)) { "跳转失败：$id" } } / 1000
            }
            check(vm.uiState.value.publicationId == "pub-probe-19")
            result.put("jumpUs", org.json.JSONArray(times))
            result.put("jumpMedianUs", times.sorted()[3])
        } finally {
            store.clear()
        }
    }
    return result
}

private fun peakRssKiB(): Long = File("/proc/self/status").useLines { lines ->
    lines.first { it.startsWith("VmHWM:") }.substringAfter(':').trim().substringBefore(' ').toLong()
}

private fun verifyRanges(handle: Long, source: VfsSource) {
    val total = PROBE_BYTES.toLong()
    val head = source.open(head = true)
    check(head.status == 200 && head.length == total && head.body.read() == -1)
    val guard = ByteArray(8) { 42 }
    fun refill(tag: String = head.etag, size: Long = total, pos: Long = 7, len: Int = 8) =
        GameWarsCoreJni.nativeVfsReadWindow(handle, "pub-probe-0", "probe.bin", tag, size, pos, len, guard)
    check(refill(tag = "changed") == 412 && refill(size = total + 1) == 412)
    check(refill(pos = -1) == 400 && refill(len = 9) == 400 && refill(pos = Long.MAX_VALUE) == 400)
    check(guard.all { it == 42.toByte() })
    check(refill() == 206 && guard.indices.all { guard[it] == (it + 7).toByte() })
    val missing = VfsSource(handle, "pub-probe-0", "missing.bin", { true }, {}).open()
    check(missing.status == 404 && missing.length == 0L)
    for (header in listOf("bytes=-5", "bytes=${total - 5}-", "bytes=${total - 5}-$total")) {
        for (isHead in listOf(true, false)) {
            val suffix = source.open(header, isHead)
            check(suffix.status == 206 && suffix.length == 5L && suffix.etag == head.etag)
            check(suffix.contentRange == "bytes ${total - 5}-${total - 1}/$total")
            suffix.body.use {
                if (!isHead) for (value in 251..255) check(it.read() == value)
                check(it.read() == -1)
            }
        }
    }
    val partial = source.open("bytes=7-300011")
    check(partial.length == 300005L && partial.contentRange == "bytes 7-300011/$total")
    val data = partial.body.use { it.readBytes() }
    check(data.size == 300005 && data.indices.all { data[it] == (it + 7).toByte() })
    for (bad in listOf("bytes=$total-", "bytes=-0", "bytes=0-5,9-20")) {
        val rejected = source.open(bad)
        check(rejected.status == 416 && rejected.contentRange == "bytes */$total" && rejected.body.read() == -1)
    }
    var active = true
    val stream = VfsSource(handle, "pub-probe-0", "probe.bin", { active }, {}).open().body
    check(stream.read() == 0)
    active = false
    check(runCatching { stream.read() }.exceptionOrNull() is IOException)
    stream.close()
    active = true
    check(runCatching { stream.read() }.exceptionOrNull() is IOException)
    check(bundledClipUri("pub-probe-0", "clips/a.mp4").isEmpty())
    check(bundledClipUri("local-sky-blade-bastion", "../a.mp4").isEmpty())
    check(bundledClipUri("local-sky-blade-bastion", "clips/a.mp4") == "asset:///samples/sky-blade-bastion/clips/a.mp4")
}
