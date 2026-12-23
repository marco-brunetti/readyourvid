# Read Your Vid — Product & Technical Specification (MVP)

| Field | Value |
|---|---|
| Status | Draft v0.2 — MVP (local-first) |
| Date | 2026-12-04 |
| Working name | Read Your Vid (`readyourvid`) |
| Audience | Product, design, engineering |
| Scope | MVP (local-first) + v1 hosted path (§24) |

> **One-liner:** A YouTube-like interface where clicking a video opens an AI-generated blog article — summary on top, one section per chapter, timestamp links — built transcript-first in Rust.

> **North star:** the hosted public app is out of scope for this MVP. This spec is the MVP: local-first, paste-URL-first, single LLM provider, local file cache, no accounts.

---

## 1. Summary

Read Your Vid lets people consume YouTube content by reading instead of watching. The user pastes a YouTube URL or video ID; the app fetches metadata and captions via `yt-dlp`, segments the transcript by chapter, and uses an LLM to rewrite each segment into grounded prose. The result is a blog-like article: a summary on top, key points, and one section per chapter with timestamp links back to the original video.

The system is **transcript-first**. A 20-minute video is hundreds of megabytes; its transcript is tens of kilobytes. No audio or video is downloaded or processed.

The backend is a **single Rust binary** on the user's machine, bound to localhost. It uses `yt-dlp` for metadata and captions (no YouTube API key), one LLM provider with the user's own key, and a local file cache for metadata and captions plus an in-memory article cache.

---

## 2. Problem & opportunity

### 2.1 Why people want this

- **Situational:** commuting, at work, in a quiet place, on a metered connection, or unable to play audio.
- **Accessibility:** deaf and hard-of-hearing users; cognitive load; non-native speakers who read faster than they listen.
- **Efficiency:** skimming, searching, quoting, and revisiting content is far easier in text.
- **Bandwidth and cost:** reading works on low-end devices and poor connections.
- **Retention:** a structured article is easier to save, share, and cite than a timestamped video.

### 2.2 Why existing tools fall short

- Generic summarizers produce a wall of text and discard the video's chapter structure.
- Many require downloading media or running speech-to-text, which is slow, expensive, and legally riskier.
- Chat-style "ask the video" tools are not skimmable and do not preserve coverage.
- Transcript dumps are unstructured, repetitive, and full of filler.

### 2.3 Opportunity

Deliver a **readable, complete digest** — not a transcript, not a short abstract — with minimal infrastructure and a cache-first experience.

---

## 3. Goals and non-goals

### 3.1 Goals

| ID | Goal | Success signal |
|---|---|---|
| G1 | Reading is faster than watching | Cached article interactive in < 400 ms p95 |
| G2 | Preserve structure | 100% of chapters represented in output |
| G3 | Summary first | TL;DR + key points above the fold |
| G4 | Lightweight | Transcript-only pipeline; no media download; < 300 MB RSS per node |
| G5 | Fast and cheap | Cold 20-min video < 20 s p95; < $0.004 per article |
| G6 | Trustworthy | No unsupported claims; provenance shown; easy takedown |
| G7 | Accessible and indexable | WCAG 2.2 AA; SSR article pages; Lighthouse a11y ≥ 95 |

### 3.2 Non-goals (MVP)

- No accounts, no personalized feed, no prewarming, no hosted deployment.
- No ASR or YouTube auto-translated captions. Model-written destination articles use an original transcript.
- No full reader features (export, themes, transcript view, i18n, history, admin UI).
- No 3h/40-section support; cap at 2h / 30 sections.
- No YouTube Data API key; metadata + captions via `yt-dlp`.
- No multi-provider metadata (Invidious, local index).

---

## 4. MVP scope

### 4.1 In scope

- Local browse home: search YouTube through `yt-dlp` flat listings, follow channels stored in `~/.readyourvid/channels.json`, and open a channel page with its latest videos. Video cards link to `/prepare/{id}` and use the configured default model.
- Prepare page before generation: fetches video metadata, shows the real video title, and offers an `Article language` selector with original caption languages first in alphabetical order and model-written destination languages after in alphabetical order, excluding destination languages already available as originals. Choosing a language opens `/article/{id}?lang=...`; direct `/article/{id}` keeps the default original language.
- Paste URL/ID → metadata + original captions → segment by chapter → LLM rewrite → SSR article page with summary, key points, per-chapter sections, timestamp links. Original-language choices use that caption track; destination choices use a base original transcript and the model writes titles, summary, key points, and sections in the destination language. YouTube auto-translated caption tracks are never requested or used. Article titles use the selected language when `yt-dlp` provides a translation, falling back to the default or `YouTube video {id}`.
- SSE streaming of the summary and sections, with Cancel and Retry controls on the article page and a server cancel endpoint that cooperatively stops the in-flight run.
- Loading feedback with a shared spinner overlay and contextual labels on web waits (search, video and channel loads, channel add/remove, prepare submission) plus Android native server-start and cold WebView loading spinners.
- Share as PDF on the article page: print-friendly white paper layout with preserved title, summary, key points, sections, and clickable black links. Desktop uses the browser print dialog; Android opens the system print dialog through a loopback-only WebView bridge so the user can save or share the PDF.
- Cache + singleflight keyed by `(video_id, provider:model, language)`.
- Android app shell running the same server in a WebView, with in-app endpoint settings, shared-link prepare entry, loading spinners, Share as PDF, and back navigates WebView history before exiting.
- Local-only binding (localhost).
- One LLM provider with user key.

### 4.2 Out of scope (deferred)

- Hosted search UI with a shared result cache, personalized recommendation feed, YouTube account login, and subscription sync.
- Hosted deployment, accounts, takedown, prewarming.
- Multi-provider metadata, ASR, full reader features.

---

## 5. User experience

### 5.1 Flow

1. User searches on the home page, opens a followed channel, or pastes a YouTube URL or video ID.
2. A pasted URL or video ID opens `/prepare/{id}` (carrying the selected model when non-default); search results and cards also link there. The prepare page fetches metadata, shows the real title, and offers an `Article language` selector: `Original languages` first in alphabetical order, then `Translated articles` after in alphabetical order.
3. Choosing a language opens `/article/{id}?lang=...`; direct `/article/{id}` links use the default original language. Metadata and captions are fetched via `yt-dlp` (`--dump-single-json` + subtitle files). Original choices use the selected caption track. Destination choices pick a base original transcript (original audio language, else first original transcript available), fetch only that caption code, map the destination to a supported `youtube:lang` metadata tag for title localization, and have the model write the article in the destination language. YouTube auto-translated captions are never requested.
4. Transcript is segmented by chapter (from `yt-dlp` chapter markers or LLM-detected segments).
5. LLM proposes structure, summary, key points, and grounded prose in the article language; a transcript in another language is used as source material without adding claims.
6. Article page renders: localized title, summary on top, key points, one section per chapter with timestamp links.
7. SSE streams the summary and sections as they are generated. While streaming the page shows Cancel, which stops the stream, cancels the server-side run, and returns home; a failure shows Cancel and Retry, and Retry resets the page and starts a fresh stream.
8. Finished and cached article pages offer Share as PDF for a print-friendly white-paper PDF with preserved sections and clickable timestamps.

### 5.2 UI

- Home page: search form, followed channels list with add and remove forms, and the paste-link form. A followed channel is added by channel URL or channel ID and stored in `~/.readyourvid/channels.json`.
- Search and channel pages show video cards with a thumbnail, duration, title, channel name, and view count when present. The whole card links to `/prepare/{id}`.
- Prepare page: shows the real video title and an `Article language` selector. `Original languages` lists curated original caption tracks alphabetically; `Translated articles` follows alphabetically with catalog destination languages whose primary language is not already original. The default remains an original language, and a hint explains that translated articles use the original transcript. Submitting opens the article in the chosen language.
- Browse pages use the configured default model or the `serve --model` override; they add no second model selector.
- A model selector on the home paste form, populated from the endpoint's model list. Its options show context and price when the endpoint reports them. With no list, no selector appears and the configured model is used.
- Article page: localized video title, summary, key points, chapter sections with timestamp links, Share as PDF, and Cancel/Retry controls while generating or after a failure. The header records the model and article language that wrote the article.
- Loading waits use a dimmed overlay with a spinner and contextual text for searches, video and channel navigation, channel add/remove, and prepare submission. Article streaming keeps its progress bar and steps.
- Android app: opening a shared YouTube link goes to `/prepare/{id}`, with a native spinner during server start and cold page loads. Back swipe and the system back gesture navigate WebView history and exit only at the start. Share as PDF opens the system print dialog with the white-paper print layout.
- No video playback, no media download.

---

## 6. Architecture

### 6.1 Stack

- **Rust** single binary (`readyourvid`), localhost binding.
- **yt-dlp** sidecar for metadata + captions (no YouTube API key).
- **One LLM provider** (user key) — e.g. OpenAI-compatible API.
- **File-based cache** for video metadata and transcripts plus an in-memory article cache.
- **SSR + HTMX** for the article page. In this slice the page is SSR plus a small inline `EventSource` script, because streaming needs `EventSource` and HTMX has no native SSE support. HTMX is deferred until an interaction needs it.
- **SSE** for streaming.

### 6.2 Pipeline

1. Parse URL/ID → normalize to video ID.
2. `yt-dlp --dump-single-json` → metadata (title, duration, chapters, captions), mapping the output language to a yt-dlp supported `youtube:lang` metadata code for localized titles with fallback to the default.
3. Resolve the language plan: a curated original caption code uses that track; a destination catalog code selects a curated base original transcript (original audio language from format preference or original note, else first original transcript available). Fetch only the base caption code via `--sub-langs`, store the VTT under the base code, and parse cues. Destinations are never requested as caption tracks.
4. Segment by chapter (deterministic from chapter markers; LLM inside chapters). When a video already has two or more real chapters, the chapters are used directly and no structure call is made; `propose_structure = "always"` forces a proposal that may add subchapters.
5. LLM rewrite per segment → grounded prose, run with bounded concurrency (default 3, `section_concurrency`) while events are emitted in section order. Prompts name the article language; when transcript and article language differ, the model translates the meaning without adding claims.
6. Summary + key points generated first (streaming) in the article language.
7. Cache the finished article in memory keyed by `(video_id, provider:model, language)` with singleflight per key, and cache metadata and base VTT files on disk. Cold runs always probe metadata first to resolve the language plan; cached metadata skips the probe when `info.lang` matches the requested metadata language or is explicitly empty (unlocalized default), and cached base VTT skips caption fetching. A missing sidecar or localized tag mismatch drops the cached title instead of reusing another language's title. Metadata and caption fetches for one video share a per-video lock, and cache files are written atomically with the sidecar cleared before the pair is replaced.

### 6.3 Caching

- Video metadata and captions are cached in files under `$XDG_CACHE_HOME/readyourvid/<video-id>/` (`info.json`, `info.lang`, and `<lang>.vtt`), defaulting to `$HOME/.cache/readyourvid/<video-id>/` when `XDG_CACHE_HOME` is unset or empty.
- Finished articles are cached in memory for the life of the `readyourvid serve` process, keyed by `(video_id, provider:model, language)`, where the language is the selected option code (an original caption code or a destination language tag). The store has a fixed capacity of 256 entries and evicts the oldest finished key first.
- Base caption VTT files are cached by caption code and shared across destination languages; the article cache remains separate per selected language option.
- Cached metadata `info.json` stores its mapped yt-dlp localization code in `info.lang` (empty when unlocalized). An explicit empty sidecar preserves the unlocalized default title; a missing or mismatched sidecar clears the cached title so a title localized for another language never enters a prompt or article.
- Singleflight: one in-flight article request per cache key. Concurrent fetches for the same video across language keys are serialized, and cache files are written via temp file rename.
- Cancellation is cooperative: a cancel signals the in-flight run's token, in-flight LLM requests are dropped, blocking `yt-dlp` work finishes, and a cancelled run is never cached. The in-flight entry ends with a `Generation cancelled.` error event.
- The file cache has no TTL; `--refresh` bypasses the read path. The in-memory article cache resets when the server process stops.

---

## 7. Data model

### 7.1 Cache layout

```text
$XDG_CACHE_HOME/readyourvid/<video-id>/info.json   raw `yt-dlp -J` output
$XDG_CACHE_HOME/readyourvid/<video-id>/info.lang   metadata localization code for `info.json`
$XDG_CACHE_HOME/readyourvid/<video-id>/<lang>.vtt  chosen caption track
```

When `XDG_CACHE_HOME` is unset or empty the root is `$HOME/.cache/readyourvid`. Writes use a temporary file in the same directory and rename it into place. On Android the cache root is the app cache directory under `readyourvid/`. Finished articles live only in the in-memory article cache and are not written to disk.

### 7.2 Metadata

- `video_id`, `title`, `duration`, `chapters` (from `yt-dlp`), `captions` (subtitle files).

---

## 8. LLM pipeline

### 8.1 Prompts

- **Summary:** "Summarize this video in 3-5 sentences. Include key points."
- **Per chapter:** "Rewrite this chapter into grounded prose. Do not add claims not in the transcript."
- **Article language:** Structure titles, summary, key points, and sections are written in the ARTICLE LANGUAGE given in the prompt. When the transcript is in another language, it is the source material and the model writes the article in the requested language without adding or dropping claims. Prompt hash changed to `f0835078881ec899`.
- **Citations:** at most one per paragraph, at the end of the paragraph after the final sentence, never mid-paragraph or mid-sentence. Every link stays inside its section's range.
- **Style:** the prompts combine positive voice and rhythm guidance with short imperative rules narrowed from `unslop` to article prose. Write as an informed narrator about the subject, not the video, preserve the transcript's momentum and stance, vary sentence length, use natural English contractions, and allow occasional "you" or "we" with no questions, including rhetorical questions, and no chatbot phrasing. Sections open on concrete detail, use 2 to 5 short paragraphs, place at most one citation per paragraph at the end and never mid-paragraph, treat the requested word count as a ceiling with no section allowed over 400 words, and leave out channel housekeeping with no separate section for sign-offs. Summaries are subject-first with distinct key points and exact numbers and qualifiers. Existing bans stay: no em dashes or dashes used as dashes, active voice, plain words and numbers, no AI vocabulary, no "not just X, but Y", at most one "may", no generic conclusion, sentence case headings.

### 8.2 Constraints

- No unsupported claims; provenance shown (timestamp links).
- Article language follows the selected original caption language or the chosen destination language written by the model from an original transcript; YouTube auto-translated captions are not used and 120 to 400 words per section remains the ceiling.
- Cap: 2h / 30 sections.

---

## 9. Streaming

- SSE endpoint: `/api/article/{video_id}/stream`, accepting the same `model` and `lang` query parameters as the article page.
- Events: `stage`, `summary`, `key_points`, `section`, `done`, plus `error` when generation fails or is cancelled.
- `stage` names the pipeline phase (`reading_transcript`, `proposing_structure`, `summarising`, `key_points`, `writing_sections`, `ready`) and is sent before that phase's work starts.
- Summary streams first; sections stream as generated.
- Cancel endpoint: `POST /api/article/{video_id}/cancel` with the same `model` and `lang` query parameters returns 204 and signals the matching in-flight run. The stream ends with one `error` event carrying `Generation cancelled.` and no `done` event; the cancelled article is not cached.
- The article page shows Cancel while streaming and Retry after an error. Cancel closes the stream, posts the cancel request, and replaces history with `/` so back does not reopen the cancelled shell. Retry resets the page and starts a fresh stream.
- The server binds `127.0.0.1` only and holds finished articles in memory, so a reload is served without regenerating. Finished articles are not persisted to disk.

---

## 10. Feedback

Feedback is not implemented in the local MVP. The server exposes no feedback endpoint and the article page has no rating controls.

---

## 11. Security & privacy

- Loopback binding by default (`127.0.0.1`). `readyourvid serve --host <ADDR>` opts into another interface, for example `--host 0.0.0.0` for a phone on the same WiFi. A non-loopback bind prints a warning that there is no authentication and anyone on the network can use the server.
- The HTTP layer accepts only a loopback name or an IP literal whose port matches the bound port, never a domain name, which blocks DNS rebinding. Cross-origin requests to `yt-dlp`-backed and generation routes (search, channel, prepare, article, stream, and cancel) and form posts are refused unless the origin matches the same rule.
- User's own LLM key (stored in config, not in the cache).
- Provider choice is a config decision. With a local OpenAI-compatible endpoint, transcript and article never leave the machine. With a hosted endpoint such as OpenCode Go, the transcript and the generated article are sent to that provider. Record which profile a run used; the article carries `model` in its front matter.
- Model choice is per run and per page load: `--model` overrides the config default, and the selector passes the choice through the URL. Only models the endpoint advertises are accepted by the server.
- No accounts, no tracking, no takedown (local-first).
- Transcript and metadata cached in local files under `$XDG_CACHE_HOME/readyourvid/` (default `~/.cache/readyourvid/`); finished articles are held in memory for the life of the server process.

---

## 12. Performance

- Cached article: < 400 ms p95.
- Cold 20-min video: < 20 s p95.
- < $0.004 per article (one LLM call per chapter + summary).
- Each completion's usage is recorded per article (prompt, completion, cached, and reasoning tokens, plus cost when the provider or model catalogue gives a price) and summed into an in-memory session total for the web UI.
- Wall time scales with the model's throughput and the section count, divided by the effective concurrency. On a local 8B model with three parallel section calls, a 14-section video runs in about 400 s; sequential was about 660 s.
- The budget check clamps to the model's advertised context from `GET /v1/models/capabilities` when the endpoint reports it, minus a 2,000-token reserve.

---

## 13. Testing

- Unit tests for URL parsing, chapter segmentation, LLM prompt construction.
- Integration tests for `yt-dlp` sidecar (mocked).
- E2E test: paste URL → article page renders.

---

## 14. Deployment

- Single Rust binary on localhost.
- Two entry points: `readyourvid <url>` writes the article to stdout, and `readyourvid serve [--host <ADDR>] [--port <PORT>]` serves it; the host defaults to `127.0.0.1`.
- Android app shell in `android/` runs the same server in-process on loopback inside a WebView, writes the same config schema to app-private storage, opens shared YouTube links on `/prepare/{id}`, shows native server-start and cold WebView spinners, prints through a loopback-only `ReadYourVidAndroid.sharePdf` bridge to `PrintManager` with the white-paper print stylesheet, and navigates WebView history on back before exiting.
- `yt-dlp` installed on the user's machine.
- Metadata and transcript cache in `$XDG_CACHE_HOME/readyourvid/` (default `~/.cache/readyourvid/`); finished articles stay in memory while `readyourvid serve` runs.
- Followed channels in `~/.readyourvid/channels.json`; a missing file means no followed channels, and a corrupt file is reported instead of cleared.
- Config file in `~/.readyourvid/config.toml` (LLM key, provider). Resolution order for development: `--config <path>`, then `./readyourvid.toml` in the working directory, then `~/.readyourvid/config.toml`; first file found wins, files are never merged, and `READYOURVID_LLM_*` environment variables override individual fields. `readyourvid.example.toml` documents every field. The repo-local file is ignored by git so a key cannot be committed.

---

## 15. Risks

- `yt-dlp` may break on YouTube changes → pin version, fallback to manual caption paste.
- LLM may hallucinate → grounding prompt + provenance links.
- Captions may be missing → fallback to ASR (deferred) or error message.
- 2h cap may exclude long videos → defer to v1.

---

## 16. MVP acceptance criteria

- Paste URL → article page renders with summary, key points, per-chapter sections, timestamp links.
- SSE streaming works.
- File-based metadata and transcript cache works; in-memory article cache and singleflight work.
- Local-only binding.
- One LLM provider with user key.

---

## 17. v1 hosted path (§24)

The hosted public app is a separate design, out of scope for this MVP. Key differences:

- Hosted deployment (not localhost).
- YouTube Data API + Invidious + local index for metadata.
- Hosted LLM (not user key).
- Accounts, feed, prewarming, takedown.
- 3h/40-section support.
- Full reader features (export, themes, transcript view, i18n, history, admin UI).

---

## 18. Open questions

- Which LLM provider? (OpenAI-compatible, user key)
- How to segment chapters? (deterministic from `yt-dlp` markers vs LLM-detected)
- How to handle missing captions? (error message vs ASR fallback)
- How to handle 2h cap? (error message vs defer to v1)

---

## 19. Appendix

### 19.1 Glossary

- **Transcript:** captions from `yt-dlp`.
- **Chapter:** segment of the transcript with a timestamp.
- **Article:** summary + key points + per-chapter sections.
- **Singleflight:** one in-flight request per video ID.

### 19.2 References

- Hosted v1 path: out of scope for this MVP; see §17 for the planned differences.
- `yt-dlp` — metadata + captions.
- Local file cache: metadata and transcripts under `$XDG_CACHE_HOME/readyourvid/` (default `~/.cache/readyourvid/`).
