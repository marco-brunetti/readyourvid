# Provider model defaults for Read Your Vid

Written 2026-12-22. Question: verify the provider preset base URLs, model defaults, and Anthropic API version header against primary vendor documentation. Vendor facts come from the cited vendor pages, all accessed 2026-12-22. Project values come from `src/config.rs`, `src/llm/anthropic.rs`, `src/llm/models.rs`, `android/app/src/main/java/com/readyourvid/app/ReadYourVidConfig.kt`, and `android/app/src/main/res/values/strings.xml`. No live provider requests were made and no credentials were used.

## Preset audit

| Provider | Base URL | Model or hint | Auth and header | Status |
| --- | --- | --- | --- | --- |
| Anthropic | `https://api.anthropic.com` | `claude-sonnet-5-5` | `x-api-key`, `anthropic-version: 2026-10-21` | Base and header verified. Model is valid but legacy. Recommended default: `claude-sonnet-5-6`. |
| Gemini | `https://generativelanguage.googleapis.com/v1beta` | `gemini-3.8-flash` | `x-goog-api-key` | Verified. Stable previous-generation model, not deprecated. |
| OpenAI-compatible | `https://api.openai.com/v1` | hint `gpt-6.2-sol` | Bearer | Verified. Supports Chat Completions and Responses. Keep. |
| OpenRouter | `https://openrouter.ai/api/v1` | `openrouter/auto` | Bearer OAuth key | Verified Auto Router slug. Keep. |

The ticket's `anthropic-version: 2023-06-01` is the older documented version, not the current recommendation. The project code already sends `2026-10-21`. The OpenCode default `deepseek-v4.1-flash` was not re-researched.

## Findings

- **Anthropic.** The Messages API call is `POST https://api.anthropic.com/v1/messages` with `x-api-key` and `anthropic-version` ([Get started](https://platform.claude.com/docs/en/get-started)). The latest documented API version is `2026-10-21`; `2023-06-01` remains in the version history as an older version, and Anthropic recommends the latest ([API versions](https://platform.claude.com/docs/en/api/versioning)). `claude-sonnet-5-5` is a valid Claude API model ID with status Active (legacy), retirement not sooner than 2027-09-28, and a migration recommendation to `claude-sonnet-5-6` ([Sonnet 5.5](https://platform.claude.com/docs/en/models/sonnet-5-5/overview), [deprecations](https://platform.claude.com/docs/en/about-claude/model-deprecations)). `claude-sonnet-5-6` is the current Sonnet model, released 2026-12-21, Active (latest), with the same $2 input and $10 output per MTok, 1M context, and 128K output ([Sonnet 5.6](https://platform.claude.com/docs/en/models/sonnet-5-6/overview)). Recommended default: `claude-sonnet-5-6`. Anthropic's general "if unsure" starting point is `claude-opus-5-6` for most workloads ([Models overview](https://platform.claude.com/docs/en/models/overview)).
- **Gemini.** `gemini-3.8-flash` is a valid stable model ID, listed as a previous-generation Flash model and not deprecated ([Models](https://ai.google.dev/gemini-api/docs/models), [Gemini 3.8 Flash](https://ai.google.dev/gemini-api/docs/models/gemini-3.8-flash)). The documented endpoint is `POST /v1beta/models/{model}:generateContent`; official REST examples use `https://generativelanguage.googleapis.com/v1beta/models/gemini-3.8-flash:generateContent` and send the key in `x-goog-api-key` ([Generating content](https://ai.google.dev/api/generate-content), [Gemini 3.8 Flash REST example](https://ai.google.dev/gemini-api/docs/generate-content/whats-new-gemini-3.8), [API keys](https://ai.google.dev/gemini-api/docs/api-key)). Newer Gemini 4 models exist, but the preset remains valid.
- **OpenAI.** `gpt-6.2-sol` is a valid current model ID, marked Latest and described as the go-to model for everyday work; its page lists Chat Completions (`v1/chat/completions`) and Responses (`v1/responses`) as supported ([GPT-6.2 Sol](https://developers.openai.com/api/docs/models/gpt-6.2-sol)). The API base is `https://api.openai.com/v1` with Bearer auth ([API overview](https://developers.openai.com/api/reference/overview)). Keep `gpt-6.2-sol` as the example hint. `gpt-6.3-astra` is the flagship alternative ([Models](https://developers.openai.com/api/docs/models)).
- **OpenRouter.** `openrouter/auto` is the documented Auto Router slug. Sending it as `model` works with Chat Completions `messages` and Responses `input`; the router requires conversational input and rejects the legacy `prompt` field ([Auto Router](https://openrouter.ai/docs/guides/routing/routers/auto-router)). The project sends messages, so the preset is compatible.

## Recommendation

Update the Anthropic default model from `claude-sonnet-5-5` to `claude-sonnet-5-6`, and keep the Anthropic version header at `2026-10-21`, not `2023-06-01`. Keep the Gemini base, `x-goog-api-key` auth, and `gemini-3.8-flash`; keep the OpenAI-compatible base and `gpt-6.2-sol` hint; keep `openrouter/auto`; leave OpenCode `deepseek-v4.1-flash` unchanged.
