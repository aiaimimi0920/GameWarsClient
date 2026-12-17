package com.yamiyu.gamewars.core

import android.app.Application
import android.content.res.AssetManager
import android.net.Uri
import com.yamiyu.gamewars.BuildConfig
import org.json.JSONObject
import java.io.File

/** 仅显式构建的独立验收包访问回环夹具；普通应用不读取测试配置。 */
internal fun catalogApiOrigin(): String =
    if (BuildConfig.CATALOG_FIXTURE) "http://127.0.0.1:18765" else ASSET_LIBRARY_ORIGIN

private val bundledSlugs = listOf("sky-blade-bastion", "neon-drift-circuit")

/** 仅本机已导入的白名单作品可从 APK 读取短片，远端目录不能指定本地 URI。 */
internal fun bundledClipUri(publicationId: String, clipPath: String): String {
    val slug = bundledSlugs.find { publicationId == "local-$it" } ?: return ""
    val parts = clipPath.split('/')
    if (parts.any { it.isBlank() || it == "." || it == ".." || '\\' in it }) return ""
    val builder = Uri.parse("asset:///samples").buildUpon().appendPath(slug)
    parts.forEach { builder.appendPath(it) }
    return builder.build().toString()
}

internal fun seedBundledSamples(app: Application, handle: Long): Int {
    if (BuildConfig.CATALOG_FIXTURE) {
        val setting = app.filesDir.resolve("catalog-fixture-samples")
        if (setting.isFile && !setting.readText().trim().toBooleanStrict()) return 0
    }
    val outRoot = app.filesDir.resolve("bundled_samples")
    val stampFile = outRoot.resolve(".bundle_stamp_v7")
    val forceRefresh = !stampFile.isFile
    var count = 0
    for (slug in bundledSlugs) {
        val targetDir = outRoot.resolve(slug)
        if (forceRefresh || !targetDir.resolve("gamewars.game.json").isFile) {
            copyAssetTree(app.assets, "samples/$slug", targetDir)
        }
        val result = JSONObject(GameWarsCoreJni.nativeImportSampleJson(handle, targetDir.absolutePath))
        check(result.optBoolean("ok")) { result.optString("error", "内置样例载入失败") }
        count += 1
    }
    stampFile.writeText("v7", Charsets.UTF_8)
    return count
}

private fun copyAssetTree(assets: AssetManager, assetPath: String, dest: File) {
    val children = assets.list(assetPath)
    if (children.isNullOrEmpty()) {
        dest.parentFile?.mkdirs()
        assets.open(assetPath).use { input ->
            dest.outputStream().use { output -> input.copyTo(output) }
        }
    } else {
        dest.mkdirs()
        for (child in children) copyAssetTree(assets, "$assetPath/$child", dest.resolve(child))
    }
}
