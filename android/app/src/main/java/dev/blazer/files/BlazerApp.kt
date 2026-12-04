package dev.blazer.files

import android.app.Application
import android.util.Log
import dev.blazer.files.ui.BlazerActivity
import dev.blazer.files.ui.Prefs

class BlazerApp : Application() {
    override fun onCreate() {
        super.onCreate()
        Core.cacheDir = cacheDir.absolutePath
        BlazerActivity.applyNightMode(Prefs.of(this).theme)
        Thumbnails.trimSoon(this)
        Log.i("blazer", "core ABI ${runCatching { Core.abiVersion }.getOrDefault(-1)}")
    }
}
