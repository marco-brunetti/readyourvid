package com.readyourvid.app

import android.app.Activity
import android.content.ActivityNotFoundException
import android.content.Intent
import android.net.Uri
import android.os.Bundle
import android.view.View
import android.widget.AdapterView
import android.widget.ArrayAdapter
import android.widget.Button
import android.widget.EditText
import android.widget.Spinner
import android.widget.TextView
import java.io.IOException
import java.util.Locale

class SettingsActivity : Activity() {
    private lateinit var providerSpinner: Spinner
    private lateinit var baseUrlLabel: TextView
    private lateinit var baseUrlInput: EditText
    private lateinit var apiKeyLabel: TextView
    private lateinit var apiKeyInput: EditText
    private lateinit var modelLabel: TextView
    private lateinit var modelInput: EditText
    private lateinit var oauthButton: Button
    private lateinit var oauthStatus: TextView
    private lateinit var errorText: TextView

    private var currentProvider: String = ReadYourVidConfig.PROVIDER_CHATGPT
    private var isApplyingSettings: Boolean = false
    private var isOAuthLaunching: Boolean = false
    private var awaitingOAuth: Boolean = false
    private var oauthProvider: String? = null
    private var startedServerForOAuth: Boolean = false
    private lateinit var loadedSettings: ReadYourVidSettings

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        setContentView(R.layout.activity_settings)
        EdgeToEdge.apply(this, findViewById(R.id.root))

        providerSpinner = findViewById(R.id.providerSpinner)
        baseUrlLabel = findViewById(R.id.baseUrlLabel)
        baseUrlInput = findViewById(R.id.baseUrlInput)
        apiKeyLabel = findViewById(R.id.apiKeyLabel)
        apiKeyInput = findViewById(R.id.apiKeyInput)
        modelLabel = findViewById(R.id.modelLabel)
        modelInput = findViewById(R.id.modelInput)
        oauthButton = findViewById(R.id.oauthButton)
        oauthStatus = findViewById(R.id.oauthStatus)
        errorText = findViewById(R.id.settingsError)
        findViewById<View>(R.id.settingsBackButton).setOnClickListener { finish() }

        val existing = try {
            ReadYourVidConfig.read(this)
        } catch (error: IOException) {
            showError(getString(R.string.settings_read_failed))
            ReadYourVidConfig.freshSettings()
        }

        awaitingOAuth = savedInstanceState?.getBoolean(KEY_AWAITING_OAUTH, false) ?: false
        oauthProvider = savedInstanceState?.getString(KEY_OAUTH_PROVIDER)
        startedServerForOAuth =
            savedInstanceState?.getBoolean(KEY_STARTED_SERVER_FOR_OAUTH, false) ?: false

        loadedSettings = existing
        setupProviderSpinner()
        applySettings(existing)

        oauthButton.setOnClickListener { beginOAuth(currentProvider) }
        findViewById<Button>(R.id.saveButton).setOnClickListener { save() }
        findViewById<Button>(R.id.cancelButton).setOnClickListener { finish() }
    }

    override fun onResume() {
        super.onResume()
        if (!awaitingOAuth) {
            return
        }
        isOAuthLaunching = false
        oauthButton.isEnabled = true
        val flowProvider = oauthProvider ?: currentProvider
        val refreshed = try {
            ReadYourVidConfig.read(this)
        } catch (error: IOException) {
            showOAuthStatus(getString(R.string.settings_oauth_pending))
            showError(getString(R.string.settings_read_failed))
            return
        }
        val isConnected = when (flowProvider) {
            ReadYourVidConfig.PROVIDER_CHATGPT ->
                refreshed.provider == ReadYourVidConfig.PROVIDER_CHATGPT &&
                    refreshed.model.isNotBlank() &&
                    ReadYourVidConfig.hasUsableChatGptCredentials(this)
            ReadYourVidConfig.PROVIDER_OPENROUTER ->
                refreshed.provider == ReadYourVidConfig.PROVIDER_OPENROUTER &&
                    refreshed.apiKey.isNotBlank()
            else -> false
        }
        if (!isConnected) {
            showOAuthStatus(getString(R.string.settings_oauth_pending))
            return
        }
        awaitingOAuth = false
        oauthProvider = null
        applySettings(refreshed)
        val messageRes = if (flowProvider == ReadYourVidConfig.PROVIDER_CHATGPT) {
            R.string.settings_oauth_connected_chatgpt
        } else {
            R.string.settings_oauth_connected_openrouter
        }
        showOAuthStatus(getString(messageRes))
    }

    override fun onSaveInstanceState(outState: Bundle) {
        super.onSaveInstanceState(outState)
        outState.putBoolean(KEY_AWAITING_OAUTH, awaitingOAuth)
        outState.putBoolean(KEY_STARTED_SERVER_FOR_OAUTH, startedServerForOAuth)
        oauthProvider?.let { provider -> outState.putString(KEY_OAUTH_PROVIDER, provider) }
    }

    override fun onRestoreInstanceState(savedInstanceState: Bundle) {
        super.onRestoreInstanceState(savedInstanceState)
        applySettings(loadedSettings)
    }

    override fun finish() {
        stopServerIfStartedForOAuth()
        super.finish()
    }

    override fun onDestroy() {
        if (isFinishing) {
            stopServerIfStartedForOAuth()
        }
        super.onDestroy()
    }

    private fun setupProviderSpinner() {
        val labels = PROVIDER_OPTIONS.map { option -> getString(option.labelRes) }
        val adapter = ArrayAdapter(this, android.R.layout.simple_spinner_item, labels)
        adapter.setDropDownViewResource(android.R.layout.simple_spinner_dropdown_item)
        providerSpinner.adapter = adapter
        providerSpinner.onItemSelectedListener = object : AdapterView.OnItemSelectedListener {
            override fun onItemSelected(
                parent: AdapterView<*>?,
                view: View?,
                position: Int,
                id: Long
            ) {
                if (isApplyingSettings) {
                    return
                }
                val provider = providerAt(position)
                if (provider == currentProvider) {
                    return
                }
                currentProvider = provider
                apiKeyInput.setText("")
                oauthStatus.text = ""
                oauthStatus.visibility = View.GONE
                hideError()
                baseUrlInput.setText(ReadYourVidConfig.presetBaseUrl(provider))
                modelInput.setText(ReadYourVidConfig.presetModel(provider))
                applyProviderUi(provider)
            }

            override fun onNothingSelected(parent: AdapterView<*>?) = Unit
        }
    }

    private fun applySettings(settings: ReadYourVidSettings) {
        isApplyingSettings = true
        try {
            baseUrlInput.setText(settings.baseUrl)
            apiKeyInput.setText(settings.apiKey)
            modelInput.setText(settings.model)
            currentProvider = ReadYourVidConfig.normalizeProvider(settings.provider)
            providerSpinner.setSelection(providerIndex(currentProvider))
            applyProviderUi(currentProvider)
        } finally {
            isApplyingSettings = false
        }
    }

    private fun applyProviderUi(provider: String) {
        val isChatGpt = provider == ReadYourVidConfig.PROVIDER_CHATGPT
        val isOpenRouter = provider == ReadYourVidConfig.PROVIDER_OPENROUTER
        val isCustom = provider == ReadYourVidConfig.PROVIDER_OPENAI_COMPATIBLE
        val isOAuth = ReadYourVidConfig.isOAuthProvider(provider)

        setFieldVisible(baseUrlLabel, baseUrlInput, isCustom)
        setFieldVisible(apiKeyLabel, apiKeyInput, !isChatGpt)
        setFieldVisible(modelLabel, modelInput, true)

        oauthButton.visibility = if (isOAuth) View.VISIBLE else View.GONE
        val oauthLabelRes = if (isOpenRouter) {
            R.string.settings_oauth_openrouter
        } else {
            R.string.settings_oauth_chatgpt
        }
        oauthButton.text = getString(oauthLabelRes)
        oauthStatus.visibility =
            if (isOAuth && oauthStatus.text.isNotEmpty()) View.VISIBLE else View.GONE

        apiKeyInput.hint = getString(apiKeyHintRes(provider))
        modelInput.hint = getString(modelHintRes(provider))
    }

    private fun setFieldVisible(label: View, input: View, isVisible: Boolean) {
        val visibility = if (isVisible) View.VISIBLE else View.GONE
        label.visibility = visibility
        input.visibility = visibility
    }

    private fun apiKeyHintRes(provider: String): Int = when (provider) {
        ReadYourVidConfig.PROVIDER_OPENROUTER -> R.string.settings_api_key_hint_openrouter
        ReadYourVidConfig.PROVIDER_OPENCODE -> R.string.settings_api_key_hint_opencode
        ReadYourVidConfig.PROVIDER_ANTHROPIC -> R.string.settings_api_key_hint_anthropic
        ReadYourVidConfig.PROVIDER_GEMINI -> R.string.settings_api_key_hint_gemini
        else -> R.string.settings_api_key_label
    }

    private fun modelHintRes(provider: String): Int = when (provider) {
        ReadYourVidConfig.PROVIDER_CHATGPT -> R.string.settings_model_hint_chatgpt
        ReadYourVidConfig.PROVIDER_OPENAI_COMPATIBLE -> R.string.settings_model_hint_openai_compatible
        else -> R.string.settings_model_label
    }

    private fun beginOAuth(provider: String) {
        if (isOAuthLaunching || !ReadYourVidConfig.isOAuthProvider(provider)) {
            return
        }
        isOAuthLaunching = true
        oauthButton.isEnabled = false
        hideError()
        oauthStatus.text = ""
        oauthStatus.visibility = View.GONE
        val runningPort = ServerManager.port
        if (ServerManager.isRunning && runningPort > 0) {
            finishOAuthLaunch(provider, runningPort)
            return
        }
        oauthStatus.text = getString(R.string.status_starting)
        oauthStatus.visibility = View.VISIBLE
        ServerManager.start(applicationContext) { port, error ->
            runOnUiThread {
                if (error != null || port == null || port <= 0) {
                    isOAuthLaunching = false
                    if (!isFinishing && !isDestroyed) {
                        oauthButton.isEnabled = true
                        oauthStatus.visibility = View.GONE
                        showError(getString(R.string.error_server_start))
                    }
                    return@runOnUiThread
                }
                if (isFinishing || isDestroyed) {
                    ServerManager.stop()
                    return@runOnUiThread
                }
                startedServerForOAuth = true
                finishOAuthLaunch(provider, port)
            }
        }
    }

    private fun finishOAuthLaunch(provider: String, port: Int) {
        val isOpened = openOAuthBrowser(provider, port)
        isOAuthLaunching = false
        oauthButton.isEnabled = true
        if (!isOpened && startedServerForOAuth) {
            startedServerForOAuth = false
            ServerManager.stop()
        }
    }

    private fun openOAuthBrowser(provider: String, port: Int): Boolean {
        val path = if (provider == ReadYourVidConfig.PROVIDER_CHATGPT) {
            OAUTH_CHATGPT_PATH
        } else {
            OAUTH_OPENROUTER_PATH
        }
        val url = "http://127.0.0.1:$port$path"
        return try {
            startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(url)))
            awaitingOAuth = true
            oauthProvider = provider
            oauthStatus.text = getString(R.string.settings_oauth_pending)
            oauthStatus.visibility = View.VISIBLE
            true
        } catch (error: ActivityNotFoundException) {
            awaitingOAuth = false
            oauthProvider = null
            oauthStatus.visibility = View.GONE
            showError(getString(R.string.error_no_browser))
            false
        }
    }

    private fun stopServerIfStartedForOAuth() {
        if (!startedServerForOAuth) {
            return
        }
        startedServerForOAuth = false
        ServerManager.stop()
    }

    private fun save() {
        val provider = currentProvider
        val baseUrl = if (provider == ReadYourVidConfig.PROVIDER_OPENAI_COMPATIBLE) {
            baseUrlInput.text.toString().trim()
        } else {
            ReadYourVidConfig.presetBaseUrl(provider)
        }
        val apiKey = if (provider == ReadYourVidConfig.PROVIDER_CHATGPT) {
            ""
        } else {
            apiKeyInput.text.toString().trim()
        }
        val model = modelInput.text.toString().trim()
        val validationError = validate(provider, baseUrl, apiKey, model)
        if (validationError != null) {
            showError(validationError)
            return
        }
        try {
            ReadYourVidConfig.write(
                this,
                ReadYourVidSettings(provider = provider, baseUrl = baseUrl, apiKey = apiKey, model = model),
            )
        } catch (error: Exception) {
            showError(getString(R.string.settings_save_failed))
            return
        }
        startedServerForOAuth = false
        ServerManager.stop()
        setResult(RESULT_OK, Intent())
        finish()
    }

    private fun validate(provider: String, baseUrl: String, apiKey: String, model: String): String? {
        if (provider == ReadYourVidConfig.PROVIDER_CHATGPT) {
            if (model.isEmpty() || !ReadYourVidConfig.hasUsableChatGptCredentials(this)) {
                return getString(R.string.settings_error_chatgpt_first)
            }
            return null
        }
        if (provider == ReadYourVidConfig.PROVIDER_OPENAI_COMPATIBLE) {
            return validateCustomEndpoint(baseUrl, apiKey, model)
        }
        if (apiKey.isEmpty()) {
            return getString(R.string.settings_error_api_key)
        }
        if (model.isEmpty()) {
            return getString(R.string.settings_error_model)
        }
        return null
    }

    private fun validateCustomEndpoint(baseUrl: String, apiKey: String, model: String): String? {
        if (baseUrl.isEmpty()) {
            return getString(R.string.settings_error_base_url)
        }
        val uri = Uri.parse(baseUrl)
        val scheme = uri.scheme?.lowercase(Locale.ROOT)
        val host = uri.host
        if ((scheme != "http" && scheme != "https") || host.isNullOrEmpty()) {
            return getString(R.string.settings_error_base_url_scheme)
        }
        if (scheme == "http" && !isLoopbackHost(host)) {
            return getString(R.string.settings_error_base_url_https)
        }
        if (apiKey.isEmpty()) {
            return getString(R.string.settings_error_api_key)
        }
        if (model.isEmpty()) {
            return getString(R.string.settings_error_model)
        }
        return null
    }

    private fun isLoopbackHost(host: String?): Boolean {
        val normalized = host?.lowercase(Locale.ROOT) ?: return false
        return normalized == "127.0.0.1" ||
            normalized == "localhost" ||
            normalized == "::1" ||
            normalized == "[::1]"
    }

    private fun showOAuthStatus(message: String) {
        oauthStatus.text = message
        oauthStatus.visibility =
            if (ReadYourVidConfig.isOAuthProvider(currentProvider)) View.VISIBLE else View.GONE
    }

    private fun showError(message: String) {
        errorText.text = message
        errorText.visibility = View.VISIBLE
    }

    private fun hideError() {
        errorText.text = ""
        errorText.visibility = View.GONE
    }

    private fun providerIndex(provider: String): Int {
        val index = PROVIDER_OPTIONS.indexOfFirst { option -> option.id == provider }
        return if (index >= 0) index else PROVIDER_OPTIONS.lastIndex
    }

    private fun providerAt(position: Int): String =
        PROVIDER_OPTIONS.getOrNull(position)?.id ?: ReadYourVidConfig.PROVIDER_OPENAI_COMPATIBLE

    private data class ProviderOption(val id: String, val labelRes: Int)

    companion object {
        private const val OAUTH_CHATGPT_PATH = "/oauth/chatgpt/start"
        private const val OAUTH_OPENROUTER_PATH = "/oauth/openrouter/start"
        private const val KEY_AWAITING_OAUTH = "awaiting_oauth"
        private const val KEY_OAUTH_PROVIDER = "oauth_provider"
        private const val KEY_STARTED_SERVER_FOR_OAUTH = "started_server_for_oauth"

        private val PROVIDER_OPTIONS = listOf(
            ProviderOption(ReadYourVidConfig.PROVIDER_CHATGPT, R.string.settings_provider_chatgpt),
            ProviderOption(ReadYourVidConfig.PROVIDER_OPENROUTER, R.string.settings_provider_openrouter),
            ProviderOption(ReadYourVidConfig.PROVIDER_OPENCODE, R.string.settings_provider_opencode),
            ProviderOption(ReadYourVidConfig.PROVIDER_ANTHROPIC, R.string.settings_provider_anthropic),
            ProviderOption(ReadYourVidConfig.PROVIDER_GEMINI, R.string.settings_provider_gemini),
            ProviderOption(
                ReadYourVidConfig.PROVIDER_OPENAI_COMPATIBLE,
                R.string.settings_provider_openai_compatible
            ),
        )
    }
}
