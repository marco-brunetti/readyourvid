package com.readyourvid.app

object NativeBridge {
    init {
        System.loadLibrary("readyourvid")
    }

    external fun startServer(
        configPath: String,
        homeDir: String,
        cacheDir: String,
        bridge: PythonBridge,
    ): String

    external fun stopServer(): String
}
