package com.fanooslabs.bridge

import android.content.Context
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import org.json.JSONArray
import org.json.JSONObject
import java.io.File

/** Recent file transfers (newest first), kept on the phone for the Files screen. */
object TransferLog {
    data class Entry(
        val name: String,
        val size: Long,
        val incoming: Boolean,
        val ok: Boolean,
        val time: Long,
        val uri: String,
        val mime: String,
    )

    private const val MAX = 300
    private val _entries = MutableStateFlow<List<Entry>>(emptyList())
    val entries: StateFlow<List<Entry>> = _entries
    private var loaded = false

    private fun file(ctx: Context) = File(ctx.filesDir, "transfers.json")

    @Synchronized
    fun load(ctx: Context) {
        if (loaded) return
        loaded = true
        _entries.value = runCatching {
            val arr = JSONArray(file(ctx).readText())
            (0 until arr.length()).map { i ->
                val o = arr.getJSONObject(i)
                Entry(
                    o.optString("name"), o.optLong("size"), o.optBoolean("in"), o.optBoolean("ok"),
                    o.optLong("time"), o.optString("uri"), o.optString("mime"),
                )
            }
        }.getOrDefault(emptyList())
    }

    @Synchronized
    fun add(ctx: Context, e: Entry) {
        load(ctx)
        val list = (listOf(e) + _entries.value).take(MAX)
        _entries.value = list
        val arr = JSONArray()
        list.forEach {
            arr.put(
                JSONObject().put("name", it.name).put("size", it.size).put("in", it.incoming).put("ok", it.ok)
                    .put("time", it.time).put("uri", it.uri).put("mime", it.mime),
            )
        }
        runCatching { file(ctx).writeText(arr.toString()) }
    }

    @Synchronized
    fun clear(ctx: Context) {
        _entries.value = emptyList()
        runCatching { file(ctx).delete() }
    }
}
