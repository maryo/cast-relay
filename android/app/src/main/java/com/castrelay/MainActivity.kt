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
    val restartPending by RelayService.restartPending.collectAsState()
    val settings = remember { Settings.load(context) }

    // as on Windows: the settings first, the log in its own tab
    var tab by rememberSaveable { mutableStateOf(0) }
    Scaffold(topBar = { TopAppBar(title = { Text("Cast Relay") }) }) { padding ->
        Column(Modifier.padding(padding).fillMaxSize()) {
            // two strips as on Windows: the state, and a restart offered
            // after settings changed while running; buttons alike in width
            val wide = Modifier.padding(start = 16.dp).widthIn(min = 132.dp)
            Strip {
                Text(
                    stringResource(if (running) R.string.running else R.string.stopped),
                    Modifier.weight(1f),
                    style = MaterialTheme.typography.bodyLarge,
                )
                if (running) {
                    OutlinedButton(onClick = { RelayService.stop(context) }, wide) { Text(stringResource(R.string.stop)) }
                } else {
                    Button(onClick = { settings.save(context); RelayService.start(context) }, wide) { Text(stringResource(R.string.start)) }
                }
            }
            if (running && restartPending) {
                Strip(Modifier.padding(top = 8.dp)) {
                    Text(stringResource(R.string.restart_to_apply), Modifier.weight(1f), style = MaterialTheme.typography.bodyLarge)
                    OutlinedButton(onClick = { RelayService.restart(context) }, wide) { Text(stringResource(R.string.restart)) }
                }
            }
            PrimaryTabRow(selectedTabIndex = tab, Modifier.padding(top = 8.dp)) {
                listOf(R.string.playing, R.string.advanced, R.string.log).forEachIndexed { i, title ->
                    Tab(selected = tab == i, onClick = { tab = i }, text = { Text(stringResource(title)) })
                }
            }
            when (tab) {
                0, 1 -> SettingsTab(tab, Modifier.weight(1f))
                else -> SelectionContainer(Modifier.weight(1f).fillMaxWidth().padding(16.dp).verticalScroll(rememberScrollState(), reverseScrolling = true)) {
                    Text(log, fontFamily = FontFamily.Monospace, fontSize = 11.sp)
                }
            }
        }
    }
}

/** A strip at the top: a card, its text and a button on a line. */
@Composable
fun Strip(modifier: Modifier = Modifier, content: @Composable RowScope.() -> Unit) {
    Card(modifier.padding(horizontal = 16.dp).fillMaxWidth()) {
        Row(Modifier.padding(horizontal = 16.dp, vertical = 12.dp), verticalAlignment = androidx.compose.ui.Alignment.CenterVertically, content = content)
    }
}
