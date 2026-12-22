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
import android.os.Build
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
        /** Running, but not on a network served: waiting for one. */
        val waiting = MutableStateFlow(false)

        /** What a Wi-Fi is told by: its name when it has a password (WPA,
         * WPA2, WPA3: joined only knowing it too); without one its name and
         * its access point's address (BSSID), "name|aa:bb:…": weaker (the
         * address is sent to anyone near), better than nothing. Null: not
         * told (no location permission), not a Wi-Fi. */
        fun networkKey(c: android.net.NetworkCapabilities): String? {
            val w = c.transportInfo as? android.net.wifi.WifiInfo ?: return null
            val name = w.ssid?.removeSurrounding("\"") ?: return null
            if (name.isEmpty() || name == "<unknown ssid>") return null
            if (android.os.Build.VERSION.SDK_INT < 31) return null
            val open = w.currentSecurityType in setOf(
                android.net.wifi.WifiInfo.SECURITY_TYPE_OPEN,
                android.net.wifi.WifiInfo.SECURITY_TYPE_WEP,
                android.net.wifi.WifiInfo.SECURITY_TYPE_OWE,
                android.net.wifi.WifiInfo.SECURITY_TYPE_UNKNOWN,
            )
            if (!open) return name
            val bssid = w.bssid?.lowercase()?.takeIf { it != "02:00:00:00:00:00" } ?: return null
            return "$name|$bssid"
        }

        /** A network key's name; whether it has no password. */
        fun keyName(key: String) = key.substringBefore('|')
        fun keyOpen(key: String) = '|' in key

        /** Settings changed while running: the core takes them when restarted. */
        val restartPending = MutableStateFlow(false)

        /** The settings screen's defaults (as it shows a setting not
         * written), canonical as settingsNow has them. */
        private val UNSET = mapOf(
            "automatic_subtitles" to "false", "burn_in_subtitles" to "false", "prefer_original_audio" to "true",
            "volume_control" to "false", "max_height" to "1080", "max_rate_mbps" to "0", "source_height" to "1080",
            "preferred_audio_languages" to "[]", "preferred_subtitle_languages" to "[]", "audio_codec" to "ac3",
            "container" to "matroska", "label" to "", "log_level" to "info", "video_codec" to "h264",
            "video_encoder" to "MediaCodec",
        )

        /** The settings the core started with (see settingsNow). */
        private var startedWith: String? = null

        /** The settings as the core and the service read them: the core's
         * config (its keys sorted, an order changed no change) and the
         * networks served. */
        private fun settingsNow(context: Context): String {
            fun canon(v: Any?): String = when (v) {
                is org.json.JSONObject -> v.keys().asSequence().sorted().joinToString(",", "{", "}") { "$it:${canon(v.opt(it))}" }
                is org.json.JSONArray -> (0 until v.length()).joinToString(",", "[", "]") { canon(v.opt(it)) }
                else -> v.toString()
            }
            val f = config(context)
            val json = if (f.exists()) org.json.JSONObject(f.readText()) else org.json.JSONObject()
            // a setting at its default as one not written (set and set back
            // writes it: no change)
            for (key in json.keys().asSequence().toList()) {
                if (canon(json.opt(key)) == UNSET[key]) json.remove(key)
            }
            return canon(json) + AppSettings.networksChosen(context) + AppSettings.networks(context).sorted()
        }

        /** A setting changed: a restart offered while the core runs with
         * others than these (changed and changed back: none). */
        fun settingsChanged(context: Context) {
            restartPending.value = running.value && startedWith != null && settingsNow(context) != startedWith
        }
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

    // the networks served (AppSettings): the core stopped off them
    @Suppress("PLATFORM_CLASS_MAPPED_TO_KOTLIN")
    private val lock = java.lang.Object()
    @Volatile private var allowed = true
    @Volatile private var ending = false
    private var started = false
    @Volatile private var stoppedForNetwork = false
    private var networkCallback: android.net.ConnectivityManager.NetworkCallback? = null

    /** The Wi-Fi now: its name when it has a password (none: open, or no
     * Wi-Fi), told whenever it changes; served or not by that. */
    private fun watchNetworks() {
        val cm = getSystemService(android.net.ConnectivityManager::class.java)
        val wifis = mutableMapOf<android.net.Network, String?>()
        // as when started: changed, they apply at a restart (as the rest)
        val chosenNow = AppSettings.networksChosen(this)
        val served = AppSettings.networks(this)
        fun decide() {
            val now = wifis.values.filterNotNull()
            val ok = !chosenNow || now.any { it in served }
            if (ok == allowed) return
            add(if (ok) "on a network served (${now.joinToString()}): starting" else "not on a network served (on: ${now.joinToString().ifEmpty { "none told" }}): stopped until one")
            waiting.value = !ok
            synchronized(lock) {
                allowed = ok
                lock.notifyAll()
            }
            if (!ok) process?.let { stoppedForNetwork = true; it.destroy() }
            getSystemService(NotificationManager::class.java).notify(1, notification())
        }
        val cb = object : android.net.ConnectivityManager.NetworkCallback(FLAG_INCLUDE_LOCATION_INFO) {
            override fun onCapabilitiesChanged(n: android.net.Network, c: android.net.NetworkCapabilities) {
                // told without its name for a moment (Android does): the
                // name known kept; left only when lost
                synchronized(wifis) {
                    val key = networkKey(c)
                    if (key != null || n !in wifis) wifis[n] = key
                    decide()
                }
            }
            override fun onLost(n: android.net.Network) {
                synchronized(wifis) { wifis.remove(n); decide() }
            }
        }
        networkCallback = cb
        // networks chosen: waiting until the Wi-Fi is told (at once, when
        // on one; else no callback, and waiting it stays)
        val chosen = AppSettings.networksChosen(this)
        synchronized(lock) { allowed = !chosen }
        // said only when it lasts (the Wi-Fi is told in a moment, mostly:
        // no line flashing under the switch)
        if (chosen) android.os.Handler(android.os.Looper.getMainLooper()).postDelayed({ if (!allowed && !ending) waiting.value = true }, 2000)
        cm.registerNetworkCallback(
            android.net.NetworkRequest.Builder().addTransportType(android.net.NetworkCapabilities.TRANSPORT_WIFI).build(), cb)
    }

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        startForeground(1, notification(), ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE)
        // started already (started again: after an update and by hand, say)
        if (started) return START_STICKY
        started = true
        running.value = true
        restartPending.value = false
        startedWith = settingsNow(this)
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
            watchNetworks()
            // the core run while the network is allowed (stopped when not:
            // started again when it is); ended on its own: the service too
            while (true) {
                synchronized(lock) { while (!allowed && !ending) lock.wait() }
                if (ending) break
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
                // (its output cut off when stopped for the network)
                try { p.inputStream.bufferedReader().forEachLine { line ->
                    add(line)
                    // the local network refused (no permission): said what to do
                    if ("Operation not permitted" in line && Build.VERSION.SDK_INT >= 37 &&
                        checkSelfPermission("android.permission.ACCESS_LOCAL_NETWORK") != android.content.pm.PackageManager.PERMISSION_GRANTED) {
                        add(getString(R.string.local_network_log))
                    }
                } } catch (e: java.io.IOException) {
                    if (!stoppedForNetwork) throw e
                }
                add("stopped (${p.waitFor()})")
                process = null
                if (!stoppedForNetwork) break
                stoppedForNetwork = false
            }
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
        ending = true
        synchronized(lock) { lock.notifyAll() }
        networkCallback?.let { getSystemService(android.net.ConnectivityManager::class.java).unregisterNetworkCallback(it) }
        waiting.value = false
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
            .setContentText(getString(if (waiting.value) R.string.waiting_for_network else R.string.receiving))
            .setContentIntent(open)
            .setOngoing(true)
            .build()
    }
}
