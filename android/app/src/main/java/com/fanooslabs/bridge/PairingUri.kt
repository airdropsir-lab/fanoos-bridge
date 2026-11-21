package com.fanooslabs.bridge

import android.net.Uri

/** Contents of the QR code shown by the PC. See PROTOCOL.md. */
data class PairingUri(
    val hosts: List<String>,
    val port: Int,
    val fingerprint: String,
    val token: String,
    val pcName: String,
    val pcId: String,
) {
    companion object {
        private val HEX64 = Regex("^[0-9a-fA-F]{64}$")

        fun parse(text: String): PairingUri? {
            val uri = runCatching { Uri.parse(text.trim()) }.getOrNull() ?: return null
            if (uri.scheme != "fbridge" || uri.host != "pair") return null
            val fp = uri.getQueryParameter("fp") ?: return null
            if (!HEX64.matches(fp)) return null
            val token = uri.getQueryParameter("t")?.takeIf { it.isNotBlank() } ?: return null
            val port = uri.getQueryParameter("p")?.toIntOrNull()?.takeIf { it in 1..65535 } ?: return null
            val hosts = (uri.getQueryParameter("h") ?: "").split(',').map { it.trim() }.filter { it.isNotEmpty() }
            return PairingUri(
                hosts = hosts,
                port = port,
                fingerprint = fp.lowercase(),
                token = token,
                pcName = uri.getQueryParameter("n") ?: "PC",
                pcId = uri.getQueryParameter("id") ?: "",
            )
        }
    }
}
