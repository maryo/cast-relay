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
import com.yausername.youtubedl_android.YoutubeDL
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import java.io.File
import kotlin.concurrent.thread

/**
 * Cast Relay receiving casts: the core (libcastrelay.so, the same Rust
 * program as on Windows) run while the service is, with yt-dlp (see
 * YtdlpBridge) and FFmpeg (FFmpegKit). Idle it only listens: multicast
 * let in (the apps' and devices' searches), the phone free to sleep
 * otherwise; while a video streams the Wi-Fi kept at full speed and the
 * processor awake (converting with the screen off).
 */
class RelayService : Service() {
    companion object {
        val running = MutableStateFlow(false)
        /** Settings changed while running: the core takes them when restarted. */
        val restartPending = MutableStateFlow(false)
        private val _log = MutableStateFlow("")
        val log: StateFlow<String> get() = _log

        /** The log file (the last run's), besides the screen's. */
        var logFile: File? = null

        private val utc = Regex("""^(\d{4}-\d\d-\d\d \d\d:\d\d:\d\d) UTC """)
        private val stamp = java.time.format.DateTimeFormatter.ofPattern("yyyy-MM-dd HH:mm:ss")

        /** In the phone's time: the core's (UTC, it knows no time zones
         * here) turned so, the app's own lines stamped. */
        private fun local(line: String): String {
            val m = utc.find(line)
            val time = if (m != null) {
                java.time.LocalDateTime.parse(m.groupValues[1], stamp).atZone(java.time.ZoneOffset.UTC)
                    .withZoneSameInstant(java.time.ZoneId.systemDefault()).format(stamp)
            } else {
                java.time.LocalDateTime.now().format(stamp)
            }
            return time + " " + (if (m != null) line.substring(m.range.last + 1) else line)
        }

        fun add(given: String) {
            val line = local(given)
            val lines = (_log.value + line + "\n").lines().takeLast(300)
            _log.value = lines.joinToString("\n")
            logFile?.let { f ->
                f.appendText(line + "\n")
                // rotated at 5 MB, as on Windows (a detailed log runs to tens
                // of MB a day; the phone runs for weeks): cast-relay.old.log kept
                if (f.length() > 5 * 1024 * 1024) f.renameTo(File(f.parentFile, "cast-relay.old.log"))
            }
        }

        fun start(context: Context) {
            AppSettings.setRunning(context, true)
            context.startForegroundService(Intent(context, RelayService::class.java))
        }

        /** Stopped by the user (not started again after an update). */
        fun stop(context: Context) {
            AppSettings.setRunning(context, false)
            context.stopService(Intent(context, RelayService::class.java))
        }

        /** Stopped and started again (the core reads its settings when it starts). */
        fun restart(context: Context) {
            context.stopService(Intent(context, RelayService::class.java))
            Thread {
                // the old core gone before the new one binds its ports
                while (running.value) Thread.sleep(100)
                Thread.sleep(500)
                start(context)
            }.start()
        }

        /** The core's program. */
        fun core(context: Context) = File(context.applicationInfo.nativeLibraryDir, "libcastrelay.so")

        fun config(context: Context) = File(context.filesDir, "config.json")
    }

    private var process: Process? = null
    private var bridge: Bridge? = null
    private var multicast: WifiManager.MulticastLock? = null
    private var wifi: WifiManager.WifiLock? = null
    private var awake: android.os.PowerManager.WakeLock? = null

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        startForeground(1, notification(), ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE)
        if (process != null) return START_STICKY
        running.value = true
        restartPending.value = false
        logFile = File(filesDir, "cast-relay.log").apply { writeText("") }
        val wm = applicationContext.getSystemService(WIFI_SERVICE) as WifiManager
        multicast = wm.createMulticastLock("cast-relay").apply { setReferenceCounted(false); acquire() }
        @Suppress("DEPRECATION")
        wifi = wm.createWifiLock(WifiManager.WIFI_MODE_FULL_HIGH_PERF, "cast-relay").apply { setReferenceCounted(false) }
        awake = getSystemService(android.os.PowerManager::class.java)
            .newWakeLock(android.os.PowerManager.PARTIAL_WAKE_LOCK, "cast-relay:streaming").apply { setReferenceCounted(false) }
        thread(name = "cast-relay") { run() }
        return START_STICKY
    }

    private fun run() {
        try {
            add("starting: yt-dlp and FFmpeg…")
            YoutubeDL.getInstance().init(applicationContext)
            // yt-dlp kept up to date (the one in the app ages; YouTube
            // changes), as on Windows
            try {
                val status = YoutubeDL.getInstance().updateYoutubeDL(applicationContext, YoutubeDL.UpdateChannel.STABLE)
                add("yt-dlp: $status (${YoutubeDL.getInstance().versionName(applicationContext)})")
            } catch (e: Exception) {
                add("yt-dlp not updated: ${e.message}")
            }
            val b = Bridge(cacheDir, ::streaming).also { it.start() }
            bridge = b
            add("bridge: ${b.url}")
            // FFmpeg runs inside the app (see Bridge): the config's name
            // only says so
            Settings.load(this).copy(ffmpeg = "ffmpeg").save(this)
            val pb = ProcessBuilder(core(this).path, "--config", config(this).path, "receive")
                .redirectErrorStream(true)
            pb.environment().apply {
                put("CAST_RELAY_YTDLP_URL", b.url)
                put("CAST_RELAY_FFMPEG_URL", b.url)
                // told apart from another Cast Relay offering the same TV
                put("CAST_RELAY_HOST_NAME", android.os.Build.MODEL)
                // the core ends when this app does (see main.rs)
                put("CAST_RELAY_EXIT_WITH_PARENT", "1")
                put("TMPDIR", cacheDir.path)
                put("HOME", filesDir.path)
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

    /** A video streaming (or the last one ended): the locks it needs held. */
    private fun streaming(on: Boolean) {
        if (on) {
            wifi?.acquire()
            // (at most a day: let go should anything go wrong)
            awake?.acquire(24 * 60 * 60 * 1000L)
        } else {
            wifi?.takeIf { it.isHeld }?.release()
            awake?.takeIf { it.isHeld }?.release()
        }
    }

    override fun onDestroy() {
        process?.destroy()
        process = null
        bridge?.stop()
        multicast?.release()
        streaming(false)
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
