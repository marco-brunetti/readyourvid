package com.readyourvid.app

import android.content.Context
import java.io.File
import java.io.FileOutputStream
import java.io.IOException
import java.util.Locale
import org.json.JSONException
import org.json.JSONObject

data class ReadYourVidSettings(
    val provider: String,
    val baseUrl: String,
    val apiKey: String,
    val model: String,
)

object ReadYourVidConfig {
    const val PROVIDER_CHATGPT = "chatgpt"
    const val PROVIDER_OPENROUTER = "openrouter"
    const val PROVIDER_OPENCODE = "opencode"
    const val PROVIDER_ANTHROPIC = "anthropic"
    const val PROVIDER_GEMINI = "gemini"
    const val PROVIDER_OPENAI_COMPATIBLE = "openai_compatible"

    val PROVIDERS: List<String> = listOf(
        PROVIDER_CHATGPT,
        PROVIDER_OPENROUTER,
        PROVIDER_OPENCODE,
        PROVIDER_ANTHROPIC,
        PROVIDER_GEMINI,
        PROVIDER_OPENAI_COMPATIBLE,
    )

    const val CHATGPT_BASE_URL = "https://api.openai.com/v1"
    const val OPENROUTER_BASE_URL = "https://openrouter.ai/api/v1"
    const val OPENCODE_BASE_URL = "https://opencode.ai/inference/go/openai/v1"
    const val ANTHROPIC_BASE_URL = "https://api.anthropic.com"
    const val GEMINI_BASE_URL = "https://generativelanguage.googleapis.com/v1beta"
    const val OPENAI_COMPATIBLE_BASE_URL = "https://api.openai.com/v1"

    const val OPENROUTER_DEFAULT_MODEL = "openrouter/auto"
    const val OPENCODE_DEFAULT_MODEL = "deepseek-v4.1-flash"
    const val ANTHROPIC_DEFAULT_MODEL = "claude-sonnet-5-6"
    const val GEMINI_DEFAULT_MODEL = "gemini-3.8-flash"

    private const val CONFIG_FILE_NAME = "readyourvid.toml"
    private const val TEMP_FILE_NAME = "readyourvid.toml.tmp"
    private const val CHATGPT_PLAN_SCOPE = "chatgpt.tokens.use.direct"

    fun configFile(context: Context): File = File(context.noBackupFilesDir, CONFIG_FILE_NAME)

    fun authFile(context: Context): File = File(configFile(context).absolutePath + ".auth.json")

    fun hasUsableChatGptCredentials(context: Context): Boolean {
        val file = authFile(context)
        if (!file.isFile) {
            return false
        }
        val json = try {
            JSONObject(file.readText(Charsets.UTF_8))
        } catch (error: IOException) {
            return false
        } catch (error: JSONException) {
            return false
        }
        if (!isNonBlankJsonString(json, "client_id") ||
            !isNonBlankJsonString(json, "ext_agent_host_id") ||
            !isNonBlankJsonString(json, "access_token") ||
            !isNonBlankJsonString(json, "refresh_token")
        ) {
            return false
        }
        val scopes = json.optJSONArray("scopes") ?: return false
        for (index in 0 until scopes.length()) {
            if (scopes.opt(index) == CHATGPT_PLAN_SCOPE) {
                return true
            }
        }
        return false
    }

    private fun isNonBlankJsonString(json: JSONObject, key: String): Boolean {
        val value = json.opt(key)
        return value is String && value.isNotBlank()
    }

    fun exists(context: Context): Boolean = configFile(context).isFile

    fun freshSettings(): ReadYourVidSettings = ReadYourVidSettings(
        provider = PROVIDER_CHATGPT,
        baseUrl = CHATGPT_BASE_URL,
        apiKey = "",
        model = "",
    )

    fun normalizeProvider(value: String?): String {
        val trimmed = value?.trim().orEmpty()
        return if (trimmed in PROVIDERS) trimmed else PROVIDER_OPENAI_COMPATIBLE
    }

    fun isOAuthProvider(provider: String): Boolean =
        provider == PROVIDER_CHATGPT || provider == PROVIDER_OPENROUTER

    fun presetBaseUrl(provider: String): String = when (provider) {
        PROVIDER_CHATGPT -> CHATGPT_BASE_URL
        PROVIDER_OPENROUTER -> OPENROUTER_BASE_URL
        PROVIDER_OPENCODE -> OPENCODE_BASE_URL
        PROVIDER_ANTHROPIC -> ANTHROPIC_BASE_URL
        PROVIDER_GEMINI -> GEMINI_BASE_URL
        else -> OPENAI_COMPATIBLE_BASE_URL
    }

    fun presetModel(provider: String): String = when (provider) {
        PROVIDER_OPENROUTER -> OPENROUTER_DEFAULT_MODEL
        PROVIDER_OPENCODE -> OPENCODE_DEFAULT_MODEL
        PROVIDER_ANTHROPIC -> ANTHROPIC_DEFAULT_MODEL
        PROVIDER_GEMINI -> GEMINI_DEFAULT_MODEL
        else -> ""
    }

    fun read(context: Context): ReadYourVidSettings {
        val file = configFile(context)
        if (!file.isFile) {
            return freshSettings()
        }
        val content = file.readText(Charsets.UTF_8)
        val provider = normalizeProvider(parseField(content, "provider"))
        val baseUrl = parseField(content, "base_url")?.takeIf { it.isNotBlank() }
            ?: presetBaseUrl(provider)
        val model = parseField(content, "model")?.takeIf { it.isNotBlank() }
            ?: presetModel(provider)
        val apiKey = parseField(content, "api_key") ?: ""
        return ReadYourVidSettings(provider = provider, baseUrl = baseUrl, apiKey = apiKey, model = model)
    }

    fun write(context: Context, settings: ReadYourVidSettings) {
        val directory = context.noBackupFilesDir
        if (!directory.isDirectory && !directory.mkdirs()) {
            throw IOException("Could not create the app config directory.")
        }
        val target = configFile(context)
        val temp = File(directory, TEMP_FILE_NAME)
        val content = buildString {
            append("provider = ").append(tomlString(settings.provider.trim())).append('\n')
            append("base_url = ").append(tomlString(settings.baseUrl.trim())).append('\n')
            append("model = ").append(tomlString(settings.model.trim())).append('\n')
            append("api_key = ").append(tomlString(settings.apiKey.trim())).append('\n')
            append("timeout_seconds = 180\n")
            append("context_budget_tokens = 200000\n")
            append("section_concurrency = 4\n")
            append("reasoning_effort = \"none\"\n")
        }
        if (temp.exists()) {
            temp.delete()
        }
        try {
            FileOutputStream(temp).use { output ->
                output.write(content.toByteArray(Charsets.UTF_8))
                output.fd.sync()
            }
            temp.setReadable(true, true)
            temp.setWritable(true, true)
            temp.setExecutable(false, false)
            if (!temp.renameTo(target)) {
                throw IOException("Could not save the config file.")
            }
            target.setReadable(true, true)
            target.setWritable(true, true)
        } catch (error: IOException) {
            temp.delete()
            throw error
        }
    }

    private fun parseField(content: String, key: String): String? {
        for (rawLine in content.lineSequence()) {
            val line = rawLine.trim()
            if (line.isEmpty() || line.startsWith("#")) {
                continue
            }
            val equals = line.indexOf('=')
            if (equals <= 0) {
                continue
            }
            if (line.substring(0, equals).trim() != key) {
                continue
            }
            return parseTomlString(line.substring(equals + 1).trim())
        }
        return null
    }

    private fun parseTomlString(raw: String): String? {
        if (raw.length < 2 || !raw.startsWith("\"") || !raw.endsWith("\"")) {
            return null
        }
        val body = raw.substring(1, raw.length - 1)
        val builder = StringBuilder(body.length)
        var index = 0
        while (index < body.length) {
            val character = body[index]
            if (character != '\\') {
                builder.append(character)
                index += 1
                continue
            }
            index += 1
            if (index >= body.length) {
                return null
            }
            when (body[index]) {
                'b' -> {
                    builder.append('\b')
                    index += 1
                }
                't' -> {
                    builder.append('\t')
                    index += 1
                }
                'n' -> {
                    builder.append('\n')
                    index += 1
                }
                'f' -> {
                    builder.append('\u000C')
                    index += 1
                }
                'r' -> {
                    builder.append('\r')
                    index += 1
                }
                '"' -> {
                    builder.append('"')
                    index += 1
                }
                '\\' -> {
                    builder.append('\\')
                    index += 1
                }
                'u' -> {
                    if (index + 4 >= body.length) {
                        return null
                    }
                    val code = body.substring(index + 1, index + 5).toIntOrNull(16) ?: return null
                    if (code !in 0..0xFFFF || code in 0xD800..0xDFFF) {
                        return null
                    }
                    builder.append(code.toChar())
                    index += 5
                }
                'U' -> {
                    if (index + 8 >= body.length) {
                        return null
                    }
                    val code = body.substring(index + 1, index + 9).toIntOrNull(16) ?: return null
                    if (code !in 0..0x10FFFF || code in 0xD800..0xDFFF) {
                        return null
                    }
                    builder.appendCodePoint(code)
                    index += 9
                }
                else -> return null
            }
        }
        return builder.toString()
    }

    private fun tomlString(value: String): String {
        val builder = StringBuilder(value.length + 2)
        builder.append('"')
        for (character in value) {
            when (character) {
                '\\' -> builder.append("\\\\")
                '"' -> builder.append("\\\"")
                '\b' -> builder.append("\\b")
                '\t' -> builder.append("\\t")
                '\n' -> builder.append("\\n")
                '\u000C' -> builder.append("\\f")
                '\r' -> builder.append("\\r")
                else -> {
                    if (character.code < 0x20 || character.code == 0x7F) {
                        builder.append("\\u")
                        builder.append(String.format(Locale.ROOT, "%04x", character.code))
                    } else {
                        builder.append(character)
                    }
                }
            }
        }
        builder.append('"')
        return builder.toString()
    }
}
