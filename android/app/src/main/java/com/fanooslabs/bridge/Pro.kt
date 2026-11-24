package com.fanooslabs.bridge

/**
 * Free vs Pro limits. Licensing comes in the sales phase; until then everyone is on the
 * free plan, so the limits below can be tested.
 */
object Pro {
    val isPro: Boolean get() = Prefs.proUnlocked

    /** Browser (web) transfers on the free plan. */
    const val FREE_WEB_MAX_BYTES = 50L * 1024 * 1024
    val FREE_WEB_TYPES = setOf(
        "jpg", "jpeg", "png", "gif", "webp", "heic", "heif", "bmp",
        "pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "txt", "csv", "rtf", "odt", "ods",
    )

    /** Null when allowed, otherwise the reason ("size" or "type"). */
    fun webBlocked(name: String, size: Long): String? {
        if (isPro) return null
        val ext = name.substringAfterLast('.', "").lowercase()
        if (ext !in FREE_WEB_TYPES) return "type"
        if (size > FREE_WEB_MAX_BYTES) return "size"
        return null
    }
}
