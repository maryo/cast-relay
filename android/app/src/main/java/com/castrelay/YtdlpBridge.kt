package com.castrelay

import com.yausername.youtubedl_android.YoutubeDL
import com.yausername.youtubedl_android.YoutubeDLRequest
import java.net.InetAddress
import java.net.ServerSocket
import java.net.Socket
import java.net.URLDecoder
import kotlin.concurrent.thread

/**
 * yt-dlp for the core: it runs in this app (with its Python, see
 * youtubedl-android), the core asks it over HTTP on this device alone
 * (CAST_RELAY_YTDLP_URL): GET /info?url=… answers yt-dlp's JSON (-J).
 */
class YtdlpBridge {
    // IPv4's loopback, as the core asks (Android's default one may be ::1)
    private val server = ServerSocket(0, 8, InetAddress.getByName("127.0.0.1"))
    val url: String get() = "http://127.0.0.1:${server.localPort}"

    fun start() {
        thread(name = "ytdlp-bridge", isDaemon = true) {
            while (!server.isClosed) {
                val socket = try { server.accept() } catch (e: Exception) { break }
                thread(isDaemon = true) { answer(socket) }
            }
        }
    }

    fun stop() = server.close()

    private fun answer(socket: Socket): Unit = socket.use { s ->
        val line = s.getInputStream().bufferedReader().readLine() ?: return
        val path = line.split(" ").getOrNull(1) ?: ""
        val (code, body) = if (path.startsWith("/info?url=")) {
            val video = URLDecoder.decode(path.removePrefix("/info?url="), "UTF-8")
            try {
                val request = YoutubeDLRequest(video).apply {
                    addOption("-J")
                    addOption("--no-playlist")
                    addOption("--no-warnings")
                    // as on Windows, without JavaScript: YouTube's HLS
                    // formats (with it the web client's direct ones, which
                    // ffmpeg is refused, 403)
                    addOption("--no-js-runtimes")
                }
                val out = YoutubeDL.getInstance().execute(request).out
                // what yt-dlp gave, for the log: its formats' protocols
                try {
                    val formats = org.json.JSONObject(out).optJSONArray("formats")
                    val kinds = (0 until (formats?.length() ?: 0)).groupingBy { formats!!.getJSONObject(it).optString("protocol") }.eachCount()
                    RelayService.add("yt-dlp ${YoutubeDL.getInstance().version(null) ?: ""}: formats $kinds")
                } catch (e: Exception) {
                }
                200 to out
            } catch (e: Exception) {
                500 to (e.message ?: e.toString())
            }
        } else {
            404 to "not found"
        }
        val bytes = body.toByteArray()
        val out = s.getOutputStream()
        out.write("HTTP/1.1 $code X\r\nContent-Length: ${bytes.size}\r\nConnection: close\r\n\r\n".toByteArray())
        out.write(bytes)
        out.flush()
    }
}
