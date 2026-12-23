# Read Your Vid

Ready our vid in no time!

Turn a YouTube video into a readable article. Paste a URL, get a summary, key points, and one section per chapter with timestamp links back to the video.

The pipeline is transcript-first: it fetches metadata and captions with `yt-dlp`, keeps the video's own chapters as the skeleton, and asks the configured AI provider to rewrite each section into grounded prose. It never downloads audio or video.

## Requirements

- Rust toolchain `1.98.1` (pinned in `rust-toolchain.toml`; rustup installs it on first build)
- `yt-dlp` on your `PATH` (tested with 2026.12.12; Android pins that version)
- A connection to one supported AI provider: Sign in with ChatGPT (experimental), OpenRouter OAuth, OpenCode, Anthropic, Google Gemini, or any OpenAI-compatible chat completions endpoint such as a local router

## Quick start

```bash
cp readyourvid.example.toml readyourvid.toml
chmod 600 readyourvid.toml
$EDITOR readyourvid.toml      # set provider, base_url, model, and api_key as needed
```

```bash
cargo run --release -- 'https://www.youtube.com/watch?v=<video-id>'
```

Replace `<video-id>` with an 11-character YouTube video id.

Without `--config`, `readyourvid` reads `./readyourvid.toml`, then `~/.readyourvid/config.toml`. Environment variables `READYOURVID_LLM_PROVIDER`, `READYOURVID_LLM_BASE_URL`, `READYOURVID_LLM_MODEL`, and `READYOURVID_LLM_API_KEY` override individual fields.

## Releases

Pushing a tag matching `v*` (for example `v0.1.0`) runs `.github/workflows/release.yml` and publishes a GitHub Release at https://github.com/marco-brunetti/readyourvid/releases with:

- Desktop server binaries for Linux x86_64 (`x86_64-unknown-linux-gnu`), Windows x86_64 (`x86_64-pc-windows-msvc`), macOS x86_64 (`x86_64-apple-darwin`), and macOS arm64 (`aarch64-apple-darwin`) as `readyourvid-<tag>-<target>.tar.gz` or `.zip`. Each archive contains the `readyourvid` binary, `LICENSE`, and `readyourvid.example.toml`; the binary expects `yt-dlp` on `PATH`.
- An Android APK (`arm64-v8a`, package `com.readyourvid.app`): `readyourvid-<tag>-android-release.apk` when the four Android signing secrets are configured, otherwise the debug-signed sideload build `readyourvid-<tag>-android-debug.apk`. The APK name and version code come from the tag.
- `SHA256SUMS` covering every release asset.

## AI providers

`provider` is optional and defaults to `openai_compatible`, so configs written before providers existed keep working. Supported values are `openai_compatible`, `chatgpt`, `openrouter`, `opencode`, `anthropic`, and `gemini`.

| Provider | Default base URL | Auth |
| --- | --- | --- |
| `openai_compatible` | none, set `base_url` | `api_key` (any non-empty value for local servers) |
| `chatgpt` (experimental) | `https://api.openai.com/v1` | OAuth sign-in; tokens in `<config>.auth.json` |
| `openrouter` | `https://openrouter.ai/api/v1` | OAuth connector or `api_key` |
| `opencode` | `https://opencode.ai/inference/go/openai/v1` | `api_key` |
| `anthropic` | `https://api.anthropic.com` | `api_key` |
| `gemini` | `https://generativelanguage.googleapis.com/v1beta` | `api_key` |

Every provider uses its native API shape behind the same article pipeline: OpenCode, OpenRouter, and generic endpoints use OpenAI-compatible Chat Completions; ChatGPT uses the OpenAI Responses API with `store: false` and streaming; Anthropic uses Messages (`/v1/messages`, `anthropic-version`); Gemini uses `generateContent`. Usage, context limits, model catalogues, and costs are parsed per provider. ChatGPT plan usage has no per-token price, so its cost stays unknown and is not shown. If the provider supplies no cost, `readyourvid` estimates from catalogue prices when available and leaves cost unknown otherwise.

### Connect ChatGPT or OpenRouter

OAuth runs through the local server on loopback. Bind `readyourvid serve` to the default `127.0.0.1` (or let Android start its in-process server), then open:

- `/oauth/chatgpt/start`: Sign in with ChatGPT (experimental). The flow uses dynamic client registration, a persisted host id, PKCE S256, state and nonce checks, a `127.0.0.1` redirect at `/auth/callback`, RS256 ID-token validation against OpenAI's JWKS, and refresh-token rotation. Credentials are stored atomically in `<config>.auth.json` with owner-only permissions and never enter `readyourvid.toml`, logs, or the WebView. The callback writes `provider = "chatgpt"`, the default base URL, and the chosen model to the config. Sign in with ChatGPT plan usage depends on OpenAI's eligibility and plan rules; `readyourvid` does not charge for plan usage or gate it behind a paid tier.
- `/oauth/openrouter/start`: Connect OpenRouter. The callback exchanges the PKCE code for a user-owned API key, stores it in the config, and selects `openrouter/auto` when listed, otherwise the first listed model, otherwise falls back to `openrouter/auto`.

OAuth routes require a loopback `Host` and the server bound to `127.0.0.1` exactly. A server started with `--host 0.0.0.0` (or another non-loopback address) refuses the OAuth routes with a clear page; use API-key providers there. Other loopback bind addresses such as `::1` or `127.0.0.2` are also refused so the callback URL always matches `127.0.0.1`. `readyourvid serve` without `--config` resolves the default config path for OAuth, while the CLI still accepts environment-only configuration when no file exists.

For ChatGPT and OpenRouter on Android, the native Settings screen opens these routes in the system browser and reloads the saved config when you return.

The local `readyourvid.toml` and its sibling `<config>.auth.json` and `<config>.auth.json.lock` files are ignored by git. Keep the auth record owner-only and never commit it. Sign in with ChatGPT is experimental. OpenAI's open-source SIWC plan-usage eligibility is unconfirmed. The required SIWC UI is not implemented: there is no first-sign-in plan notice, no persistent `Using ChatGPT plan` indicator with a `Manage usage` link, no usage-limit action, no account switching, and no approved branding. Sign-out and remote token revocation are not implemented either.

## OpenCode Go

[OpenCode Go](https://opencode.ai/auth) is a subscription that serves many models through one OpenAI-compatible endpoint. Keep the profile outside the repository, for example at `~/.readyourvid/readyourvid.opencode.toml`, so the key never sits beside the code:

```bash
mkdir -p ~/.readyourvid
cp readyourvid.example.toml ~/.readyourvid/readyourvid.opencode.toml
chmod 600 ~/.readyourvid/readyourvid.opencode.toml
```

```toml
base_url = "https://opencode.ai/inference/go/openai/v1"
model = "deepseek-v4.1-flash"
api_key = "<your Go key from opencode.ai/auth>"
timeout_seconds = 180
context_budget_tokens = 200000
section_concurrency = 4
reasoning_effort = "none"
```

A repo-local `readyourvid.opencode.toml` remains a gitignored fallback.

Why these values:

- `timeout_seconds = 180`: cloud prompts with large transcripts can exceed the 60 s default.
- `context_budget_tokens = 200000`: OpenCode Go returns 404 for `/v1/models/capabilities`, so the budget must be set here.
- `section_concurrency = 4`: sections run in parallel against the cloud model. Lower it if you see rate limits.
- `reasoning_effort = "none"`: stops `deepseek-v4.1-flash` from spending about 6,500 hidden reasoning tokens and 70 s per section. Use `"low"` for some reasoning, or omit the key for the provider default.

Then list models, run one article, or start the server:

```bash
cargo run --release -- models --config ~/.readyourvid/readyourvid.opencode.toml
cargo run --release -- <youtube-url> --config ~/.readyourvid/readyourvid.opencode.toml
cargo run --release -- serve --config ~/.readyourvid/readyourvid.opencode.toml
```

`readyourvid models` prints every advertised model with context length and price, and marks the configured default. OpenCode Go requires a `x-opencode-session` header and a client user agent on chat requests; `readyourvid` sends both, one session id per run. Other useful models on Go: `glm-5.3-flash` (same price range), `glm-5.3` and `kimi-k3` (higher quality, roughly 9x and 22x the cost). Some models are Anthropic-Messages only and are not supported by this client.

**Reasoning models are slow by default.** `deepseek-v4.1-flash` and `qwen3.8-flash` spend thousands of hidden reasoning tokens per section unless told otherwise: about 70 s per section for DeepSeek and 92 s for Qwen at default effort, against 3 s with reasoning off and 5.6 s for `glm-5.3-flash`. Add `reasoning_effort = "none"` (or `"low"`) to the profile to tame them, or use `model = "glm-5.3-flash"`, which does not reason by default. Measured on one 14-section article: 161 s for `deepseek-v4.1-flash` at default reasoning versus 37 s for `glm-5.3-flash`.

A 14-section article costs about $0.01 on `deepseek-v4.1-flash`. With a hosted provider the transcript and generated article are sent to that provider; with a local endpoint they never leave the machine.

## Profiles and config files

`readyourvid` accepts one config file per run. There is no merging between files. Keep profiles and credentials outside the repository, for example at `~/.readyourvid/readyourvid.opencode.toml`, and pass the path with `--config ~/.readyourvid/readyourvid.opencode.toml`.

1. `--config <path>` (fatal if the path does not exist)
2. `./readyourvid.toml`
3. `~/.readyourvid/config.toml`
4. environment variables only

Repo-local `readyourvid.toml` and `readyourvid.<profile>.toml` remain a gitignored fallback. `.gitignore` ignores `readyourvid.toml`, `readyourvid.*.toml`, and their `<config>.auth.json` / `<config>.auth.json.lock` files. [readyourvid.example.toml](readyourvid.example.toml) is committed and documents every key.

| Key | Default | Meaning |
| --- | --- | --- |
| `provider` | `openai_compatible` | `openai_compatible`, `chatgpt`, `openrouter`, `opencode`, `anthropic`, or `gemini`; overridden by `READYOURVID_LLM_PROVIDER` |
| `base_url` | provider preset | endpoint URL, `http://` or `https://`; required for `openai_compatible`, optional for named providers |
| `model` | required | model id; `--model` overrides it for one run |
| `api_key` | required except `chatgpt` | provider key; never logged or rendered. ChatGPT uses `<config>.auth.json` instead |
| `timeout_seconds` | 60 | per-request timeout |
| `context_budget_tokens` | 100000 | transcript token ceiling; clamped to the model's advertised context minus 2,000 when the endpoint or provider catalogue reports it |
| `section_concurrency` | 3 | parallel section calls, clamped 1 to 8 |
| `propose_structure` | `auto` | `auto` uses a video's own chapters when it has two or more; `always` asks the model for subchapters |
| `reasoning_effort` | unset | optional, sent on OpenAI-compatible Chat Completions requests (OpenCode, OpenRouter, generic), for example `none` or `low`. It is not sent to ChatGPT Responses, Anthropic, or Gemini. Unset means the provider default, which for some models is heavy reasoning |

## Commands

```bash
readyourvid <url-or-id> [--config <path>] [--model <id>] [--lang <code>] [--json] [--refresh] [--yt-dlp-arg <arg>]
readyourvid models [--config <path>]
readyourvid serve [--config <path>] [--model <id>] [--host <addr>] [--port <port>]
```

- `--json` prints the same article as structured JSON.
- `--lang` chooses the article language: an original caption code or a destination language such as `fr` or `zh-Hans`. By default the video's original language is used.
- `--refresh` ignores the cached metadata and transcript and fetches again.
- `--yt-dlp-arg` passes an argument to `yt-dlp` verbatim, for example `--yt-dlp-arg --cookies-from-browser`.
- Progress and timings go to stderr. Stdout carries only the article.

### Web page

```bash
cargo run --release -- serve
```

Open `http://127.0.0.1:3000/`. The masthead search on every page submits to `/search`; the home page also has a followed channels list and paste-link form. Search uses `yt-dlp` flat metadata to list up to 12 videos; pasting a URL or video ID in the search box goes to the video's prepare page. Each card shows a thumbnail, duration, title, channel, and view count, and links to `/prepare/{id}` using the configured default model or the `serve --model` override.

The prepare page fetches the video's metadata, shows the real title, and offers an `Article language` selector. `Original languages` come first in alphabetical order and list the curated caption tracks YouTube provides (manual captions and original automatic captions). `Translated articles` follow in alphabetical order with destination languages that are not already available as originals. Choosing an original language and pressing Read it opens `/article/{id}?lang=...`, which fetches the title in the selected language when available and uses that transcript. Choosing a translated language uses the video's original transcript as the base (original audio language, else the first original transcript available), never requests YouTube auto-translated captions, and asks the model to write the structure titles, summary, key points, and sections in the chosen language. Direct `/article/{id}` links still use the default original language. Cached metadata records its mapped title-localization code in `info.lang`; empty means the default unlocalized title. When a later run requests a language that differs from a localized cached title, the cached title is dropped in favor of `YouTube video {id}` instead of being reused, while the shared base transcript is still reused without another `yt-dlp` call.

Wait points show a dimmed overlay with a spinner and a short label: `Searching YouTube` for searches, `Loading video` for video cards and the paste form, `Loading channel` and `Adding channel` or `Removing channel` for channels, and `Preparing the article` when opening an article. Android adds native spinners while the local server starts and during cold WebView loads.

Finished and cached article pages have a Share as PDF button. It opens the print dialog with a white-paper stylesheet that keeps the title, summary, key points, sections, heading hierarchy, and black underlined clickable timestamp links while hiding site chrome and controls. Desktop browsers use `window.print()`; the Android app uses a loopback-only JavaScript bridge to Android's print service so the PDF can be saved, printed, or shared.

While an article generates, Cancel stops the stream, cancels the server-side run, and returns home. A failed generation shows an error with Retry, which resets the page and starts a fresh stream, and Cancel.

Follow a channel by YouTube channel URL or 24-character channel ID. The list lives in `~/.readyourvid/channels.json`: adding a channel verifies it through `yt-dlp`, and removing it updates the file. A missing file means no followed channels; a corrupt file is reported instead of cleared. Opening a channel shows its latest 12 videos.

Paste a URL into the form and the page fills in as the summary and each section finish. The home page has a model dropdown populated from the selected provider's model catalogue, and the article header records the model that wrote it. Cached articles are keyed by video id, provider-qualified model (`provider:model`), and language, so two providers that share a model name do not reuse each other's article. The home page itself makes no `yt-dlp` calls; only searches, prepare pages, uncached article pages, channel adds, and channel pages do.

### Phone on the same WiFi

```bash
cargo run --release -- serve --config ~/.readyourvid/readyourvid.opencode.toml --host 0.0.0.0 --port 3000
```

The banner prints the URL to open on the phone. There is no authentication: anyone on that network can use the server, and the banner says so. The default bind stays `127.0.0.1`.

### Android app

The Android shell in `android/` runs the same Rust server in-process on `127.0.0.1` with an ephemeral port and shows the web UI in a WebView. It binds loopback only, runs in the foreground while the app process lives, and uses the same prompts, routes, cache, and article pipeline as the desktop server.

- First launch opens Settings. Choose a provider, then enter or connect its credentials and model. Fresh installs start on ChatGPT with `Continue with ChatGPT`; OpenRouter, OpenCode, Anthropic, Google Gemini, and a custom OpenAI-compatible endpoint are options in the same selector. The app writes the existing `readyourvid.toml` schema (including `provider`) to app-private storage, excluded from backup. ChatGPT tokens live in `<config>.auth.json` beside it with owner-only permissions.
- Switching the provider in Settings clears the API key field so a key entered for one vendor is never saved under another. The base URL and model fields reset to that provider's presets on every switch (blank model for ChatGPT and OpenAI-compatible, where OAuth supplies it or you enter it). ChatGPT and OpenRouter connections open the system browser against the local OAuth route; returning to Settings reloads the saved config and connected status.
- The strings state that the transcript is sent to the selected AI provider and that credentials stay on the device. A local OpenAI-compatible endpoint is the private option.
- The gear button in the WebView masthead reopens Settings; native status and error screens also show a Settings pill. Saving writes the config, restarts the embedded server, and reloads the WebView at the new port.
- Share a YouTube link (`youtu.be`, `watch?v=`, `shorts`, `live`, or `embed`) from the YouTube app to `readyourvid` to open `/prepare/{id}`, where the `Article language` selector appears. A shared link before the first setup opens after the first save.
- Back swipe and the system back gesture navigate the WebView history (article, prepare, home) and exit the app only at the start of that history.
- The article page shows the selected article language, localized video title when available, Cancel and Retry controls, and Share as PDF once the article finishes. Cold loads and server starts show native spinners; in-page waits use the shared web loading overlay.
- Share as PDF calls a `ReadYourVidAndroid` bridge limited to the embedded loopback server URL and port, then opens Android's print dialog with the white-paper print layout. The user can save as PDF, print, or share the PDF.
- `yt-dlp` runs in-process through Chaquopy instead of a subprocess. Desktop `readyourvid` and `readyourvid serve` keep the `yt-dlp` subprocess on `PATH`.
- WebView cleartext traffic is allowed only for `127.0.0.1` and `localhost`. Settings require `https://` for non-loopback base URLs; loopback `http://` endpoints are allowed for local servers. External links in the WebView open in the device browser. Provider API keys and ChatGPT OAuth tokens are never logged or exposed to the WebView, and no provider key is embedded in the APK.

See [android/README.md](android/README.md) for toolchain setup, the debug APK build, and device checks.

## Output

The Markdown starts with YAML front matter:

```yaml
title: "..."
url: "..."
video_id: "..."
language: "en"
section_count: 14
segmentation: official
prompt_hash: "..."
model: "deepseek-v4.1-flash"
compression_band: "120-400"
tokens: 24318
cost_usd: "0.0123"
```

Citations appear at most once per paragraph, at the end, and each section heading links to its time range. The pipeline retries a citation that falls outside its section, then strips it. If the model returns unusable chapter structure twice, the fallback keeps the video's own chapters, or uses five-minute sections when it has none.

## Cost

Every completion's usage is recorded. Each article stores `prompt_tokens`, `completion_tokens`, `cached_tokens`, `reasoning_tokens`, and `cost_usd`:

- Markdown front matter gains `tokens: <prompt+completion>` and, when known, `cost_usd: "<value>"`, after `compression_band`.
- `--json` carries the same values in a nested `usage` object.
- The CLI's final stderr line prints the article's token count and cost when known.
- The web article facts show tokens and cost, and the header shows the session total across completed generations in this process. Session totals reset on restart.

Cost is resolved per completion from the provider, then from the provider's model catalogue when the response carries no price. OpenCode Go can report `usage.opencode.allowance`, `usage.cost`, or `usage.opencode.list_cost`; Anthropic maps cache-read and cost fields when present; Gemini reports token counts and uses catalogue prices when available; ChatGPT Responses reports token usage but plan usage has no per-token price, so its cost stays unknown. When no source gives a price, cost is not shown and no number is invented. The provider is part of the article cache key while the article metadata keeps the real model id.

## Development

```bash
scripts/verify.sh          # fmt, clippy -D warnings, build, test
scripts/verify.sh status   # resolved root, stack, checks
```

Tests are offline: a fake `yt-dlp` on the child `PATH` and a loopback mock model server stand in for the network. CI runs `scripts/verify.sh` on GitHub Actions. The product spec lives in [SPEC.md](SPEC.md) and research notes live in [docs/research/](docs/research/). See [CONTRIBUTING.md](CONTRIBUTING.md) for contribution guidelines and [SECURITY.md](SECURITY.md) for reporting vulnerabilities.

## Legal

This project is not affiliated with, endorsed by, or sponsored by YouTube or Google. It fetches metadata and captions through `yt-dlp`; you are responsible for complying with YouTube's Terms of Service and with the terms of the AI provider you configure. Generated articles are AI output and may contain errors or omissions. The software is provided as-is under the MIT License, without warranty of any kind.

## Privacy and data handling

Read Your Vid has no accounts, analytics, telemetry, or trackers. What leaves your machine depends on the provider and endpoint you configure:

- `yt-dlp` requests video metadata, captions, search listings, and channel listings from YouTube.
- The browse UI loads video thumbnails directly from `https://i.ytimg.com/vi/{id}/mqdefault.jpg`, so your browser contacts `i.ytimg.com` for cards.
- Transcripts and article generation prompts are sent to the configured AI provider. Hosted providers receive them under their own terms; a local OpenAI-compatible endpoint such as a loopback router keeps them on your machine.

Local data stays in files you control:

- Config: `./readyourvid.toml` or `~/.readyourvid/config.toml`, plus optional profiles such as `~/.readyourvid/readyourvid.opencode.toml`.
- Followed channels: `~/.readyourvid/channels.json`.
- Metadata and transcript cache: `$XDG_CACHE_HOME/readyourvid/<video-id>/` (`info.json`, `info.lang`, and `<lang>.vtt`), defaulting to `~/.cache/readyourvid/<video-id>/` when `XDG_CACHE_HOME` is unset or empty. `--refresh` ignores the cached metadata and transcript.
- ChatGPT OAuth credentials: `<config>.auth.json` with owner-only permissions, plus `<config>.auth.json.lock`.
- Finished articles: held in memory for the life of the `readyourvid serve` process and not written to disk.

Credentials stay local. API keys and OAuth tokens are never logged or rendered in the WebView. The Android app keeps its config, auth record, and followed channels in app-private storage (excluded from backup) and its metadata and transcript cache in the app cache directory. The local web server binds `127.0.0.1` by default and has no authentication; `--host 0.0.0.0` exposes it to anyone on the network. OAuth routes only accept loopback `Host` requests and a server bound to `127.0.0.1`.

## Support

The source, releases, and issue tracker live at https://github.com/marco-brunetti/readyourvid. Report bugs and request features through the [GitHub issue tracker](https://github.com/marco-brunetti/readyourvid/issues). Read [CONTRIBUTING.md](CONTRIBUTING.md) before opening a pull request. Report security vulnerabilities privately as described in [SECURITY.md](SECURITY.md), not in a public issue.

## License

MIT License. Copyright (c) 2026 Marco Brunetti. See [`LICENSE`](LICENSE).

Not affiliated with YouTube.

## Credits

UI direction follows unslop by Damir Sokolovsky (@heydamir), CC BY 4.0, https://github.com/heydamir/unslop
