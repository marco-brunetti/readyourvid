package com.readyourvid.app

import com.chaquo.python.Python
import org.json.JSONObject

class PythonBridge {
    fun runYtDlp(argsJson: String, cwd: String): String {
        return try {
            Python.getInstance()
                .getModule("ytdlp_bridge")
                .callAttr("run", argsJson, cwd)
                .toString()
        } catch (error: Throwable) {
            val message = error.message ?: error.javaClass.simpleName
            JSONObject()
                .put("code", 1)
                .put("stdout", "")
                .put("stderr", "Python bridge failed: $message")
                .toString()
        }
    }

    companion object {
        fun configure(homeDir: String, cacheDir: String) {
            Python.getInstance()
                .getModule("ytdlp_bridge")
                .callAttr("configure", homeDir, cacheDir)
        }
    }
}
