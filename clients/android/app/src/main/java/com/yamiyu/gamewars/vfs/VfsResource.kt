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

    fun verifyWindow(start: Long, end: Long, size: Long, expectedTag: String) {
        requireFrame(status == 206 && total == size && etag == expectedTag && etag.isNotEmpty())
        requireFrame(range == "bytes $start-$end/$size" && (data.size - offset).toLong() == end - start + 1)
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

    fun open(range: String = "", head: Boolean = false): VfsResource {
        // 普通 GET 首次直接取首窗，小文件不额外发 HEAD；显式 Range 先取得归一化区间。
        val full = range.isBlank()
        val header = if (head || !full) request(range, true) else request("bytes=0-${WINDOW - 1}", false)
        if (header.status >= 400) return header.empty()
        requireFrame(header.status == if (head && full) 200 else 206)
        val span = if (full) 0L until header.total else header.span()
        val length = span.last - span.first + 1
        if (head) return header.empty(length)
        val end = minOf(span.last, span.first + WINDOW - 1)
        val first = if (full) header else request("bytes=${span.first}-$end", false)
        if (first.status >= 400) return first.empty()
        first.verifyWindow(span.first, end, header.total, header.etag)
        return VfsResource(
            if (full) 200 else 206, header.type, if (full) null else header.range, header.etag, length,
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
