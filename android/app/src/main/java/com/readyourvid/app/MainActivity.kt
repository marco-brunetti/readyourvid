package com.readyourvid.app

import android.annotation.SuppressLint
import android.app.Activity
import android.content.ActivityNotFoundException
import android.content.Context
import android.content.Intent
import android.graphics.Color
import android.graphics.drawable.Drawable
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.CancellationSignal
import android.os.Handler
import android.os.Looper
import android.os.ParcelFileDescriptor
import android.print.PageRange
import android.print.PrintAttributes
import android.print.PrintDocumentAdapter
import android.print.PrintManager
import android.view.View
import android.webkit.JavascriptInterface
import android.webkit.WebResourceError
import android.webkit.WebResourceRequest
import android.webkit.WebSettings
import android.webkit.WebView
import android.webkit.WebViewClient
import android.widget.Button
import android.widget.LinearLayout
import android.widget.TextView
import android.widget.Toast
import android.window.OnBackInvokedCallback
import android.window.OnBackInvokedDispatcher
import java.util.Locale

class MainActivity : Activity() {
    private lateinit var statusContainer: LinearLayout
    private lateinit var statusSpinner: View
    private lateinit var statusText: TextView
    private lateinit var retryButton: Button
    private lateinit var settingsButton: Button
    private lateinit var webView: WebView
    private lateinit var webLoading: View
    private lateinit var webLoadingText: TextView

    private val loadingHandler = Handler(Looper.getMainLooper())
    private var pendingVideoId: String? = null
    private var handledShareText: String? = null
    private var serverPort: Int = 0
    private var isLoading: Boolean = false
    private var isPrinting: Boolean = false
    private var startGeneration: Int = 0

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        setContentView(R.layout.activity_main)
        EdgeToEdge.apply(this, findViewById(R.id.root))

        statusContainer = findViewById(R.id.statusContainer)
        statusSpinner = findViewById(R.id.statusSpinner)
        statusText = findViewById(R.id.statusText)
        retryButton = findViewById(R.id.retryButton)
        settingsButton = findViewById(R.id.settingsButton)
        webView = findViewById(R.id.webView)
        webLoading = findViewById(R.id.webLoading)
        webLoadingText = findViewById(R.id.webLoadingText)

        configureWebView()
        retryButton.setOnClickListener { ensureServerAndLoad() }
        settingsButton.setOnClickListener { openSettings() }
        registerBackHandler()

        handledShareText = savedInstanceState?.getString(KEY_HANDLED_SHARE_TEXT)
        pendingVideoId = savedInstanceState?.getString(KEY_PENDING_VIDEO_ID)
        val sharedText = shareText(intent)
        if (sharedText != null && sharedText != handledShareText) {
            pendingVideoId = extractVideoId(sharedText)
            handledShareText = sharedText
        }

        if (!ReadYourVidConfig.exists(this)) {
            showStatus(getString(R.string.status_setup_needed), false)
            if (savedInstanceState == null) {
                openSettings()
            }
            return
        }

        val runningPort = ServerManager.port
        if (ServerManager.isRunning && runningPort > 0) {
            serverPort = runningPort
            val savedPort = savedInstanceState?.getInt(KEY_SERVER_PORT, 0) ?: 0
            val savedWebState = savedInstanceState?.getBundle(KEY_WEBVIEW_STATE)
            if (
                savedPort == runningPort &&
                savedWebState != null &&
                webView.restoreState(savedWebState) != null
            ) {
                showWebView()
                return
            }
            loadTarget(runningPort)
        } else {
            ensureServerAndLoad()
        }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        val sharedText = shareText(intent) ?: return
        handledShareText = sharedText
        pendingVideoId = extractVideoId(sharedText)
        if (!ReadYourVidConfig.exists(this)) {
            showStatus(getString(R.string.status_setup_needed), false)
            openSettings()
            return
        }
        val runningPort = ServerManager.port
        if (ServerManager.isRunning && runningPort > 0) {
            serverPort = runningPort
            loadTarget(runningPort)
        } else {
            ensureServerAndLoad()
        }
    }

    override fun onSaveInstanceState(outState: Bundle) {
        super.onSaveInstanceState(outState)
        handledShareText?.let { outState.putString(KEY_HANDLED_SHARE_TEXT, it) }
        pendingVideoId?.let { outState.putString(KEY_PENDING_VIDEO_ID, it) }
        outState.putInt(KEY_SERVER_PORT, serverPort)
        val webState = Bundle()
        webView.saveState(webState)
        outState.putBundle(KEY_WEBVIEW_STATE, webState)
    }

    override fun onDestroy() {
        loadingHandler.removeCallbacksAndMessages(null)
        super.onDestroy()
    }

    @Deprecated("Deprecated in Java")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        super.onActivityResult(requestCode, resultCode, data)
        if (requestCode != REQUEST_SETTINGS) {
            return
        }
        if (resultCode == RESULT_OK) {
            serverPort = 0
            ensureServerAndLoad(forceStart = true)
        } else if (!ReadYourVidConfig.exists(this)) {
            showStatus(getString(R.string.status_setup_needed), false)
        } else {
            val runningPort = ServerManager.port
            if (ServerManager.isRunning && runningPort > 0) {
                serverPort = runningPort
                loadTarget(runningPort)
            } else {
                serverPort = 0
                ensureServerAndLoad()
            }
        }
    }

    @SuppressLint("SetJavaScriptEnabled")
    private fun configureWebView() {
        webView.settings.apply {
            javaScriptEnabled = true
            domStorageEnabled = true
            allowFileAccess = false
            allowContentAccess = false
            mixedContentMode = WebSettings.MIXED_CONTENT_NEVER_ALLOW
        }
        webView.webViewClient = LocalWebViewClient()
        webView.addJavascriptInterface(PageBridge(), "ReadYourVidAndroid")
        webView.setBackgroundColor(getColor(R.color.readyourvid_bg))
    }

    private fun ensureServerAndLoad(forceStart: Boolean = false) {
        if (!ReadYourVidConfig.exists(this)) {
            showStatus(getString(R.string.status_setup_needed), false)
            openSettings()
            return
        }
        val runningPort = ServerManager.port
        if (!forceStart && ServerManager.isRunning && runningPort > 0) {
            serverPort = runningPort
            loadTarget(runningPort)
            return
        }
        if (isLoading && !forceStart) {
            return
        }
        isLoading = true
        serverPort = 0
        val generation = ++startGeneration
        showStatus(getString(R.string.status_starting))
        ServerManager.start(this) { port, error ->
            if (generation == startGeneration) {
                isLoading = false
                if (!isFinishing && !isDestroyed) {
                    if (error != null || port == null) {
                        serverPort = 0
                        showError(error ?: getString(R.string.error_server_start))
                    } else {
                        serverPort = port
                        loadTarget(port)
                    }
                }
            }
        }
    }

    private fun loadTarget(port: Int) {
        val videoId = pendingVideoId
        pendingVideoId = null
        val path = if (videoId != null) "/prepare/$videoId" else "/"
        showWebView()
        showWebLoading(if (videoId != null) getString(R.string.loading_video) else getString(R.string.loading))
        webView.loadUrl("http://127.0.0.1:$port$path")
    }

    private fun registerBackHandler() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            onBackInvokedDispatcher.registerOnBackInvokedCallback(
                OnBackInvokedDispatcher.PRIORITY_DEFAULT,
                OnBackInvokedCallback {
                    if (!navigateBack()) {
                        finish()
                    }
                }
            )
        }
    }

    private fun navigateBack(): Boolean {
        if (webView.visibility == View.VISIBLE && webView.canGoBack()) {
            webView.goBack()
            return true
        }
        return false
    }

    @Deprecated("Deprecated in Java")
    @Suppress("DEPRECATION")
    override fun onBackPressed() {
        if (navigateBack()) {
            return
        }
        super.onBackPressed()
    }

    private fun openSettings() {
        startActivityForResult(Intent(this, SettingsActivity::class.java), REQUEST_SETTINGS)
    }

    private fun showStatus(message: String, showProgress: Boolean = true) {
        hideWebLoading()
        statusContainer.visibility = View.VISIBLE
        statusSpinner.visibility = if (showProgress) View.VISIBLE else View.GONE
        statusText.text = message
        retryButton.visibility = View.GONE
        webView.visibility = View.GONE
    }

    private fun showError(message: String) {
        hideWebLoading()
        statusContainer.visibility = View.VISIBLE
        statusSpinner.visibility = View.GONE
        statusText.text = message
        retryButton.visibility = View.VISIBLE
        webView.visibility = View.GONE
    }

    private fun showWebView() {
        statusContainer.visibility = View.GONE
        webView.visibility = View.VISIBLE
        hideWebLoading()
    }

    private fun showWebLoading(message: String) {
        webLoadingText.text = message
        hideWebLoading()
        loadingHandler.postDelayed({
            if (!isFinishing && !isDestroyed) {
                webLoading.visibility = View.VISIBLE
            }
        }, LOADING_DELAY_MS)
    }

    private fun hideWebLoading() {
        loadingHandler.removeCallbacksAndMessages(null)
        webLoading.visibility = View.GONE
    }

    private fun printCurrentPage(title: String?) {
        if (isPrinting) {
            return
        }
        if (isFinishing || isDestroyed || webView.visibility != View.VISIBLE) {
            return
        }
        val url = webView.url ?: return
        if (!isEmbeddedServerUrl(Uri.parse(url))) {
            return
        }
        val trimmedTitle = title?.trim().orEmpty()
        val jobName = if (trimmedTitle.isNotEmpty()) {
            trimmedTitle.take(MAX_PRINT_TITLE_LENGTH)
        } else {
            getString(R.string.print_job_name)
        }
        val printManager = getSystemService(Context.PRINT_SERVICE) as? PrintManager ?: return
        val previousBackground = webView.background
        try {
            isPrinting = true
            webView.setBackgroundColor(Color.WHITE)
            val adapter = BackgroundRestoringPrintAdapter(
                webView.createPrintDocumentAdapter(jobName),
                previousBackground
            )
            printManager.print(jobName, adapter, null)
        } catch (error: RuntimeException) {
            isPrinting = false
            webView.background = previousBackground
            throw error
        }
    }

    private fun openExternal(uri: Uri) {
        try {
            startActivity(Intent(Intent.ACTION_VIEW, uri))
        } catch (error: ActivityNotFoundException) {
            Toast.makeText(this, R.string.error_no_browser, Toast.LENGTH_SHORT).show()
        }
    }

    private fun isEmbeddedServerUrl(uri: Uri): Boolean {
        if (serverPort <= 0) {
            return false
        }
        val scheme = uri.scheme?.lowercase(Locale.ROOT)
        val host = uri.host?.lowercase(Locale.ROOT)
        return scheme == "http" && host == "127.0.0.1" && uri.port == serverPort
    }

    private fun isLoopbackUrl(uri: Uri): Boolean {
        val scheme = uri.scheme?.lowercase(Locale.ROOT)
        if (scheme != "http" && scheme != "https") {
            return false
        }
        val host = uri.host?.lowercase(Locale.ROOT) ?: return false
        return host == "127.0.0.1" || host == "localhost"
    }

    private fun shareText(intent: Intent?): String? {
        val safeIntent = intent ?: return null
        if (safeIntent.action != Intent.ACTION_SEND) {
            return null
        }
        val type = safeIntent.type
        if (type == null || !type.startsWith("text/")) {
            return null
        }
        val text = safeIntent.getStringExtra(Intent.EXTRA_TEXT)
            ?: safeIntent.getCharSequenceExtra(Intent.EXTRA_TEXT)?.toString()
            ?: return null
        return text.take(MAX_SHARE_TEXT_LENGTH)
    }

    private fun extractVideoId(text: String): String? {
        val bounded = text.take(MAX_SHARE_TEXT_LENGTH)
        return YOUTUBE_ID_REGEX.find(bounded)?.groupValues?.getOrNull(1)
    }

    private inner class LocalWebViewClient : WebViewClient() {
        override fun shouldOverrideUrlLoading(view: WebView?, request: WebResourceRequest?): Boolean {
            val url = request?.url ?: return true
            if (isLoopbackUrl(url)) {
                return false
            }
            openExternal(url)
            return true
        }

        override fun onPageFinished(view: WebView?, url: String?) {
            super.onPageFinished(view, url)
            hideWebLoading()
        }

        override fun onReceivedError(
            view: WebView?,
            request: WebResourceRequest?,
            error: WebResourceError?
        ) {
            super.onReceivedError(view, request, error)
            if (request?.isForMainFrame == true) {
                hideWebLoading()
            }
        }
    }

    private inner class BackgroundRestoringPrintAdapter(
        private val delegate: PrintDocumentAdapter,
        private val previousBackground: Drawable?
    ) : PrintDocumentAdapter() {
        override fun onStart() {
            try {
                delegate.onStart()
            } catch (error: RuntimeException) {
                restorePrintBackground()
                throw error
            }
        }

        override fun onLayout(
            oldAttributes: PrintAttributes?,
            newAttributes: PrintAttributes?,
            cancellationSignal: CancellationSignal?,
            callback: PrintDocumentAdapter.LayoutResultCallback?,
            extras: Bundle?
        ) {
            try {
                delegate.onLayout(
                    oldAttributes,
                    newAttributes,
                    cancellationSignal,
                    callback,
                    extras
                )
            } catch (error: RuntimeException) {
                restorePrintBackground()
                throw error
            }
        }

        override fun onWrite(
            pages: Array<out PageRange>?,
            destination: ParcelFileDescriptor?,
            cancellationSignal: CancellationSignal?,
            callback: PrintDocumentAdapter.WriteResultCallback?
        ) {
            try {
                delegate.onWrite(pages, destination, cancellationSignal, callback)
            } catch (error: RuntimeException) {
                restorePrintBackground()
                throw error
            }
        }

        override fun onFinish() {
            restorePrintBackground()
            delegate.onFinish()
        }

        private fun restorePrintBackground() {
            webView.background = previousBackground
            isPrinting = false
        }
    }

    private inner class PageBridge {
        @JavascriptInterface
        fun sharePdf(title: String?) {
            runOnUiThread { printCurrentPage(title) }
        }

        @JavascriptInterface
        fun openSettings() {
            runOnUiThread {
                if (isFinishing || isDestroyed) {
                    return@runOnUiThread
                }
                if (webView.visibility != View.VISIBLE) {
                    return@runOnUiThread
                }
                val url = webView.url ?: return@runOnUiThread
                if (!isEmbeddedServerUrl(Uri.parse(url))) {
                    return@runOnUiThread
                }
                this@MainActivity.openSettings()
            }
        }
    }

    companion object {
        private const val REQUEST_SETTINGS = 1001
        private const val MAX_SHARE_TEXT_LENGTH = 2048
        private const val LOADING_DELAY_MS = 200L
        private const val MAX_PRINT_TITLE_LENGTH = 120
        private const val KEY_HANDLED_SHARE_TEXT = "handled_share_text"
        private const val KEY_PENDING_VIDEO_ID = "pending_video_id"
        private const val KEY_SERVER_PORT = "server_port"
        private const val KEY_WEBVIEW_STATE = "webview_state"

        private val YOUTUBE_ID_REGEX = Regex(
            """(?i)(?:https?://)?(?:www\.|m\.)?(?:youtu\.be/|youtube\.com/(?:watch\?(?:[^#\s&]*&)*v=|shorts/|live/|embed/))([A-Za-z0-9_-]{11})(?![A-Za-z0-9_-])"""
        )
    }
}
