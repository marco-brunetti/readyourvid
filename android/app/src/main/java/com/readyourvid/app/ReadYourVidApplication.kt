package com.readyourvid.app

import android.app.Application
import com.chaquo.python.Python
import com.chaquo.python.android.AndroidPlatform

class ReadYourVidApplication : Application() {
    @Volatile
    var initError: String? = null
        private set

    override fun onCreate() {
        super.onCreate()
        ServerManager.init(this)
        initError = try {
            if (!Python.isStarted()) {
                Python.start(AndroidPlatform(this))
            }
            PythonBridge.configure(noBackupFilesDir.absolutePath, cacheDir.absolutePath)
            null
        } catch (error: Throwable) {
            "Python initialization failed: ${error.message ?: error.javaClass.simpleName}"
        }
    }
}
