package com.yamiyu.gamewars.vfs

import com.yamiyu.gamewars.core.GameWarsCoreJni
import org.json.JSONException
import org.json.JSONObject
import java.io.ByteArrayInputStream
import java.io.IOException
import java.io.InputStream
import java.nio.ByteBuffer

internal data class VfsResource(
    val status: Int,
    val contentType: String,
    val contentRange: String?,
    val etag: String,
    val length: Long,
    val body: InputStream,
)

private const val WINDOW = 256 * 1024
private val spanPattern = Regex("""bytes ([0-9]+)-([0-9]+)/([0-9]+)""")

private fun requireFrame(valid: Boolean) {
    if (!valid) throw IOException("Invalid VFS frame")
}

private class Frame(val data: ByteArray) {
    val status: Int
    val offset: Int
    val type: String
    val range: String?
    val etag: String
    val total: Long

    init {
        requireFrame(data.size >= 6)
        val buf = ByteBuffer.wrap(data)
        status = buf.short.toInt() and 0xffff
        val size = buf.int
        requireFrame(size in 1..data.size - 6)
        offset = 6 + size
        try {
            val meta = JSONObject(String(data, 6, size, Charsets.UTF_8))
            requireFrame(meta.getInt("status") == status)
            type = meta.getString("contentType")
            range = if (meta.isNull("contentRange")) null else meta.getString("contentRange")
            etag = meta.getString("etag")
            total = meta.getLong("totalSize")
            requireFrame(total in 0..32L * 1024 * 1024)
        } catch (e: JSONException) {
            throw IOException("Invalid VFS metadata", e)
        }
    }

    fun span(): LongRange {
        val fields = spanPattern.matchEntire(range.orEmpty())?.groupValues ?: throw IOException("Invalid VFS range")
        val start = fields[1].toLongOrNull() ?: throw IOException("Invalid VFS start")
        val end = fields[2].toLongOrNull() ?: throw IOException("Invalid VFS end")
        requireFrame(end in start until total && fields[3].toLongOrNull() == total)
        return start..end
    }

    fun empty(length: Long = 0): VfsResource {
        requireFrame(data.size == offset)
        return VfsResource(status, type, range, etag, length, ByteArrayInputStream(ByteArray(0)))
    }
}

/** 对外保持原始 200/206/HEAD 语义。窗口边界、后缀和越界都交由 Core 的 Range 解析器决定。 */
internal class VfsSource(
    private val handle: Long,
    private val publicationId: String,
    private val path: String,
    private val active: () -> Boolean,
    private val onRevoked: () -> Unit,
) {
    private fun checkActive() {
        if (!active()) throw IOException("VFS request cancelled")
    }

    private fun request(range: String, head: Boolean): Frame {
        checkActive()
        val data = GameWarsCoreJni.nativeVfsResolveFramed(handle, publicationId, path, range, head)
            ?: throw IOException("VFS unavailable")
        checkActive()
        return Frame(data)
    }

    private fun openFirstWindow(range: String, ifNoneMatch: String): Frame {
        checkActive()
        val data = if (ifNoneMatch.isBlank()) {
            GameWarsCoreJni.nativeVfsOpenFirstWindow(handle, publicationId, path, range)
        } else {
            GameWarsCoreJni.nativeVfsOpenFirstWindowConditional(
                handle, publicationId, path, range, ifNoneMatch,
            )
        } ?: throw IOException("VFS unavailable")
        checkActive()
        return Frame(data)
    }

    fun open(range: String = "", head: Boolean = false, ifNoneMatch: String = ""): VfsResource {
        val full = range.isBlank()
        if (head) {
            val header = request(range, true)
            if (header.status >= 400) return header.empty()
            requireFrame(header.status == if (full) 200 else 206)
            val span = if (full) 0L until header.total else header.span()
            return header.empty(span.last - span.first + 1)
        }
        // 普通 GET 与显式 Range 均在单次 JNI 内完成解析并支持 If-None-Match 304 零读盘快路径。
        val first = openFirstWindow(range, if (full) ifNoneMatch else "")
        if (first.status == 304 || first.status >= 400) return first.empty()
        requireFrame(first.status == if (full) 200 else 206)
        val span = if (full) 0L until first.total else first.span()
        val length = span.last - span.first + 1
        val firstLen = minOf(length, WINDOW.toLong())
        requireFrame(first.etag.isNotEmpty() && (first.data.size - first.offset).toLong() == firstLen)
        return VfsResource(
            if (full) 200 else 206, first.type, if (full) null else first.range, first.etag, length,
            WindowStream(first, span.first, span.last),
        )
    }

    private inner class WindowStream(
        first: Frame,
        private var position: Long,
        private val last: Long,
    ) : InputStream() {
        private val total = first.total
        private val etag = first.etag
        @Volatile private var window: ByteArray? = first.data
        private var cursor = first.offset
        private var limit = first.data.size

        private fun current(): ByteArray? {
            val data = window ?: throw IOException("Stream closed")
            checkActive()
            if (position > last) return null
            if (cursor < limit) return data
            val length = minOf(last - position + 1, WINDOW.toLong()).toInt()
            val status = GameWarsCoreJni.nativeVfsReadWindow(
                handle, publicationId, path, etag, total, position, length, data,
            )
            checkActive()
            if (window == null) throw IOException("Stream closed")
            if (status != 206) {
                close()
                if (status == 410) onRevoked()
                throw IOException("VFS window failed: HTTP $status")
            }
            cursor = 0
            limit = length
            return data
        }

        override fun read(): Int {
            val data = current() ?: return -1
            position++
            return data[cursor++].toInt() and 0xff
        }

        override fun read(b: ByteArray, off: Int, len: Int): Int {
            if (off < 0 || len < 0 || len > b.size - off) throw IndexOutOfBoundsException()
            if (len == 0) return 0
            val data = current() ?: return -1
            val n = minOf(len, limit - cursor)
            data.copyInto(b, off, cursor, cursor + n)
            cursor += n
            position += n
            return n
        }

        override fun available(): Int = if (window == null) 0 else limit - cursor

        override fun close() {
            window = null
        }
    }
}
