package com.castrelay

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.net.wifi.WifiManager
import android.os.IBinder
import com.yausername.ffmpeg.FFmpeg
import com.yausername.youtubedl_android.YoutubeDL
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import java.io.File
import kotlin.concurrent.thread

/**
 * Cast Relay receiving casts: the core (libcastrelay.so, the same Rust
 * program as on Windows) run while the service is, with yt-dlp (see
 * YtdlpBridge) and FFmpeg from youtubedl-android; multicast let in (the
 * network's searches), the Wi-Fi kept on.
 */
class RelayService : Service() {
    companion object {
        val running = MutableStateFlow(false)
        private val _log = MutableStateFlow("")
        val log: StateFlow<String> get() = _log

        /** The log file (the last run's), besides the screen's. */
        var logFile: File? = null

        fun add(line: String) {
            val lines = (_log.value + line + "\n").lines().takeLast(300)
            _log.value = lines.joinToString("\n")
            logFile?.appendText(line + "\n")
        }

        fun start(context: Context) =
            context.startForegroundService(Intent(context, RelayService::class.java))

        fun stop(context: Context) = context.stopService(Intent(context, RelayService::class.java))

        /** The core's program. */
        fun core(context: Context) = File(context.applicationInfo.nativeLibraryDir, "libcastrelay.so")

        fun config(context: Context) = File(context.filesDir, "config.json")
    }

    private var process: Process? = null
    private var bridge: YtdlpBridge? = null
    private var multicast: WifiManager.MulticastLock? = null
    private var wifi: WifiManager.WifiLock? = null

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        startForeground(1, notification(), ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE)
        if (process != null) return START_STICKY
        running.value = true
        logFile = File(filesDir, "log.txt").apply { writeText("") }
        val wm = applicationContext.getSystemService(WIFI_SERVICE) as WifiManager
        multicast = wm.createMulticastLock("cast-relay").apply { setReferenceCounted(false); acquire() }
        @Suppress("DEPRECATION")
        wifi = wm.createWifiLock(WifiManager.WIFI_MODE_FULL_HIGH_PERF, "cast-relay").apply { acquire() }
        thread(name = "cast-relay") { run() }
        return START_STICKY
    }

    private fun run() {
        try {
            add("starting: yt-dlp and FFmpeg…")
            YoutubeDL.getInstance().init(applicationContext)
            FFmpeg.getInstance().init(applicationContext)
            // yt-dlp kept up to date (the one in the app ages; YouTube
            // changes), as on Windows
            try {
                val status = YoutubeDL.getInstance().updateYoutubeDL(applicationContext, YoutubeDL.UpdateChannel.STABLE)
                add("yt-dlp: $status (${YoutubeDL.getInstance().versionName(applicationContext)})")
            } catch (e: Exception) {
                add("yt-dlp not updated: ${e.message}")
            }
            val b = YtdlpBridge().also { it.start() }
            bridge = b
            val ffmpeg = File(applicationInfo.nativeLibraryDir, "libffmpeg.so")
            Settings.load(this).copy(ffmpeg = ffmpeg.path).save(this)
            // the phone's encoder tried (2 s of a test picture), for the log
            for (codec in listOf("h264", "hevc")) {
                val t = ProcessBuilder(
                    ffmpeg.path, "-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i", "testsrc2=s=1920x1080:r=30", "-t", "2",
                    "-c:v", "${codec}_mediacodec", "-ndk_codec", "1", "-pix_fmt", "nv12", "-b:v", "8000000", "-f", "null", "-",
                ).redirectErrorStream(true)
                t.environment()["LD_LIBRARY_PATH"] = ffmpegLibraries()
                val p = t.start()
                val out = p.inputStream.bufferedReader().readText().trim()
                add("encoder ${codec}_mediacodec: ${if (p.waitFor() == 0) "works" else out.lines().take(2).joinToString(" ")}")
            }
            val pb = ProcessBuilder(core(this).path, "--config", config(this).path, "receive")
                .redirectErrorStream(true)
            pb.environment().apply {
                put("CAST_RELAY_YTDLP_URL", b.url)
                put("TMPDIR", cacheDir.path)
                put("HOME", filesDir.path)
                // FFmpeg's libraries, as youtubedl-android unpacks them
                put("LD_LIBRARY_PATH", ffmpegLibraries())
            }
            val p = pb.start()
            process = p
            p.inputStream.bufferedReader().forEachLine { add(it) }
            add("stopped (${p.waitFor()})")
        } catch (e: Exception) {
            add("error: ${e.message}")
        } finally {
            running.value = false
            stopSelf()
        }
    }

    // FFmpeg's libraries and the C++ library it needs (in Python's package)
    private fun ffmpegLibraries(): String {
        val packages = File(noBackupFilesDir, "youtubedl-android/packages")
        return listOf(File(packages, "ffmpeg/usr/lib").path, File(packages, "python/usr/lib").path, applicationInfo.nativeLibraryDir)
            .joinToString(":")
    }

    override fun onDestroy() {
        process?.destroy()
        process = null
        bridge?.stop()
        multicast?.release()
        wifi?.release()
        running.value = false
        super.onDestroy()
    }

    private fun notification(): Notification {
        val nm = getSystemService(NotificationManager::class.java)
        nm.createNotificationChannel(NotificationChannel("relay", "Cast Relay", NotificationManager.IMPORTANCE_LOW))
        val open = PendingIntent.getActivity(this, 0, Intent(this, MainActivity::class.java), PendingIntent.FLAG_IMMUTABLE)
        return Notification.Builder(this, "relay")
            .setSmallIcon(R.drawable.ic_notification)
            .setContentTitle("Cast Relay")
            .setContentText(getString(R.string.receiving))
            .setContentIntent(open)
            .setOngoing(true)
            .build()
    }
}
