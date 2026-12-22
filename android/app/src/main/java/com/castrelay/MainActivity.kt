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
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

/** Permissions answered: the screen looks for devices again. */
/** The screen shown again (back from the system's settings): permissions
 * checked anew. */
val resumed = kotlinx.coroutines.flow.MutableStateFlow(0)

object PermissionEvents {
    val listeners = mutableListOf<() -> Unit>()
}

class MainActivity : ComponentActivity() {
    override fun onRequestPermissionsResult(requestCode: Int, permissions: Array<String>, grantResults: IntArray) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults)
        PermissionEvents.listeners.toList().forEach { it() }
    }

    override fun onResume() {
        super.onResume()
        resumed.value++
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
    val restartPending by RelayService.restartPending.collectAsState()
    val settings = remember { Settings.load(context) }

    val waiting by RelayService.waiting.collectAsState()
    // as on Windows: the settings first, the log in its own tab
    var tab by rememberSaveable { mutableStateOf(0) }
    // settings changed while running: a restart offered at the bottom
    val snackbar = remember { SnackbarHostState() }
    val restartText = stringResource(R.string.restart_to_apply)
    val restartAction = stringResource(R.string.restart)
    LaunchedEffect(running && restartPending) {
        if (running && restartPending) {
            if (snackbar.showSnackbar(restartText, restartAction, duration = SnackbarDuration.Indefinite) == SnackbarResult.ActionPerformed) {
                RelayService.restart(context)
            }
        } else {
            snackbar.currentSnackbarData?.dismiss()
        }
    }
    Scaffold(topBar = { TopAppBar(title = { Text("Cast Relay") }) }, snackbarHost = { SnackbarHost(snackbar) }) { padding ->
        Column(Modifier.padding(padding).fillMaxSize()) {
            // on or off: the main switch, as Android's settings have it
            val toggle = { if (running) RelayService.stop(context) else { settings.save(context); RelayService.start(context) } }
            Surface(
                onClick = toggle,
                shape = topShape,
                color = if (running) MaterialTheme.colorScheme.primaryContainer else MaterialTheme.colorScheme.surfaceContainerHighest,
                modifier = Modifier.padding(horizontal = 16.dp).fillMaxWidth(),
            ) {
                Row(Modifier.padding(horizontal = 20.dp, vertical = 10.dp), verticalAlignment = androidx.compose.ui.Alignment.CenterVertically) {
                    Text(stringResource(R.string.use_cast_relay), Modifier.weight(1f), style = MaterialTheme.typography.titleMedium)
                    Switch(checked = running, onCheckedChange = { toggle() })
                }
            }
            PermissionStrips(Modifier.padding(start = 16.dp))
            // on, but not on a network served: said apart (the switch's bar
            // keeps its one line)
            if (running && waiting) {
                Strip(Modifier.padding(top = 8.dp)) {
                    Text(stringResource(R.string.waiting_for_wifi), Modifier.weight(1f), style = MaterialTheme.typography.bodyLarge, color = MaterialTheme.colorScheme.onSurface)
                }
            }
            PrimaryTabRow(selectedTabIndex = tab, Modifier.padding(top = 8.dp)) {
                listOf(R.string.playing, R.string.advanced, R.string.log).forEachIndexed { i, title ->
                    Tab(selected = tab == i, onClick = { tab = i }, text = { Text(stringResource(title), style = MaterialTheme.typography.bodyLarge) })
                }
            }
            when (tab) {
                0, 1 -> SettingsTab(tab, Modifier.weight(1f))
                // monospaced, on the screen's background, inset as the settings
                else -> Box(Modifier.weight(1f).fillMaxWidth()) { SelectionContainer(Modifier.verticalScroll(rememberScrollState(), reverseScrolling = true).padding(16.dp)) {
                    // each line's time dimmed
                    val dim = MaterialTheme.colorScheme.onSurfaceVariant
                    val text = remember(log, dim) {
                        androidx.compose.ui.text.buildAnnotatedString {
                            // a line wrapped: its rest indented a little (the next
                            // entry where it starts)
                            val hanging = androidx.compose.ui.text.ParagraphStyle(
                                textIndent = androidx.compose.ui.text.style.TextIndent(restLine = 16.sp),
                            )
                            log.lines().forEach { line ->
                                withStyle(hanging) {
                                    // as the file has it, its time dimmed
                                    val time = Regex("""^\d{4}-\d\d-\d\d \d\d:\d\d:\d\d """).find(line)
                                    if (time != null) {
                                        withStyle(androidx.compose.ui.text.SpanStyle(color = dim)) { append(time.value) }
                                        append(line.substring(time.value.length))
                                    } else append(line)
                                }
                            }
                        }
                    }
                    Text(text, fontFamily = FontFamily.Monospace, fontSize = 13.sp, lineHeight = 18.sp, color = MaterialTheme.colorScheme.onSurface)
                } }
            }
        }
    }
}

/** The rounding of the switch's bar and the strips under it, alike. */
val topShape = androidx.compose.foundation.shape.RoundedCornerShape(24.dp)

/** A strip at the top: a card, its text and a button on a line. */
@Composable
fun Strip(modifier: Modifier = Modifier, content: @Composable RowScope.() -> Unit) {
    Card(modifier.padding(horizontal = 16.dp).fillMaxWidth(), shape = topShape) {
        // as high as the switch's bar, the text where its text is: alike
        Row(Modifier.heightIn(min = 68.dp).padding(horizontal = 20.dp, vertical = 10.dp), verticalAlignment = androidx.compose.ui.Alignment.CenterVertically, content = content)
    }
}

/** What a permission is, and why Cast Relay needs it. */
private class Needed(val permission: String, val text: Int)

/**
 * The permissions Cast Relay can't work without, missing: each a strip
 * saying what it is for, with a button asking for it; refused before
 * (Android then asks no more), the app's settings opened.
 */
@Composable
fun PermissionStrips(wide: Modifier) {
    val context = LocalContext.current
    val activity = context as android.app.Activity
    val again by resumed.collectAsState()
    var asked by remember { mutableStateOf(0) }
    val needed = buildList {
        if (Build.VERSION.SDK_INT >= 37) add(Needed("android.permission.ACCESS_LOCAL_NETWORK", R.string.local_network_needed))
        if (Build.VERSION.SDK_INT >= 33) add(Needed(Manifest.permission.POST_NOTIFICATIONS, R.string.notifications_needed))
    }
    val missing = remember(again, asked) {
        needed.filter { context.checkSelfPermission(it.permission) != android.content.pm.PackageManager.PERMISSION_GRANTED }
    }
    val ask = androidx.activity.compose.rememberLauncherForActivityResult(
        androidx.activity.result.contract.ActivityResultContracts.RequestPermission()
    ) { granted ->
        asked++
        if (granted) {
            // the core started without it: started again
            if (RelayService.running.value) RelayService.restart(context)
        } else {
            settingsOf(context)
        }
    }
    missing.forEach { n ->
        Strip(Modifier.padding(top = 8.dp)) {
            Text(stringResource(n.text), Modifier.weight(1f), style = MaterialTheme.typography.bodyLarge, color = MaterialTheme.colorScheme.error)
            Button(onClick = {
                // refused for good: only the settings can allow it
                if (!activity.shouldShowRequestPermissionRationale(n.permission) && AppSettings.askedBefore(context, n.permission)) settingsOf(context)
                else { AppSettings.setAskedBefore(context, n.permission); ask.launch(n.permission) }
            }, wide) { Text(stringResource(R.string.allow)) }
        }
    }
}

/** The app's page in the system's settings (its permissions). */
fun settingsOf(context: android.content.Context) {
    context.startActivity(
        android.content.Intent(android.provider.Settings.ACTION_APPLICATION_DETAILS_SETTINGS, android.net.Uri.fromParts("package", context.packageName, null))
    )
}
