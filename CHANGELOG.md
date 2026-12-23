# Changelog

All notable changes to this project are documented in this file.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

## [0.1.0] - 2026-12-23

### Added

- Android app shell that runs the existing Rust server on loopback, hosts the web UI in a WebView, configures the OpenAI-compatible endpoint, API key, and model in an in-app settings screen, accepts shared YouTube links, and runs `yt-dlp` in-process through a Chaquopy Python bridge.
- AI provider connections: optional `provider` in `readyourvid.toml` (`openai_compatible` default, `chatgpt`, `openrouter`, `opencode`, `anthropic`, `gemini`) with provider base URL presets, native OpenAI Responses / Anthropic Messages / Gemini `generateContent` adapters, provider-aware model catalogues, context probes, and usage/cost reporting.
- Sign in with ChatGPT and OpenRouter OAuth PKCE on loopback routes, with protected `<config>.auth.json` credentials, refresh-token locking and validation, provider-qualified article cache keys, and native Android Settings provider selection and system-browser OAuth. No provider key is embedded in the APK. Sign in with ChatGPT is experimental; see the README for limits.
- Browse home with local YouTube search through `yt-dlp` flat metadata and video cards linking to articles.
- Followed channels stored in `~/.readyourvid/channels.json`, with add and remove forms and channel pages listing the latest videos.
- Prepare page before generation with the real video title and an article-language selector for original caption tracks and model-written destination languages.
- Localized video titles for the selected article language, with a fallback to the default metadata or the `YouTube video {id}` placeholder.
- Cancel and Retry controls on the article page, backed by a server cancel endpoint that cooperatively stops the in-flight generation and returns home via history replace.
- Android back gesture and back swipe navigate WebView history before exiting; shared links open the prepare page.
- Shared loading overlay with a spinner and contextual labels for web waits: search, video and channel loads, channel add and remove, and prepare submission. Android adds a native server-start spinner and a delayed WebView loading overlay for cold and native-initiated loads.
- Share as PDF on cached and finished streaming articles, with a print-friendly white-paper stylesheet that keeps the title, summary, key points, sections, and black underlined clickable links. Desktop uses `window.print()`; Android calls a loopback-restricted `ReadYourVidAndroid.sharePdf` bridge into `PrintManager` and `WebView.createPrintDocumentAdapter`.
- Model-written destination languages on the prepare page. Original languages are listed first alphabetically, translated articles after alphabetically, and destination languages exclude original primary languages. Destination generation uses the video's original transcript (or first original transcript available) and asks the model to write titles, summary, key points, and sections in the chosen language. YouTube auto-translated captions are never requested.
- Curated default selection never chooses a bare automatic track when an `-orig` track exists, and original audio detection accepts original format notes and non-dubbed default formats in addition to `language_preference == 10`.

### Changed

- Project branding is Read Your Vid with the tagline "Ready our vid in no time!"; the CLI binary and crate are `readyourvid`, the config directory is `~/.readyourvid/`, the cache directory is `~/.cache/readyourvid/`, and the Android package is `com.readyourvid.app`.
- Article prompts now write in the article language given in the prompt and treat another-language transcript as source material; prompt hash changed to `f0835078881ec899`.
- Web and Android UI follow the YouTube desktop design language: light `:root` and dark prefers-color-scheme `--readyourvid-*` tokens, local Roboto typography, a fixed 56px masthead search on every page, borderless media cards and search rows, a watch-style article column, and preserved white-paper print output.
- Article prompts now write in a blog voice with varied sentence rhythm, natural contractions, short paragraphs, subject-first summaries, distinct key points, full Markdown citations, no sign-off sections, and a 400-word ceiling.
- Prompt hash changed from `cc512f64e1dd762d` to `15afe75f87f3db0d`, then to `f0835078881ec899` with the article-language rules.
- Article cache keys include the selected language option alongside the video ID and provider-qualified model (`provider:model`); base caption VTT files stay cached by caption code and are shared across destination languages. Editing tuning fields or credentials while `readyourvid serve` runs reloads the model/provider snapshot.
- Cold runs always probe metadata before caption fetching, including with an explicit `--lang`. Per-video fetches are serialized through weak lock entries that prune when idle, and cache writes use atomic temp-file renames. Cached metadata records its mapped title-localization code in `info.lang` (empty when unlocalized); a missing or mismatched localized code drops the cached title instead of reusing another language's title, with no extra `yt-dlp` call.
- Destination tags map to yt-dlp supported metadata language codes (`zh-Hans` to `zh-CN`, `zh-Hant` to `zh-TW`, `pt-BR` to `pt`, `he` to `iw`, supported exact or primary fallback, otherwise omit `youtube:lang`), so metadata localization never breaks caption fetching.
- Caption fetches pass the selected language to `yt-dlp` metadata so titles prefer the chosen language with fallback.

### Fixed

- Android PDF export temporarily sets the WebView background to white and restores it when the print adapter finishes; `@page` declares a white page background so the dark app canvas never becomes a PDF margin border.

[0.1.0]: https://github.com/marco-brunetti/readyourvid/releases/tag/v0.1.0
