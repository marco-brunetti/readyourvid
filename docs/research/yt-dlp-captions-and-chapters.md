# yt-dlp captions and chapters for a transcript-first pipeline

Scope: what yt-dlp exposes for YouTube chapters and captions without downloading media.
Provenance: yt-dlp `2026.12.06`, source read at commit `8a9aca7` (master, 2026-12-07).
Line numbers in GitHub links refer to that commit. No request was made to youtube.com.

## Findings

- `chapters` is `null`, not `[]` or absent, in `--dump-single-json` when a video has none. Each entry is `{start_time, end_time, title}` in seconds, and yt-dlp fills `end_time` itself.
- `subtitles` and `automatic_captions` are always objects keyed by language code, each holding a list of seven format entries: `json3`, `srv1`, `srv2`, `srv3`, `ttml`, `srt`, `vtt`.
- `--skip-download --write-subs --write-auto-subs` fetches captions with no media. `--dump-single-json` implies simulate and therefore writes no caption files unless `--no-simulate` is added.
- Default `--sub-format` is `best`, which resolves to `vtt`. That is also the best format for chapter-level prose.
- No primary source publishes what share of videos has chapters or ASR captions. YouTube states only eligibility rules.
- Caption fetching has a documented current failure mode: the `web` client needs a `subs` PO Token, and yt-dlp discards caption tracks it cannot download.

## 1. `--dump-single-json` output shape

`-J` prints one JSON object per URL and, for a playlist, the whole playlist on one line. It simulates unless `--no-simulate` is passed ([README, `-J`](https://github.com/yt-dlp/yt-dlp/blob/8a9aca7/README.md#L796-L800)).

The dump path is `sanitize_info(res)` with `remove_private_keys=False`, so `null` values are kept and private keys are not stripped ([`YoutubeDL.py` L3694-L3696](https://github.com/yt-dlp/yt-dlp/blob/8a9aca7/yt_dlp/YoutubeDL.py#L3694-L3696), [L3738-L3772](https://github.com/yt-dlp/yt-dlp/blob/8a9aca7/yt_dlp/YoutubeDL.py#L3738-L3772)). This differs from `--write-info-json`, which cleans by default and drops `null` keys ([L4415](https://github.com/yt-dlp/yt-dlp/blob/8a9aca7/yt_dlp/YoutubeDL.py#L4415), [options default](https://github.com/yt-dlp/yt-dlp/blob/8a9aca7/yt_dlp/options.py#L1519-L1525)).

### chapters

YouTube chapters are read from `initialData` (two locations) and, failing that, parsed from description timestamps. The assignment ends in `or None` ([`_video.py` L4505-L4509](https://github.com/yt-dlp/yt-dlp/blob/8a9aca7/yt_dlp/extractor/youtube/_video.py#L4505-L4509), [L2377-L2402](https://github.com/yt-dlp/yt-dlp/blob/8a9aca7/yt_dlp/extractor/youtube/_video.py#L2377-L2402), [description fallback](https://github.com/yt-dlp/yt-dlp/blob/8a9aca7/yt_dlp/extractor/common.py#L4017-L4026)).

So `chapters` is present with value `null` when the video has no chapters, as long as `initialData` was parsed. The key is absent only if `initialData` is falsy, which is an edge case. It is never `[]`.

The extractor produces only `start_time` and `title` ([`common.py` L3992-L4015](https://github.com/yt-dlp/yt-dlp/blob/8a9aca7/yt_dlp/extractor/common.py#L3992-L4015)). `process_video_result` then adds `end_time` from the next chapter's start, or from `duration` for the last chapter, and names untitled chapters `<Untitled Chapter N>` ([`YoutubeDL.py` L2869-L2883](https://github.com/yt-dlp/yt-dlp/blob/8a9aca7/yt_dlp/YoutubeDL.py#L2869-L2883)). If the first chapter does not start at 0, it prepends `{"start_time": 0}`, which becomes an `<Untitled Chapter 1>` entry.

Consequences for the pipeline:

- Expect synthetic chapters that YouTube did not return. Filter titles matching `<Untitled Chapter \d+>`.
- `chapters` being non-null does not prove the creator added official chapters. yt-dlp also parses `MM:SS Title` lines out of the description.

### subtitles and automatic_captions

Both keys are always set as dicts, possibly empty ([`_video.py` L4442-L4443](https://github.com/yt-dlp/yt-dlp/blob/8a9aca7/yt_dlp/extractor/youtube/_video.py#L4442-L4443)). Structure is `{language_code: [format_entry, ...]}`.

`process_language` appends one entry per member of `_SUBTITLE_FORMATS = ('json3', 'srv1', 'srv2', 'srv3', 'ttml', 'srt', 'vtt')` ([L143](https://github.com/yt-dlp/yt-dlp/blob/8a9aca7/yt_dlp/extractor/youtube/_video.py#L143), [L4303-L4315](https://github.com/yt-dlp/yt-dlp/blob/8a9aca7/yt_dlp/extractor/youtube/_video.py#L4303-L4315)). Each entry carries `ext`, `url`, `name`, `impersonate: true`, and the internal `__yt_dlp_client`. The seven entries are constructed client-side from one `baseUrl` with a `fmt` query parameter. The JSON is not a server-reported list of available formats, so a given `fmt` URL is not guaranteed to return that format.

Language keys come from the caption track `vssId` or `languageCode`. ASR tracks are keyed without the `a-` prefix, so the original-language ASR track appears as both `en` and `en-orig`. Translated ASR tracks appear under their own codes (`de`, `fr`, and so on). The `-orig` entry's `name` ends in `(Original)`. Manual tracks keep codes such as `en` and `en-US` ([L4296-L4431](https://github.com/yt-dlp/yt-dlp/blob/8a9aca7/yt_dlp/extractor/youtube/_video.py#L4296-L4431)).

`subtitles` is not a pure manual-caption signal: for live streams yt-dlp injects a `live_chat` key with `ext: json` ([L4495](https://github.com/yt-dlp/yt-dlp/blob/8a9aca7/yt_dlp/extractor/youtube/_video.py#L4495)).

`-J` output also contains `requested_subtitles`, which is `null` unless `--write-subs` or `--write-auto-subs` is set, in which case it holds the selected entries ([L2915](https://github.com/yt-dlp/yt-dlp/blob/8a9aca7/yt_dlp/YoutubeDL.py#L2915)). It reports selection, not availability.

Reconstructed shape, from the source above and not from a captured run:

```json
{
  "_type": "video",
  "id": "VIDEOID",
  "chapters": [
    {"start_time": 0.0, "end_time": 92.5, "title": "Intro"},
    {"start_time": 92.5, "end_time": 431.0, "title": "Main idea"}
  ],
  "subtitles": {
    "en": [
      {"ext": "json3", "url": "https://www.youtube.com/api/timedtext?...&fmt=json3",
       "name": "English", "impersonate": true, "__yt_dlp_client": "web"}
    ]
  },
  "automatic_captions": {"en": ["..."], "en-orig": ["..."], "de": ["..."]},
  "requested_subtitles": null
}
```

## 2. Fetching caption files without media

| Flag | Documented effect |
| --- | --- |
| `--skip-download` | Do not download the video but write all related files ([README L776-L777](https://github.com/yt-dlp/yt-dlp/blob/8a9aca7/README.md#L776-L777)) |
| `--write-subs` | Write manually uploaded subtitle files ([L892-L893](https://github.com/yt-dlp/yt-dlp/blob/8a9aca7/README.md#L892-L893)) |
| `--write-auto-subs` | Write automatically generated subtitle files ([L894-L897](https://github.com/yt-dlp/yt-dlp/blob/8a9aca7/README.md#L894-L897)) |
| `--sub-langs` | Comma list of language codes, `all`, or regex, with `-` to exclude ([L902-L910](https://github.com/yt-dlp/yt-dlp/blob/8a9aca7/README.md#L902-L910)) |
| `--sub-format` | Preference list separated by `/`, default `best` ([L900-L901](https://github.com/yt-dlp/yt-dlp/blob/8a9aca7/README.md#L900-L901), [options default](https://github.com/yt-dlp/yt-dlp/blob/8a9aca7/yt_dlp/options.py#L1000)) |
| `--convert-subs` | Convert to `ass`, `lrc`, `srt`, or `vtt` ([L1061-L1065](https://github.com/yt-dlp/yt-dlp/blob/8a9aca7/README.md#L1061-L1065)) |

Interactions that matter:

- `--write-subs` alone downloads the media too. Combine it with `--skip-download`.
- Manual and ASR are separate gates. `process_subtitles` only considers `subtitles` when `writesubtitles` is set, and only adds `automatic_captions` when `writeautomaticsub` is set. Manual wins a language-key collision ([`YoutubeDL.py` L3155-L3170](https://github.com/yt-dlp/yt-dlp/blob/8a9aca7/yt_dlp/YoutubeDL.py#L3155-L3170)).
- `--sub-langs` matching uses `re.fullmatch`, case-insensitive ([`_utils.py` L5304](https://github.com/yt-dlp/yt-dlp/blob/8a9aca7/yt_dlp/utils/_utils.py#L5304)). `en` does not match `en-orig`; use `en.*` or `en,en-orig`.
- Without `--sub-langs`, yt-dlp picks one English-preferring language ([L3171-L3187](https://github.com/yt-dlp/yt-dlp/blob/8a9aca7/yt_dlp/YoutubeDL.py#L3171-L3187)).
- `--sub-langs` selects what is written. It does not shrink the language dicts in `-J` output.
- `-J` sets `simulate`, and `process_info` returns before `_write_subtitles` when simulating ([L3370-L3373](https://github.com/yt-dlp/yt-dlp/blob/8a9aca7/yt_dlp/YoutubeDL.py#L3370-L3373), [L3387](https://github.com/yt-dlp/yt-dlp/blob/8a9aca7/yt_dlp/YoutubeDL.py#L3387)). Add `--no-simulate` to get JSON and caption files in one run.

File naming: `subtitles_filename` replaces the extension with `<lang>.<ext>` ([`_utils.py` L1328-L1329](https://github.com/yt-dlp/yt-dlp/blob/8a9aca7/yt_dlp/utils/_utils.py#L1328-L1329)). With the default output template `%(title)s [%(id)s].%(ext)s` ([README L1469](https://github.com/yt-dlp/yt-dlp/blob/8a9aca7/README.md#L1469)), the result is `Title [ID].en.vtt`. With `-o "%(id)s.%(ext)s"` it is `ID.en.vtt`. Use `-P "subtitle:subs"` or `-o "subtitle:..."` to separate them ([README L1503-L1508](https://github.com/yt-dlp/yt-dlp/blob/8a9aca7/README.md#L1503-L1508)).

One run that does everything without media:

```bash
yt-dlp -J --no-simulate --skip-download \
  --write-subs --write-auto-subs --sub-langs "en.*" --sub-format vtt \
  -o "%(id)s.%(ext)s" "https://www.youtube.com/watch?v=VIDEOID"
```

## 3. How often chapters exist

YouTube documents two sources and no rate. Creators can add chapters by listing timestamps in the description, with the first at `00:00`, at least three entries, ascending, and a 10 second minimum per chapter. Creators can also rely on automatic chapters ([YouTube Help, Video Chapters](https://support.google.com/youtube/answer/9884579)).

The same page states: "Not all videos are eligible for automatic chapters, and not all eligible videos will have automatic chapters." It also lists channel strikes and potentially inappropriate content as disqualifying.

No percentage is published. Treat chapter presence as per-video and unknown in advance. For the pipeline, a missing `chapters` value is a normal case that needs a fallback segmentation path.

## 4. ASR English coverage and detection

English is in YouTube's list of languages with automatic captions, and "If automatic captions are available, they'll automatically be published on the video" ([YouTube Help, Use automatic captioning](https://support.google.com/youtube/answer/6373554)).

The same page lists conditions where ASR is missing or delayed: unsupported language, video too long, poor audio or unrecognised speech, long leading silence, overlapping speakers, multiple languages, and processing not finished.

"Large majority of English-language videos" is not established by any primary source reviewed. The docs establish supported language and automatic publication, not a coverage rate.

How to tell from the JSON:

- `subtitles` is empty or contains only `live_chat`, and `automatic_captions` is non-empty: the video has ASR only.
- `automatic_captions.en` or `automatic_captions.en-orig` present: English ASR exists.
- `subtitles.en` present: a manual English track exists. Whether ASR also exists alongside manual captions is not documented.

The routing rule is `kind == 'asr'` on the caption track ([`_video.py` L4395-L4397](https://github.com/yt-dlp/yt-dlp/blob/8a9aca7/yt_dlp/extractor/youtube/_video.py#L4395-L4397)). Do not rely on the `name` field, because yt-dlp strips the ` (auto-generated)` suffix.

## 5. Current breakage, rate limits, and mitigations

Documented as of the wiki revisions read on 2026-12-07:

- PO Tokens are being enforced. "Currently, only GVS and Subs require PO Tokens for some clients." The table lists `web` as requiring a token for `Subs` and `GVS`; `mweb` requires one only for `GVS` ([PO Token Guide](https://github.com/yt-dlp/yt-dlp/wiki/PO-Token-Guide), edited 2026-07-12).
- yt-dlp discards caption tracks it cannot download and tells you to pass `--extractor-args "youtube:po_token=CLIENT.subs+XXX"` ([`_video.py` L3286-L3292](https://github.com/yt-dlp/yt-dlp/blob/8a9aca7/yt_dlp/extractor/youtube/_video.py#L3286-L3292)). The discard is a debug message, not a hard error, for default clients.
- Metadata and player requests are rate limited. The documented guest limit is about 300 videos/hour (about 1000 webpage/player requests per hour); with an account it is about 2000 videos/hour. Exceeding it yields `This content isn't available, try again later` ([Extractors wiki](https://github.com/yt-dlp/yt-dlp/wiki/Extractors#this-content-isnt-available-try-again-later)).
- HTTP 429 and 402 mean IP-level blocking; the documented fix is solving the CAPTCHA in a browser, then passing cookies from the same IP ([FAQ](https://github.com/yt-dlp/yt-dlp/wiki/FAQ#http-error-429-too-many-requests-or-402-payment-required)).
- OAuth login no longer works for YouTube. Cookies are the documented path, with a warning that account use risks a ban and that cookies rotate on open browser tabs ([Extractors wiki](https://github.com/yt-dlp/yt-dlp/wiki/Extractors#exporting-youtube-cookies)).
- Default clients are `tv_samsung,visionos`, and cookies switch the default to `tv_downgraded,web` ([README L1863](https://github.com/yt-dlp/yt-dlp/blob/8a9aca7/README.md#L1863)).
- `--remote-components ejs:npm|ejs:github` and a JS runtime are part of full YouTube support ([README, dependencies](https://github.com/yt-dlp/yt-dlp/blob/8a9aca7/README.md#dependencies)).

Mitigations with documented knobs:

- Slow down: `-t sleep` expands to `--sleep-subtitles 5 --sleep-requests 0.75 --sleep-interval 10 --max-sleep-interval 20` ([README L1183](https://github.com/yt-dlp/yt-dlp/blob/8a9aca7/README.md#L1183)). `--sleep-subtitles` is a separate documented flag ([L849-L850](https://github.com/yt-dlp/yt-dlp/blob/8a9aca7/README.md#L849-L850)).
- Pick clients: `--extractor-args "youtube:player_client=..."` ([L1863](https://github.com/yt-dlp/yt-dlp/blob/8a9aca7/README.md#L1863)).
- Supply tokens: `--extractor-args "youtube:po_token=web.subs+..."`, or a provider plugin ([PO Token Guide](https://github.com/yt-dlp/yt-dlp/wiki/PO-Token-Guide)).
- Cookies: `--cookies FILE` or `--cookies-from-browser` ([README L718-L737](https://github.com/yt-dlp/yt-dlp/blob/8a9aca7/README.md#L718-L737)).
- Do not use `player_skip=initial_data` if you need chapters. The README warns that `player_skip` can cause missing metadata, and chapters are read from `initialData` ([L1864](https://github.com/yt-dlp/yt-dlp/blob/8a9aca7/README.md#L1864)).

## 6. Format choice for segment timing

Recommendation: `vtt`.

- It is what `--sub-format best` already selects, because `best` takes the last entry of `_SUBTITLE_FORMATS`, which is `vtt` ([`YoutubeDL.py` L3191-L3207](https://github.com/yt-dlp/yt-dlp/blob/8a9aca7/yt_dlp/YoutubeDL.py#L3191-L3207), [`_video.py` L143](https://github.com/yt-dlp/yt-dlp/blob/8a9aca7/yt_dlp/extractor/youtube/_video.py#L143)). No conversion step, no ffmpeg.
- Cue timings are specified by W3C, with millisecond precision and an explicit `start --> end` line per cue ([WebVTT, W3C Candidate Recommendation Draft, 2026-05-20](https://www.w3.org/TR/webvtt1/), section 4.1 and 6.3).
- Chapter-level prose needs cue start, cue end, and text. Word timings add parsing cost and no signal for that unit of work. `srv1`, `srv2`, `srv3`, and `json3` exist to carry per-word timing.
- `ttml` is XML with a public W3C specification, but the extra markup buys nothing here.

Use `json3` only if a JSON parser is materially cheaper than a VTT parser for the implementation. Its schema is not published, so that trade is a risk, not a documented guarantee.

## Not established

- The share of YouTube videos that have chapters. YouTube publishes eligibility rules, not rates.
- The share of English-language videos that have ASR captions. YouTube publishes supported languages and failure conditions, not rates.
- Whether YouTube still exposes ASR tracks when a manual caption track exists for the same language.
- Whether every advertised `fmt` URL for a language actually returns that format. yt-dlp builds all seven entries from one `baseUrl` without probing.
- The internal schema of `json3`, and any specification for `srv1`, `srv2`, `srv3`. Neither YouTube nor yt-dlp documents them.
- Whether YouTube's VTT output includes inline word-level timestamps, and whether ASR cues can overlap or repeat text. No primary source reviewed states either.
- Whether the default clients (`tv_samsung`, `visionos`) return caption tracks at all. The PO Token table omits them, and the README does not say.
- Whether `skip=translated_subs` shrinks `automatic_captions` in all cases. The README describes it as skipping auto-translated subtitles, but the code only gates manual-subtitle translations; the ASR translation loop runs regardless ([`_video.py` L4330-L4411](https://github.com/yt-dlp/yt-dlp/blob/8a9aca7/yt_dlp/extractor/youtube/_video.py#L4330-L4411)).
