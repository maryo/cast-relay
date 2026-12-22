package com.castrelay

import android.content.Context
import org.json.JSONObject

/**
 * What the app sets in the core's config.json (the rest the core's
 * defaults, kept as they are): FFmpeg, and a phone's defaults.
 */
data class Settings(val ffmpeg: String = "") {
    fun save(context: Context) {
        val file = RelayService.config(context)
        val json = if (file.exists()) JSONObject(file.readText()) else JSONObject()
        // a phone's processor: what plays smoothly (until its own encoder
        // is used): H.264 sources up to Full HD, x264's quicker preset
        if (!json.has("source_height")) json.put("source_height", 1080)
        if (!json.has("encoder_preset")) json.put("encoder_preset", "superfast")
        if (!json.has("container")) json.put("container", "matroska")
        // the phone's own encoder (MediaCodec), FFmpeg running inside the app
        if (!json.has("video_encoder")) json.put("video_encoder", "MediaCodec")
        // settings no longer read (a single device and its name: now every
        // device, named by the core)
        json.remove("device")
        json.remove("name")
        if (ffmpeg.isNotEmpty()) json.put("ffmpeg", ffmpeg)
        file.writeText(json.toString(2))
    }

    companion object {
        fun load(context: Context): Settings {
            val file = RelayService.config(context)
            if (!file.exists()) return Settings()
            val json = JSONObject(file.readText())
            return Settings(json.optString("ffmpeg"))
        }
    }
}

/** A device the core found: its name, address and UDN. */
data class Device(val name: String, val address: String, val udn: String)

/** The core's `devices` lines: "Name (Maker Model, 192.168.1.13, uuid:…)". */
fun parseDevices(lines: List<String>): List<Device> = lines.mapNotNull { line ->
    val open = line.lastIndexOf(" (")
    if (open < 0 || !line.endsWith(")")) return@mapNotNull null
    val parts = line.substring(open + 2, line.length - 1).split(", ")
    if (parts.size < 3) return@mapNotNull null
    Device(line.substring(0, open), parts[parts.size - 2], parts.last())
}
