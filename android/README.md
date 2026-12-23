# Read Your Vid Android app

Sideloaded debug APK that runs the Rust server in-process on `127.0.0.1:0`, hosts the
existing web UI in a WebView, and runs `yt-dlp` in-process through Chaquopy Python.
Target: `com.readyourvid.app`, minSdk 24, `arm64-v8a` only.

## Pinned toolchain

| Tool | Version |
| --- | --- |
| JDK | Temurin 17.0.21.1+2 |
| Gradle | 8.14.9 (wrapper) |
| Android Gradle Plugin | 8.13.2 |
| Kotlin | 2.2.21 |
| Chaquopy | 17.2.0 |
| Python (app and build) | 3.13 |
| compileSdk / targetSdk | 36 |
| build-tools | 36.0.0 |
| NDK | 28.2.13676358 (r28c) |
| Rust target | aarch64-linux-android |
| cargo-ndk | 4.1.2 |

Python packages: `yt-dlp 2026.12.12`, `certifi 2026.11.20`, `requests 2.34.2`,
`urllib3 2.8.0`, `charset-normalizer 3.5.3`, `idna 3.21`, `pycryptodomex 3.21.0`,
`brotli 1.1.0`.

Python 3.13 is required because Chaquopy's native package repository has cp313
arm64-v8a wheels for `pycryptodomex` and `brotli` and no cp314 wheels.

## Setup once

```sh
scripts/android-toolchain.sh setup
source ~/.local/android-toolchain/env.sh
```

The script installs everything under `$HOME/.local/android-toolchain` without sudo:
JDK, CPython 3.13, Gradle, Android cmdline-tools, platform-tools, platform 36,
build-tools 36.0.0, NDK r28c, Rust target `aarch64-linux-android`, and `cargo-ndk`. It
writes `$HOME/.local/android-toolchain/env.sh` and `android/local.properties` (ignored by
git). Check with `scripts/android-toolchain.sh check`.

## Build

```sh
scripts/build-android.sh
```

The script sources `env.sh`, builds the Rust cdylib with
`cargo ndk -t arm64-v8a -P 24 -o android/app/src/main/jniLibs build --release --lib`,
runs `./gradlew assembleDebug`, and prints the APK path.

Direct Gradle build after sourcing `env.sh`:

```sh
cd android
./gradlew assembleDebug
```

The Gradle `buildRustAndroid` task runs before `preBuild`, so a direct
`./gradlew assembleDebug` also rebuilds the Rust library. Pass `-PskipRustAndroid=true`
to skip that task when the library is already built.

Output: `android/app/build/outputs/apk/debug/app-debug.apk`.

For an x86_64 emulator debug build (adds the x86_64 ABI alongside arm64-v8a):

```sh
rustup target add x86_64-linux-android
cd android
./gradlew --no-daemon assembleDebug -PextraAbi=x86_64
```

## Install

```sh
adb install -r android/app/build/outputs/apk/debug/app-debug.apk
```

## AI providers and credentials

Native Settings starts on the provider selector. Options are ChatGPT, OpenRouter, OpenCode, Anthropic, Google Gemini, and OpenAI-compatible, matching the Rust config values `chatgpt`, `openrouter`, `opencode`, `anthropic`, `gemini`, and `openai_compatible`. Fresh installs default to ChatGPT; configs without `provider` are read as `openai_compatible`. Preset base URLs and model defaults come from `ReadYourVidConfig`: OpenRouter `openrouter/auto`, OpenCode `deepseek-v4.1-flash`, Anthropic `claude-sonnet-5-6`, Gemini `gemini-3.8-flash`, and the OpenAI-compatible hint `gpt-6.2-sol`.

Sign in with ChatGPT is experimental. OpenAI's open-source SIWC plan-usage eligibility is unconfirmed, and the required SIWC UI plus sign-out and remote token revocation are not implemented. See the main [README's ChatGPT section](../README.md#connect-chatgpt-or-openrouter) for the limits.

- Switching providers clears the API key field. Save writes `provider`, `base_url`, `model`, and `api_key` (empty for ChatGPT) with private app storage permissions and no backup.
- `Continue with ChatGPT` (experimental) and `Connect OpenRouter` start the embedded loopback server if needed and open `http://127.0.0.1:<port>/oauth/chatgpt/start` or `/oauth/openrouter/start` in the system browser with `Intent.ACTION_VIEW`. Returning to Settings reloads the saved config and connected status; saving restarts the server as before.
- ChatGPT writes `<config>.auth.json` beside the app-private `readyourvid.toml`; OpenRouter writes its returned key into `readyourvid.toml`. Tokens and keys are never logged or exposed to the WebView, and no provider key is embedded in the APK.
- The Settings strings state that transcripts are sent to the chosen AI provider and credentials stay on this device. Native Settings remains the only settings screen; no AndroidX browser dependency was added.

## Device smoke checks

1. First launch opens Settings. Confirm the provider selector lists ChatGPT, OpenRouter, OpenCode, Anthropic, Google Gemini, and OpenAI-compatible. Switch providers and confirm base URL/model presets update, field visibility changes for ChatGPT, and the API key field clears. Save a real OpenAI-compatible endpoint or connect ChatGPT/OpenRouter.
2. Home loads in the WebView from `http://127.0.0.1:<port>/` with search, followed
   channels, and the paste form.
3. Search `sample video`; confirm the `Searching YouTube` spinner overlay appears, then open
   a card and confirm `Loading video` appears while the prepare page loads.
4. On prepare, confirm the real video title and `Article language` selector: `Original
   languages` first in alphabetical order, then `Translated articles` in alphabetical
   order with original languages excluded.
5. Choose a translated language, confirm `Preparing the article` appears, the article
   page shows the real title and selected language, and the article streams to
   completion in that language. Confirm Cancel and Retry work while streaming and after
   a failure.
6. Tap Share as PDF on the finished or cached article and confirm the system print
   dialog opens with a white-paper preview: black readable text, title, summary, key
   points, sections, and underlined timestamp links, with no web chrome.
7. Share a YouTube link from the YouTube app to readyourvid and confirm it opens `/prepare/{id}`
   with the native loading spinner while the server starts or the page loads.
8. Use back swipe from the article page to return to prepare and home before exiting.
9. Rotate the phone and confirm the server and WebView still work.
10. Change the API key, provider, or base URL in Settings and confirm the server restarts and still
    generates. For ChatGPT and OpenRouter, return from the system browser after sign-in and confirm Settings refreshes to the connected provider without tapping Save first.

## Emulator smoke check

An API 35 x86_64 emulator run on 2026-12-21 verified the debug APK with a mock OpenAI-compatible endpoint reached through `adb reverse`:

- First launch opened Settings; saving base URL, API key, and model started the embedded server and loaded home in the WebView.
- Embedded Chaquopy `yt-dlp` returned real YouTube search results through `/search`.
- The full SSE article stream completed with real YouTube captions and the mock endpoint.
- Sharing `https://youtu.be/testvideo02` opened the prepare page in the WebView.
- Rotation kept the server and WebView working; reopening Settings and saving returned to the WebView without a crash.
- No app fatal errors appeared in logcat.

The debug APK has also been installed and checked on a physical arm64-v8a phone with the real OpenCode Go endpoint.

## Phone smoke checks

On 2026-12-21 the arm64-v8a debug APK on the test phone was checked with a real OpenCode Go endpoint:

- Cold sharing `https://youtu.be/testvideo01` showed the native `Loading video` spinner overlay, then the prepare page with the real video title and `Article language` selector.
- The selector listed `Original languages` first alphabetically (`English (Original)`, `French (Original)`, `German (Original)`, and so on), then `Translated articles` alphabetically starting with `Afrikaans`, `Arabic`, `Bengali`, excluding original languages.
- Selecting `Chinese (Simplified)` and tapping Read it showed the `Preparing the article` spinner overlay, then the article page with the real title, `zh-Hans` language, streaming progress, and Chinese summary, key points, and sections. The cache stored `en-orig.vtt` as the base transcript, not the destination code.
- Share as PDF opened the system print dialog with a 5-page white-paper preview: black readable text, title, source URL, summary, key points, and section headings with underlined timestamp links, with web chrome hidden.
- On home, searching `sample video` showed the `Searching YouTube` spinner overlay; opening a result card showed `Loading video`. Back navigation returned to prepare and exited at the start of cold-share history. No app fatal errors appeared in logcat.

## Notes

- Desktop `readyourvid serve` and the subprocess `yt-dlp` path are unchanged.
- Share as PDF in the WebView uses a `ReadYourVidAndroid` JavaScript bridge that only accepts the embedded `http://127.0.0.1:<serverPort>` URL, then calls `PrintManager.print` with `WebView.createPrintDocumentAdapter`. Desktop browsers use `window.print()` and the same `@media print` white-paper stylesheet.
- Android shows a native status spinner while starting the local server and a delayed spinner overlay for native-initiated WebView loads. Web-initiated waits use the shared page overlay with contextual labels.
- Local builds produce the debug-signed sideload APK. Tag releases are built by `.github/workflows/release.yml`: when all four repository secrets `ANDROID_KEYSTORE_BASE64`, `ANDROID_KEYSTORE_PASSWORD`, `ANDROID_KEY_ALIAS`, and `ANDROID_KEY_PASSWORD` are set, CI signs the release APK with `zipalign` and `apksigner`; otherwise CI publishes a debug-signed fallback APK. No signing material is stored in the repository. No Play Store packaging.
- `yt-dlp-ejs` and `deno` are not bundled. If YouTube blocks the free embedded path on
  device, report the failure before adding a paid or cookie-based workaround.
- Settings require `https://` for non-loopback base URLs. Loopback `http://` endpoints are
  allowed for local servers. The network security config limits WebView cleartext to
  loopback; native Rust and CPython sockets are not governed by that config.
- Native Settings writes the provider-aware `readyourvid.toml` schema to `noBackupFilesDir`. ChatGPT OAuth credentials live beside it in `<config>.auth.json`. Both Kotlin (Save) and the Rust server (OAuth config rewrite) write `readyourvid.toml`; Rust owns the `.auth.json` record and locks, while Kotlin parses the auth file only to check whether ChatGPT is connected.
- Gradle plugin and Python package versions are pinned, but Maven transitive dependencies
  and pip downloads are not hash-locked. The first build needs network access.
- The build toolchain is currently Linux x86_64 only. It installs under
  `$HOME/.local/android-toolchain` without sudo.
