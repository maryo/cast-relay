package com.castrelay

import android.app.LocaleManager
import android.content.Context
import android.os.Build
import android.os.LocaleList
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectDragGesturesAfterLongPress
import androidx.compose.ui.zIndex
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.boundsInParent
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Add
import androidx.compose.material.icons.filled.Close
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import org.json.JSONArray
import org.json.JSONObject
import java.text.Collator
import java.util.Locale

/**
 * The core's config.json as the settings screen edits it: each change
 * saved at once (the core reads it when it starts: restarted to apply).
 */
class Config(private val context: Context) {
    private val file = RelayService.config(context)
    val json: JSONObject = if (file.exists()) JSONObject(file.readText()) else JSONObject()

    fun string(key: String, default: String = "") = json.optString(key, default)
    fun int(key: String, default: Int) = json.optInt(key, default)
    fun bool(key: String, default: Boolean) = json.optBoolean(key, default)
    fun list(key: String): List<String>? =
        json.optJSONArray(key)?.let { a -> (0 until a.length()).map { a.getString(it) } }

    fun set(key: String, value: Any?) {
        when (value) {
            null -> json.remove(key)
            is List<*> -> json.put(key, JSONArray(value))
            else -> json.put(key, value)
        }
        file.writeText(json.toString(2))
    }
}

/** The heights offered for the device and the download, as on Windows. */
private val heights = listOf(720 to "HD (1280 × 720)", 1080 to "Full HD (1920 × 1080)", 1440 to "QHD (2560 × 1440)", 2160 to "4K (3840 × 2160)")

/** A language's name as the phone says it ("cs": "čeština"), capitalised. */
fun languageName(code: String): String =
    Locale.forLanguageTag(code).getDisplayLanguage(Locale.getDefault()).replaceFirstChar { it.titlecase(Locale.getDefault()) }

/** The languages to add: ISO 639-1 (those with a name), the phone's and
 * English first, the rest by name. */
private val languages: List<String>
    get() {
        val c = Collator.getInstance()
        val named = Locale.getISOLanguages().filter { languageName(it).isNotBlank() && languageName(it) != it }
        val first = listOf(Locale.getDefault().language, "en").distinct().filter { it in named }
        return first + (named - first.toSet()).sortedWith { a, b -> c.compare(languageName(a), languageName(b)) }
    }

/** Between a heading and its choices, and between the choices. */
private val groupSpacing = 12.dp

/** One tab of the settings: 0 playing, 1 advanced. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun SettingsTab(page: Int, modifier: Modifier = Modifier) {
    val context = LocalContext.current
    val config = remember { Config(context) }
    // each change shown at once (the JSON isn't observable)
    var changes by remember { mutableStateOf(0) }
    val running by RelayService.running.collectAsState()
    fun set(key: String, value: Any?) {
        config.set(key, value)
        changes++
        RelayService.settingsChanged(context)
    }
    var devices by remember { mutableStateOf<List<Device>?>(null) }
    LaunchedEffect(Unit) {
        devices = withContext(Dispatchers.IO) { findDevices(context) }
    }

    // kept across the redraw after each change (else back at the top)
    val scroll = rememberScrollState()
    run {
        key(changes) {
            Column(modifier.verticalScroll(scroll).padding(16.dp), verticalArrangement = Arrangement.spacedBy(20.dp)) {
                if (page == 0) {
                // the devices: all, or those ticked
                val chosen = config.list("devices")
                // the heading and its choices together, as the networks'
                Column(verticalArrangement = Arrangement.spacedBy(groupSpacing)) {
                Text(stringResource(R.string.devices), style = MaterialTheme.typography.bodyLarge)
                Choice(stringResource(R.string.all_devices), chosen == null) { set("devices", null) }
                Choice(stringResource(R.string.chosen_devices), chosen != null) { if (chosen == null) set("devices", emptyList<String>()) }
                if (chosen != null) {
                    val found = devices
                    if (found == null) Text(stringResource(R.string.looking), Modifier.padding(start = 48.dp))
                    val rows = (found.orEmpty().map { it.udn to "${it.name} (${it.address})" } +
                        chosen.filter { c -> found.orEmpty().none { it.udn.equals(c, true) } }.map { it to "$it (${context.getString(R.string.not_found)})" })
                    rows.forEach { (udn, label) ->
                        Row(Modifier.padding(start = 36.dp).fillMaxWidth().clickable {
                            set("devices", if (chosen.any { it.equals(udn, true) }) chosen.filterNot { it.equals(udn, true) } else chosen + udn)
                        }, verticalAlignment = Alignment.CenterVertically) {
                            Checkbox(checked = chosen.any { it.equals(udn, true) }, onCheckedChange = null)
                            Text(label, Modifier.padding(start = 8.dp))
                        }
                    }
                }
                }
                Pick(stringResource(R.string.device_resolution), heights, config.int("max_height", 1080)) { set("max_height", it) }
                Pick(stringResource(R.string.highest_quality), heights, config.int("source_height", 1080)) { set("source_height", it) }
                Switch(stringResource(R.string.original_audio), config.bool("prefer_original_audio", true)) { set("prefer_original_audio", it) }
                Languages(stringResource(R.string.more_audio), config.list("preferred_audio_languages").orEmpty()) { set("preferred_audio_languages", it) }
                Languages(stringResource(R.string.subtitles), config.list("preferred_subtitle_languages").orEmpty()) { set("preferred_subtitle_languages", it) }
                Switch(stringResource(R.string.automatic_subtitles), config.bool("automatic_subtitles", false)) { set("automatic_subtitles", it) }
                Switch(stringResource(R.string.burn_in), config.bool("burn_in_subtitles", false)) { set("burn_in_subtitles", it) }
                Pick(stringResource(R.string.format), listOf("matroska" to "Matroska", "mpegts" to "MPEG-TS"), config.string("container", "matroska")) { set("container", it) }
                Pick(stringResource(R.string.video_codec), listOf("h264" to "H.264", "hevc" to "HEVC (H.265)"), config.string("video_codec", "h264")) { set("video_codec", it) }
                Pick(stringResource(R.string.audio_codec), listOf("ac3" to "AC-3 (Dolby Digital)", "aac" to "AAC"), config.string("audio_codec", "ac3")) { set("audio_codec", it) }
                Switch(stringResource(R.string.volume_control), config.bool("volume_control", false)) { set("volume_control", it) }

                } else {
                LanguagePick()
                Networks()
                var atBoot by remember { mutableStateOf(AppSettings.startAtBoot(context)) }
                Switch(stringResource(R.string.start_at_boot), atBoot) { atBoot = it; AppSettings.setStartAtBoot(context, it) }
                Pick(
                    stringResource(R.string.converted_by),
                    listOf("MediaCodec" to context.getString(R.string.phone_encoder), "cpu" to context.getString(R.string.processor)),
                    config.string("video_encoder", "MediaCodec"),
                ) { set("video_encoder", it) }
                Pick(
                    stringResource(R.string.data_rate),
                    listOf(0 to context.getString(R.string.automatic), 25 to "25 Mbit/s", 15 to "15 Mbit/s", 8 to "8 Mbit/s"),
                    config.int("max_rate_mbps", 0),
                ) { set("max_rate_mbps", it) }
                Pick(
                    stringResource(R.string.log_level),
                    listOf("error" to context.getString(R.string.log_errors), "info" to context.getString(R.string.log_normal), "debug" to context.getString(R.string.log_detailed)),
                    config.string("log_level", "info"),
                ) { set("log_level", it) }
                var label by remember { mutableStateOf(config.string("label")) }
                OutlinedTextField(
                    value = label,
                    onValueChange = { label = it; set("label", it.trim()) },
                    label = { Text(stringResource(R.string.name)) },
                    placeholder = { Text(Build.MODEL) },
                    supportingText = { Text(stringResource(R.string.name_help, label.ifBlank { Build.MODEL })) },
                    singleLine = true,
                    modifier = Modifier.fillMaxWidth(),
                )
                Licenses()
                }
            }
        }
    }
}

/** The devices the core finds (its `devices`). */
fun findDevices(context: Context): List<Device> = try {
    val p = ProcessBuilder(RelayService.core(context).path, "--config", RelayService.config(context).path, "devices")
        .redirectErrorStream(true)
        .apply { environment()["TMPDIR"] = context.cacheDir.path; environment()["HOME"] = context.filesDir.path }
        .start()
    parseDevices(p.inputStream.bufferedReader().readLines())
} catch (e: Exception) {
    emptyList()
}

@Composable
private fun Choice(text: String, selected: Boolean, onSelect: () -> Unit) {
    Row(Modifier.fillMaxWidth().selectable(selected = selected, onClick = onSelect), verticalAlignment = Alignment.CenterVertically) {
        RadioButton(selected = selected, onClick = null)
        Text(text, Modifier.padding(start = 8.dp))
    }
}

@Composable
private fun Switch(text: String, checked: Boolean, onChange: (Boolean) -> Unit) {
    Row(Modifier.fillMaxWidth().clickable { onChange(!checked) }, verticalAlignment = Alignment.CenterVertically) {
        Text(text, Modifier.weight(1f))
        androidx.compose.material3.Switch(checked = checked, onCheckedChange = null)
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun <T> Pick(label: String, options: List<Pair<T, String>>, current: T, onPick: (T) -> Unit) {
    var open by remember { mutableStateOf(false) }
    ExposedDropdownMenuBox(expanded = open, onExpandedChange = { open = it }) {
        OutlinedTextField(
            value = options.find { it.first == current }?.second ?: current.toString(),
            onValueChange = {},
            readOnly = true,
            label = { Text(label) },
            trailingIcon = { ExposedDropdownMenuDefaults.TrailingIcon(open) },
            modifier = Modifier.menuAnchor(ExposedDropdownMenuAnchorType.PrimaryNotEditable).fillMaxWidth(),
        )
        ExposedDropdownMenu(expanded = open, onDismissRequest = { open = false }) {
            options.forEach { (value, text) ->
                DropdownMenuItem(text = { Text(text) }, onClick = { onPick(value); open = false })
            }
        }
    }
}

/** Languages in their order, each removable, more added from a list. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun Languages(label: String, given: List<String>, onChange: (List<String>) -> Unit) {
    // an empty one added by an earlier version: dropped
    val codes = given.filter { it.isNotBlank() }
    var adding by remember { mutableStateOf(false) }
    // reordered by dragging (held, then moved): the order while dragging
    // kept here, saved when let go
    var order by remember(codes) { mutableStateOf(codes) }
    var dragged by remember { mutableStateOf<String?>(null) }
    var offset by remember { mutableStateOf(Offset.Zero) }
    val bounds = remember { mutableStateMapOf<String, Rect>() }
    Column {
        // the heading, adding on its right (in line with the switches)
        Row(Modifier.fillMaxWidth().padding(bottom = 8.dp), verticalAlignment = Alignment.CenterVertically) {
            Text(label, style = MaterialTheme.typography.bodyLarge, modifier = Modifier.weight(1f))
            FilledTonalButton(onClick = { adding = true }, contentPadding = PaddingValues(start = 12.dp, end = 16.dp)) {
                Icon(Icons.Default.Add, null, Modifier.size(18.dp))
                Spacer(Modifier.width(8.dp))
                Text(stringResource(R.string.add_language))
            }
        }
        FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            order.forEach { code ->
                key(code) {
                    val moving = dragged == code
                    InputChip(
                        modifier = Modifier
                            .height(44.dp)
                            .onGloballyPositioned { bounds[code] = it.boundsInParent() }
                            .zIndex(if (moving) 1f else 0f)
                            .graphicsLayer {
                                if (moving) {
                                    translationX = offset.x
                                    translationY = offset.y
                                }
                            }
                            .pointerInput(code) {
                                detectDragGesturesAfterLongPress(
                                    onDragStart = { dragged = code; offset = Offset.Zero },
                                    onDrag = { change, d ->
                                        change.consume()
                                        offset += d
                                        val from = bounds[code] ?: return@detectDragGesturesAfterLongPress
                                        val at = from.center + offset
                                        val target = bounds.entries.firstOrNull { it.key != code && it.key in order && it.value.contains(at) }
                                        if (target != null) {
                                            // moved there: its offset from its new place
                                            order = order.toMutableList().apply { remove(code); add(order.indexOf(target.key), code) }
                                            offset += from.topLeft - target.value.topLeft
                                        }
                                    },
                                    onDragEnd = { dragged = null; offset = Offset.Zero; if (order != codes) onChange(order) },
                                    onDragCancel = { dragged = null; offset = Offset.Zero; order = codes },
                                )
                            },
                        selected = moving,
                        onClick = {},
                        // the label as bright as the rest (not dimmed: it isn't off)
                        colors = InputChipDefaults.inputChipColors(
                            labelColor = MaterialTheme.colorScheme.onSurface,
                            trailingIconColor = MaterialTheme.colorScheme.onSurface,
                        ),
                        label = { Text(languageName(code)) },
                        trailingIcon = {
                            Icon(Icons.Default.Close, stringResource(R.string.remove), Modifier.size(18.dp).clickable { onChange(codes - code) })
                        },
                    )
                }
            }
        }
    }
    if (adding) {
        var query by remember { mutableStateOf("") }
        AlertDialog(
            onDismissRequest = { adding = false },
            confirmButton = {},
            dismissButton = { TextButton(onClick = { adding = false }) { Text(stringResource(R.string.cancel)) } },
            title = { Text(stringResource(R.string.add_language)) },
            text = {
                Column {
                    OutlinedTextField(
                        value = query,
                        onValueChange = { query = it },
                        singleLine = true,
                        placeholder = { Text(stringResource(R.string.search)) },
                        modifier = Modifier.fillMaxWidth().padding(bottom = 12.dp),
                    )
                    val all = remember { languages }
                    val shown = all.filter { it !in codes && fold(languageName(it)).contains(fold(query)) }
                    Column(Modifier.heightIn(max = 360.dp).verticalScroll(rememberScrollState())) {
                        val likely = listOf(Locale.getDefault().language, "en")
                        shown.forEachIndexed { i, code ->
                            Text(languageName(code), Modifier.fillMaxWidth().clickable { onChange(codes + code); adding = false }.padding(vertical = 10.dp))
                            // the phone's and English apart from the rest
                            if (query.isBlank() && code in likely && shown.getOrNull(i + 1)?.let { it !in likely } == true) HorizontalDivider()
                        }
                    }
                }
            },
        )
    }
}

/** Without diacritics and case: "nem" finds "Němčina". */
private fun fold(s: String) = java.text.Normalizer.normalize(s, java.text.Normalizer.Form.NFD).replace(Regex("\\p{M}"), "").lowercase()

/** The app's language: as the phone's (Android's per-app language). */
@Composable
private fun LanguagePick() {
    val context = LocalContext.current
    if (Build.VERSION.SDK_INT < 33) return
    val manager = context.getSystemService(LocaleManager::class.java)
    val current = manager.applicationLocales.takeIf { !it.isEmpty }?.get(0)?.language ?: ""
    Pick(
        stringResource(R.string.language),
        listOf("" to context.getString(R.string.as_the_phone), "cs" to "Čeština", "en" to "English"),
        current,
    ) { manager.applicationLocales = if (it.isEmpty()) LocaleList.getEmptyLocaleList() else LocaleList.forLanguageTags(it) }
}

/** The version and the licences (the GPL's: shown in the app). */
@Composable
private fun Licenses() {
    val context = LocalContext.current
    var open by remember { mutableStateOf(false) }
    val version = remember { context.packageManager.getPackageInfo(context.packageName, 0).versionName }
    Row(verticalAlignment = Alignment.CenterVertically) {
        Text("Cast Relay $version", Modifier.weight(1f), style = MaterialTheme.typography.bodyMedium)
        TextButton(onClick = { open = true }) { Text(stringResource(R.string.licenses)) }
    }
    if (open) {
        val text = remember { context.assets.open("licenses.txt").bufferedReader().readText() }
        AlertDialog(
            onDismissRequest = { open = false },
            confirmButton = { TextButton(onClick = { open = false }) { Text(stringResource(R.string.close)) } },
            title = { Text(stringResource(R.string.licenses)) },
            text = {
                Text(
                    text,
                    Modifier.verticalScroll(rememberScrollState()),
                    style = MaterialTheme.typography.bodySmall,
                    fontFamily = androidx.compose.ui.text.font.FontFamily.Monospace,
                )
            },
        )
    }
}

/**
 * The networks served: all, or the Wi-Fis ticked (by name, each with a
 * password). Telling the Wi-Fi's name to an app in the background takes
 * the location permission, all the time: asked when chosen.
 */
@Composable
private fun Networks() {
    val context = LocalContext.current
    val running by RelayService.running.collectAsState()
    var chosen by remember { mutableStateOf(AppSettings.networksChosen(context)) }
    var names by remember { mutableStateOf(AppSettings.networks(context)) }
    fun granted(p: String) = context.checkSelfPermission(p) == android.content.pm.PackageManager.PERMISSION_GRANTED
    var location by remember { mutableStateOf(granted(android.Manifest.permission.ACCESS_FINE_LOCATION)) }
    var always by remember { mutableStateOf(granted(android.Manifest.permission.ACCESS_BACKGROUND_LOCATION)) }
    // the background one asked after the other (Android asks them apart)
    val askAlways = androidx.activity.compose.rememberLauncherForActivityResult(
        androidx.activity.result.contract.ActivityResultContracts.RequestPermission()
    ) { always = it }
    val askLocation = androidx.activity.compose.rememberLauncherForActivityResult(
        androidx.activity.result.contract.ActivityResultContracts.RequestMultiplePermissions()
    ) { r ->
        location = r[android.Manifest.permission.ACCESS_FINE_LOCATION] == true
        if (location && !always) askAlways.launch(android.Manifest.permission.ACCESS_BACKGROUND_LOCATION)
    }
    fun request() {
        if (!location) askLocation.launch(arrayOf(android.Manifest.permission.ACCESS_FINE_LOCATION, android.Manifest.permission.ACCESS_COARSE_LOCATION))
        else if (!always) askAlways.launch(android.Manifest.permission.ACCESS_BACKGROUND_LOCATION)
    }
    // why the location, said before Android asks
    var explaining by remember { mutableStateOf(false) }
    fun ask() { if (!location || !always) explaining = true }
    if (explaining) {
        AlertDialog(
            onDismissRequest = { explaining = false },
            title = { Text(stringResource(R.string.why_location_title)) },
            text = { Text(stringResource(R.string.why_location)) },
            confirmButton = { TextButton(onClick = { explaining = false; request() }) { Text(stringResource(R.string.go_on)) } },
            dismissButton = { TextButton(onClick = { explaining = false }) { Text(stringResource(R.string.cancel)) } },
        )
    }
    // the Wi-Fi now (its name told while this screen shows)
    var current by remember { mutableStateOf<String?>(null) }
    var onWifi by remember { mutableStateOf(false) }
    DisposableEffect(location) {
        val cm = context.getSystemService(android.net.ConnectivityManager::class.java)
        val cb = object : android.net.ConnectivityManager.NetworkCallback(FLAG_INCLUDE_LOCATION_INFO) {
            override fun onCapabilitiesChanged(n: android.net.Network, c: android.net.NetworkCapabilities) {
                onWifi = true
                current = RelayService.networkKey(c)
            }
            override fun onLost(n: android.net.Network) { onWifi = false; current = null }
        }
        cm.registerNetworkCallback(android.net.NetworkRequest.Builder().addTransportType(android.net.NetworkCapabilities.TRANSPORT_WIFI).build(), cb)
        onDispose { cm.unregisterNetworkCallback(cb) }
    }
    fun changed() = RelayService.settingsChanged(context)
    // chosen before the Wi-Fi was told (no location yet): the one on now
    // ticked once it is, none being ticked
    LaunchedEffect(chosen, current) {
        val now = current
        if (chosen && names.isEmpty() && now != null) {
            names = setOf(now)
            AppSettings.setNetworks(context, names)
            changed()
        }
    }

    Column(verticalArrangement = Arrangement.spacedBy(groupSpacing)) {
        Text(stringResource(R.string.networks), style = MaterialTheme.typography.bodyLarge)
        Choice(stringResource(R.string.all_networks), !chosen) { chosen = false; AppSettings.setNetworksChosen(context, false); changed() }
        Choice(stringResource(R.string.chosen_networks), chosen) {
            chosen = true
            AppSettings.setNetworksChosen(context, true)
            // the one on now, ticked from the start
            current?.let { if (names.isEmpty()) { names = setOf(it); AppSettings.setNetworks(context, names) } }
            changed()
            ask()
        }
        if (chosen) {
            if (!location || !always) {
                Row(Modifier.padding(start = 36.dp), verticalAlignment = Alignment.CenterVertically) {
                    Text(stringResource(R.string.location_needed), Modifier.weight(1f), style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.error)
                    FilledTonalButton(onClick = { ask() }, Modifier.padding(start = 12.dp)) { Text(stringResource(R.string.allow)) }
                }
            }
            val rows = (names + listOfNotNull(current)).toSortedSet()
            rows.forEach { name ->
                Row(Modifier.padding(start = 36.dp).fillMaxWidth().clickable {
                    names = if (name in names) names - name else names + name
                    AppSettings.setNetworks(context, names)
                    changed()
                }, verticalAlignment = Alignment.CenterVertically) {
                    Checkbox(checked = name in names, onCheckedChange = null)
                    val label = RelayService.keyName(name) +
                        (if (RelayService.keyOpen(name)) " (${context.getString(R.string.open_wifi)}, ${name.substringAfter('|')})" else "") +
                        (if (name == current) " (${context.getString(R.string.connected)})" else "")
                    Text(label, Modifier.padding(start = 8.dp))
                }
            }
            if (current?.let { RelayService.keyOpen(it) } == true) {
                Text(stringResource(R.string.open_network), Modifier.padding(start = 36.dp), style = MaterialTheme.typography.bodyMedium)
            }
            if (names.isEmpty()) {
                Text(stringResource(R.string.no_network), Modifier.padding(start = 36.dp), style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.error)
            }
        }
    }
}
