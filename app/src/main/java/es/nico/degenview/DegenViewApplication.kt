package es.nico.degenview

import android.app.Application

class DegenViewApplication : Application() {
    override fun onCreate() {
        super.onCreate()
        DegenViewBridge.initialize(this)
        if (DegenViewBridge.isBackgroundServiceEnabled()) {
            AlertForegroundService.start(this)
        }
    }
}
