package com.castrelay

import android.Manifest
import android.os.Build
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

/** Permissions answered: the screen looks for devices again. */
object PermissionEvents {
    val listeners = mutableListOf<() -> Unit>()
}

class MainActivity : ComponentActivity() {
    override fun onRequestPermissionsResult(requestCode: Int, permissions: Array<String>, grantResults: IntArray) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults)
        PermissionEvents.listeners.toList().forEach { it() }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        // the home network (Android 17: the TV, the YouTube app) and the
        // service's notification
        val asked = mutableListOf<String>()
        if (Build.VERSION.SDK_INT >= 33) asked += Manifest.permission.POST_NOTIFICATIONS
        if (Build.VERSION.SDK_INT >= 37) asked += "android.permission.ACCESS_LOCAL_NETWORK"
        if (asked.isNotEmpty()) requestPermissions(asked.toTypedArray(), 1)
        // started by adb for testing: am start -n com.castrelay/.MainActivity --ez start true
        if (intent.getBooleanExtra("start", false)) RelayService.start(this)
        setContent {
            val dark = androidx.compose.foundation.isSystemInDarkTheme()
            val colors = if (Build.VERSION.SDK_INT >= 31) {
                if (dark) dynamicDarkColorScheme(this) else dynamicLightColorScheme(this)
            } else if (dark) darkColorScheme() else lightColorScheme()
            MaterialTheme(colorScheme = colors) { Screen() }
        }
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun Screen() {
    val context = LocalContext.current
    val running by RelayService.running.collectAsState()
    val log by RelayService.log.collectAsState()
    var settings by remember { mutableStateOf(Settings.load(context)) }
    var devices by remember { mutableStateOf<List<Device>?>(null) }
    var expanded by remember { mutableStateOf(false) }

    // the devices on the network, as the core finds them (again once the
    // home network is allowed)
    var allowed by remember { mutableStateOf(0) }
    DisposableEffect(Unit) {
        val listener: () -> Unit = { allowed++ }
        PermissionEvents.listeners.add(listener)
        onDispose { PermissionEvents.listeners.remove(listener) }
    }
    LaunchedEffect(allowed) {
        devices = withContext(Dispatchers.IO) {
            try {
                val p = ProcessBuilder(RelayService.core(context).path, "--config", RelayService.config(context).path, "devices")
                    .redirectErrorStream(true)
                    .apply { environment()["TMPDIR"] = context.cacheDir.path; environment()["HOME"] = context.filesDir.path }
                    .start()
                val lines = p.inputStream.bufferedReader().readLines()
                val found = parseDevices(lines)
                // what isn't a device (an error, say) to the log
                lines.filter { l -> found.none { l.startsWith(it.name) } }.forEach { RelayService.add(it) }
                found
            } catch (e: Exception) {
                RelayService.add("devices: ${e.message}")
                emptyList()
            }
        }
    }

    Scaffold(topBar = { TopAppBar(title = { Text("Cast Relay") }) }) { padding ->
        Column(Modifier.padding(padding).padding(16.dp).fillMaxSize(), verticalArrangement = Arrangement.spacedBy(16.dp)) {
            Card(Modifier.fillMaxWidth()) {
                Row(Modifier.padding(16.dp), verticalAlignment = androidx.compose.ui.Alignment.CenterVertically) {
                    Text(
                        stringResource(if (running) R.string.running else R.string.stopped),
                        Modifier.weight(1f),
                        style = MaterialTheme.typography.titleMedium,
                    )
                    if (running) {
                        OutlinedButton(onClick = { RelayService.stop(context) }) { Text(stringResource(R.string.stop)) }
                    } else {
                        Button(onClick = { settings.save(context); RelayService.start(context) }, enabled = settings.device.isNotEmpty()) {
                            Text(stringResource(R.string.start))
                        }
                    }
                }
            }
            ExposedDropdownMenuBox(expanded = expanded, onExpandedChange = { expanded = it && !running }) {
                val shown = devices?.find { it.udn == settings.device || it.address == settings.device }?.let { "${it.name} (${it.address})" }
                    ?: if (devices == null) stringResource(R.string.looking) else settings.device
                OutlinedTextField(
                    value = shown,
                    onValueChange = {},
                    readOnly = true,
                    enabled = !running,
                    label = { Text(stringResource(R.string.device)) },
                    trailingIcon = { ExposedDropdownMenuDefaults.TrailingIcon(expanded) },
                    modifier = Modifier.menuAnchor(ExposedDropdownMenuAnchorType.PrimaryNotEditable).fillMaxWidth(),
                )
                ExposedDropdownMenu(expanded = expanded, onDismissRequest = { expanded = false }) {
                    devices.orEmpty().forEach { d ->
                        DropdownMenuItem(
                            text = { Text("${d.name} (${d.address})") },
                            onClick = { settings = settings.copy(device = d.udn); settings.save(context); expanded = false },
                        )
                    }
                }
            }
            OutlinedTextField(
                value = settings.name,
                onValueChange = { settings = settings.copy(name = it) },
                enabled = !running,
                label = { Text(stringResource(R.string.name)) },
                placeholder = { Text(stringResource(R.string.name_default)) },
                singleLine = true,
                modifier = Modifier.fillMaxWidth(),
            )
            Text(stringResource(R.string.log), style = MaterialTheme.typography.titleSmall)
            SelectionContainer(Modifier.weight(1f).fillMaxWidth().verticalScroll(rememberScrollState(), reverseScrolling = true)) {
                Text(log, fontFamily = FontFamily.Monospace, fontSize = 11.sp)
            }
        }
    }
}
