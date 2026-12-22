package com.castrelay

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent

/** The phone switched on: Cast Relay started, when so set (on by default). */
class BootReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        if (intent.action != Intent.ACTION_BOOT_COMPLETED && intent.action != Intent.ACTION_MY_PACKAGE_REPLACED) return
        if (!AppSettings.startAtBoot(context)) return
        // updated: started again only if it ran (the update stopped it)
        if (intent.action == Intent.ACTION_MY_PACKAGE_REPLACED && !AppSettings.wasRunning(context)) return
        Settings.load(context).save(context)
        RelayService.start(context)
    }
}

/** The app's own settings (not the core's config.json). */
object AppSettings {
    private fun prefs(context: Context) = context.getSharedPreferences("app", Context.MODE_PRIVATE)

    fun startAtBoot(context: Context) = prefs(context).getBoolean("start_at_boot", true)
    fun setStartAtBoot(context: Context, on: Boolean) = prefs(context).edit().putBoolean("start_at_boot", on).apply()

    /** Served on the networks chosen alone (else all). */
    fun networksChosen(context: Context) = prefs(context).getBoolean("networks_chosen", false)
    fun setNetworksChosen(context: Context, on: Boolean) = prefs(context).edit().putBoolean("networks_chosen", on).apply()

    /** The Wi-Fis chosen, by name (each with a password). */
    fun networks(context: Context): Set<String> = prefs(context).getStringSet("networks", emptySet())!!.toSet()
    fun setNetworks(context: Context, names: Set<String>) = prefs(context).edit().putStringSet("networks", names).apply()

    /** A permission asked for already (refused twice, Android asks no more). */
    fun askedBefore(context: Context, permission: String) = prefs(context).getBoolean("asked:$permission", false)
    fun setAskedBefore(context: Context, permission: String) = prefs(context).edit().putBoolean("asked:$permission", true).apply()

    /** Running when last known (started, not stopped by the user). */
    fun wasRunning(context: Context) = prefs(context).getBoolean("running", false)
    fun setRunning(context: Context, on: Boolean) = prefs(context).edit().putBoolean("running", on).apply()
}
