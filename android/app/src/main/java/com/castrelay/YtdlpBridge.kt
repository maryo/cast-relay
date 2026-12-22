package com.castrelay

import android.system.Os
import com.antonkarpenko.ffmpegkit.FFmpegKit
import com.yausername.youtubedl_android.YoutubeDL
import com.yausername.youtubedl_android.YoutubeDLRequest
import org.json.JSONArray
import java.io.File
import java.io.FileInputStream
import java.io.FileOutputStream
import java.io.InputStream
import java.net.InetAddress
import java.net.ServerSocket
import java.net.Socket
import java.net.URLDecoder
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicBoolean
import kotlin.concurrent.thread

/**
 * What the core asks the app for over HTTP on this device alone:
 * - GET /info?url=…: yt-dlp's JSON (-J), yt-dlp running in this app with
 *   its Python (youtubedl-android); CAST_RELAY_YTDLP_URL;
 * - POST /run (the arguments, JSON): FFmpeg run inside this app (FFmpegKit),
 *   its output as the answer; inside the app, as only there FFmpeg reaches
 *   the phone's encoders (MediaCodec needs Java); stopped when the core
 *   closes the connection; CAST_RELAY_FFMPEG_URL;
 * - POST /check (the arguments): "ok" when FFmpeg ran them through;
 * - POST /output (the arguments): what FFmpeg wrote (its help, say).
 */
class Bridge(private val cache: File, private val onBusy: (Boolean) -> Unit = {}) {
    private val server = ServerSocket(0, 16, InetAddress.getByName("127.0.0.1"))
    private val runs = Executors.newCachedThreadPool()
    /** FFmpeg runs streaming now (onBusy told when the first starts, the last ends). */
    private val streaming = java.util.concurrent.atomic.AtomicInteger(0)
    val url: String get() = "http://127.0.0.1:${server.localPort}"

    fun start() {
        thread(name = "bridge", isDaemon = true) {
            while (!server.isClosed) {
                val socket = try { server.accept() } catch (e: Exception) { break }
                thread(isDaemon = true) { try { answer(socket) } catch (e: Exception) { socket.close() } }
            }
        }
    }

    fun stop() = server.close()

    private fun answer(socket: Socket): Unit = socket.use { s ->
        val input = s.getInputStream()
        val head = readHead(input)
        val requestLine = head.firstOrNull() ?: return
        val path = requestLine.split(" ").getOrNull(1) ?: ""
        val length = head.firstNotNullOfOrNull { l ->
            l.takeIf { it.lowercase().startsWith("content-length:") }?.substringAfter(":")?.trim()?.toIntOrNull()
        } ?: 0
        val body = String(input.readNBytes(length))
        when {
            path.startsWith("/info?url=") -> info(s, URLDecoder.decode(path.removePrefix("/info?url="), "UTF-8"))
            path == "/run" -> run(s, args(body))
            path == "/output" -> reply(s, 200, FFmpegKit.executeWithArguments(args(body).toTypedArray()).output ?: "")
            path == "/check" -> {
                val session = FFmpegKit.executeWithArguments(args(body).toTypedArray())
                reply(s, 200, if (session.returnCode?.isValueSuccess == true) "ok" else (session.output ?: "failed"))
            }
            else -> reply(s, 404, "not found")
        }
    }

    private fun args(body: String): List<String> = JSONArray(body).let { a -> (0 until a.length()).map { a.getString(it) } }

    private fun info(s: Socket, video: String) {
        // first as yt-dlp on Windows goes without JavaScript (one client,
        // HLS formats: seconds); youtubedl-android gives it QuickJS, with
        // which it tries the web clients too and solves their challenges
        // (25 s on a Pixel 8a); the full way when that finds nothing
        val (code, text) = try {
            200 to ytdlp(video, "youtube:player_client=visionos")
        } catch (e: Exception) {
            try {
                200 to ytdlp(video, null)
            } catch (e: Exception) {
                500 to (e.message ?: e.toString())
            }
        }
        reply(s, code, text)
    }

    private fun ytdlp(video: String, extractorArgs: String?): String {
        val request = YoutubeDLRequest(video).apply {
            addOption("-J")
            addOption("--no-playlist")
            addOption("--no-warnings")
            // a cache kept (youtubedl-android runs yt-dlp without one unless
            // given)
            addOption("--cache-dir", File(cache, "yt-dlp").path)
            if (extractorArgs != null) addOption("--extractor-args", extractorArgs)
        }
        val out = YoutubeDL.getInstance().execute(request).out
        // nothing playable from that client: the full way
        if (extractorArgs != null && !out.contains("\"protocol\": \"m3u8") && !out.contains("\"protocol\":\"m3u8")) {
            throw IllegalStateException("no HLS formats")
        }
        return out
    }

    /** FFmpeg's output through a FIFO (it writes "pipe:" there) to the core. */
    private fun run(s: Socket, given: List<String>) {
        if (streaming.incrementAndGet() == 1) onBusy(true)
        try { stream(s, given) } finally { if (streaming.decrementAndGet() == 0) onBusy(false) }
    }

    private fun stream(s: Socket, given: List<String>) {
        val fifo = File(cache, "ffmpeg-${System.nanoTime()}.fifo")
        Os.mkfifo(fifo.path, "600".toInt(8))
        // -y: the FIFO is there already (FFmpeg won't write over a file without it)
        val args = listOf("-y") + given.map { if (it == "pipe:" || it == "pipe:1") fifo.path else it }
        val opened = AtomicBoolean(false)
        val session = FFmpegKit.executeWithArgumentsAsync(args.toTypedArray(), { done ->
            // ended (or failed) before opening it: the reader let go
            if (!opened.get()) {
                try { FileOutputStream(fifo).close() } catch (e: Exception) {}
            }
            if (done.returnCode?.isValueSuccess != true && done.returnCode?.isValueCancel != true) {
                done.output?.lines()?.filter { it.isNotBlank() }?.takeLast(3)?.forEach { RelayService.add("ffmpeg: $it") }
            }
        }, runs)
        val out = s.getOutputStream()
        try {
            FileInputStream(fifo).use { f ->
                opened.set(true)
                out.write("HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n".toByteArray())
                val buf = ByteArray(1 shl 16)
                while (true) {
                    val n = f.read(buf)
                    if (n < 0) break
                    out.write(buf, 0, n)
                }
                out.flush()
            }
        } catch (e: Exception) {
            // the core closed it (a seek, a stop)
        } finally {
            FFmpegKit.cancel(session.sessionId)
            fifo.delete()
        }
    }

    private fun reply(s: Socket, code: Int, text: String) {
        val bytes = text.toByteArray()
        val out = s.getOutputStream()
        out.write("HTTP/1.1 $code X\r\nContent-Length: ${bytes.size}\r\nConnection: close\r\n\r\n".toByteArray())
        out.write(bytes)
        out.flush()
    }

    private fun readHead(input: InputStream): List<String> {
        val lines = mutableListOf<String>()
        val line = StringBuilder()
        while (true) {
            val c = input.read()
            if (c < 0) break
            if (c == '\n'.code) {
                val l = line.toString().trimEnd('\r')
                if (l.isEmpty()) break
                lines += l
                line.clear()
            } else {
                line.append(c.toChar())
            }
        }
        return lines
    }
}
