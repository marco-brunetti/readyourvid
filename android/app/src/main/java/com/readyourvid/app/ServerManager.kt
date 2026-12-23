package com.readyourvid.app

import android.content.Context
import android.os.Handler
import android.os.Looper
import android.util.Log
import org.json.JSONObject
import java.util.concurrent.Executors

object ServerManager {
    private val executor = Executors.newSingleThreadExecutor { runnable ->
        Thread(runnable, "readyourvid-server-control")
    }
    private val mainHandler = Handler(Looper.getMainLooper())

    @Volatile
    private var appContext: Context? = null

    @Volatile
    var port: Int = 0
        private set

    val isRunning: Boolean
        get() = port > 0

    fun init(context: Context) {
        appContext = context.applicationContext
    }

    fun start(context: Context, callback: (Int?, String?) -> Unit) {
        val contextToUse = appContext ?: context.applicationContext
        executor.execute {
            val outcome = startBlocking(contextToUse)
            mainHandler.post { callback(outcome.port, outcome.error) }
        }
    }

    fun stop() {
        port = 0
        executor.execute { stopBlocking() }
    }

    private fun startBlocking(context: Context): Outcome {
        if (isRunning) {
            return Outcome(port, null)
        }
        val initError = (context as? ReadYourVidApplication)?.initError
        if (initError != null) {
            port = 0
            return Outcome(null, initError)
        }
        val configPath = ReadYourVidConfig.configFile(context).absolutePath
        val homeDir = context.noBackupFilesDir.absolutePath
        val cacheDir = context.cacheDir.absolutePath
        val outcome = try {
            val raw = NativeBridge.startServer(configPath, homeDir, cacheDir, PythonBridge())
            parseStartResponse(raw)
        } catch (error: Throwable) {
            Outcome(
                null,
                "Could not start the embedded server: ${error.message ?: error.javaClass.simpleName}",
            )
        }
        val boundPort = outcome.port
        port = boundPort ?: 0
        return outcome
    }

    private fun stopBlocking() {
        try {
            val json = JSONObject(NativeBridge.stopServer())
            if (json.has("error")) {
                val message = json.optString("error", "The embedded server failed to stop.")
                Log.w(LOG_TAG, message)
            }
        } catch (error: Throwable) {
            Log.w(
                LOG_TAG,
                "Could not stop the embedded server: ${error.message ?: error.javaClass.simpleName}",
            )
        } finally {
            port = 0
        }
    }

    private fun parseStartResponse(raw: String): Outcome {
        return try {
            val json = JSONObject(raw)
            if (json.has("error")) {
                Outcome(null, json.optString("error", "The embedded server failed to start."))
            } else {
                val boundPort = json.optInt("port", 0)
                if (boundPort > 0) {
                    Outcome(boundPort, null)
                } else {
                    Outcome(null, "The embedded server returned no port.")
                }
            }
        } catch (error: Throwable) {
            Outcome(null, "The embedded server returned an unreadable response.")
        }
    }

    private data class Outcome(val port: Int?, val error: String?)

    private const val LOG_TAG = "readyourvid"
}
