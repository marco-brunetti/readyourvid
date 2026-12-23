# yt-dlp: identifying the original-language audio track

Scope: what yt-dlp exposes to pick the track in the video's original language.
Provenance: source read at commit `8a9aca7` (master, tag `2026.12.06`, 2026-12-06), cloned locally.
Line numbers in GitHub links refer to that commit. No request was made to youtube.com.
Companion to `yt-dlp-captions-and-chapters.md`, which already covers caption dict shape.

## Findings

- The YouTube extractor sets **no top-level `language`** on the info dict. `language` exists only per format, and per stream in `requested_downloads`, which `--dump-single-json` never reaches.
- `audio_tracks`, `default_audio_track` and `original_language` do not exist anywhere in the codebase. `audioTrack` is a raw player field read per format and never copied out verbatim.
- The live signals are `formats[*].language`, `formats[*].language_preference`, `formats[*].format_note` with `(original)`, and the `automatic_captions` key ending in `-orig`.
- `-orig` is produced only on the ASR path and is conditional. It is not guaranteed for every video.
- Manual caption entries carry no marker that ties them to the original audio. No established way exists to match a manual track to the original language when the JSON has no ASR and no audio-track metadata.

## 1. Top-level `language`: absent

The info dict literal for a video has no `language` key ([`_video.py` L4266-L4299](https://github.com/yt-dlp/yt-dlp/blob/8a9aca7/yt_dlp/extractor/youtube/_video.py#L4266-L4299)), and neither do the four later `info.update` blocks (L4472, L4529, L4579, L4623). A repo-wide search for `info['language']` returns nothing.

Every `'language'` assignment in scope is a format or stream field:

- YouTube formats: `'language': language_code` ([L3556](https://github.com/yt-dlp/yt-dlp/blob/8a9aca7/yt_dlp/extractor/youtube/_video.py#L3556)).
- Generic manifest format builders: f4m at [`common.py` L2320, L2394](https://github.com/yt-dlp/yt-dlp/blob/8a9aca7/yt_dlp/extractor/common.py#L2320), MPD/DASH at [L3024](https://github.com/yt-dlp/yt-dlp/blob/8a9aca7/yt_dlp/extractor/common.py#L3024), ISM at [L3317, L3336, L3345](https://github.com/yt-dlp/yt-dlp/blob/8a9aca7/yt_dlp/extractor/common.py#L3317).

One merged top-level-adjacent key exists: `requested_downloads[*].language` joins the merged streams' languages with `+` ([`YoutubeDL.py` L2496](https://github.com/yt-dlp/yt-dlp/blob/8a9aca7/yt_dlp/YoutubeDL.py#L2496)). It is set in `process_info` at L3146, after the simulate early return at L3371-L3374, so `-J` output never contains it.

Conclusion: do not read a top-level `language`. It is absent, not null.

## 2. What else the JSON exposes

- `formats[*].language`: from `audioTrack.id.split('.')[0]`, where `audioTrack` is the player's per-stream object ([L3354-L3368](https://github.com/yt-dlp/yt-dlp/blob/8a9aca7/yt_dlp/extractor/youtube/_video.py#L3354-L3368), assigned at [L3500](https://github.com/yt-dlp/yt-dlp/blob/8a9aca7/yt_dlp/extractor/youtube/_video.py#L3500)). Where a format lacks it, yt-dlp fills it from the original-language ASR track ([L4320-L4323](https://github.com/yt-dlp/yt-dlp/blob/8a9aca7/yt_dlp/extractor/youtube/_video.py#L4320-L4323)). `formats` is the same list object the info dict holds, so the fill lands in `-J` output.
- `formats[*].language_preference`: `10` for the original audio track, `5` for the default track, `-10` for descriptive audio, `-1` otherwise ([L3307-L3311](https://github.com/yt-dlp/yt-dlp/blob/8a9aca7/yt_dlp/extractor/youtube/_video.py#L3307-L3311), [L3358-L3368](https://github.com/yt-dlp/yt-dlp/blob/8a9aca7/yt_dlp/extractor/youtube/_video.py#L3358-L3368)).
- `formats[*].format_note`: carries the audio track `displayName` plus `(default)` ([L3538-L3539](https://github.com/yt-dlp/yt-dlp/blob/8a9aca7/yt_dlp/extractor/youtube/_video.py#L3538-L3539)), and gains `(original)` when the format language equals the original one ([L3747-L3753](https://github.com/yt-dlp/yt-dlp/blob/8a9aca7/yt_dlp/extractor/youtube/_video.py#L3747-L3753)).
- `automatic_captions` keys ending `-orig`, with `name` ending `(Original)`, as covered in the companion note. Key derivation strips one leading `.` from `vssId` and turns remaining dots into hyphens, so ASR tracks arrive as `a-en` ([L4302-L4304](https://github.com/yt-dlp/yt-dlp/blob/8a9aca7/yt_dlp/extractor/youtube/_video.py#L4302-L4304)). There is no separate `kind` check on the prefix; `kind == 'asr'` does the routing.
- Caption entries hold only `ext`, `url`, `name`, `impersonate` and the client name ([L4306-L4318](https://github.com/yt-dlp/yt-dlp/blob/8a9aca7/yt_dlp/extractor/youtube/_video.py#L4306-L4318)). No `kind`, `is_default`, `vssId` or `audioTrackType` survives into the JSON.
- README documents `language` only as a per-format field: format filter meta field ([L1591](https://github.com/yt-dlp/yt-dlp/blob/8a9aca7/README.md#L1591)), per-stream file metadata ([L1814](https://github.com/yt-dlp/yt-dlp/blob/8a9aca7/README.md#L1814)), and `-S lang` as "language preference as determined by the extractor (e.g. original language preferred over audio description)" ([L1615](https://github.com/yt-dlp/yt-dlp/blob/8a9aca7/README.md#L1615)).
- Absent, verified by search over the whole package: `audio_tracks`, `default_audio_track`, `original_language`, `defaultAudioTrackIndex`, `captionTrackIndices`. `audioIsDefault` is read at L3364 only.

## 3. How `-orig` is produced

Inside the caption loop, one ASR track plus a translation-language map drives both dicts ([L4382-L4412](https://github.com/yt-dlp/yt-dlp/blob/8a9aca7/yt_dlp/extractor/youtube/_video.py#L4382-L4412)). When the track's `vssId`-derived code equals `a-<lang>` for a translation language, yt-dlp calls `set_audio_lang_from_orig_subs_lang` and writes `<lang>-orig` with name `<name> (Original)`, then writes the bare `<lang>` key too. The comment states the reason: "The subs are returned without `-orig` as well for compatibility" (L4404-L4405). Both keys share one `baseUrl` without `tlang` (L4412).

A second path covers ASR languages missing from `translationLanguages`: it strips `a-`, and if `isTranslatable` is set, writes `<lang>-orig` too ([L4416-L4427](https://github.com/yt-dlp/yt-dlp/blob/8a9aca7/yt_dlp/extractor/youtube/_video.py#L4416-L4427)).

Not guaranteed. `-orig` is skipped when the ASR track has no `isTranslatable` and its language is absent from `translationLanguages`, when the language key already exists from a previous client (L4417), and when the client is dropped for a missing subs PO token, which `break`s before any caption is added ([L4379-L4381](https://github.com/yt-dlp/yt-dlp/blob/8a9aca7/yt_dlp/extractor/youtube/_video.py#L4379-L4381)).

The label means "this ASR track's language matches its own `a-<lang>` vssId", which in practice is the original spoken language. It is not tied to a separate original-language field, so a second ASR track would also get its own `-orig`.

## 4. Manual-only videos

The manual branch processes each track with its `vssId` language and writes nothing about originality ([L4384-L4400](https://github.com/yt-dlp/yt-dlp/blob/8a9aca7/yt_dlp/extractor/youtube/_video.py#L4384-L4400)). Manual translations are keyed `<translation>-<source>`, for example `de-en`, which names the source manual track but says nothing about which track is original. `set_audio_lang_from_orig_subs_lang` is called only from the two ASR paths (L4403, L4422).

Partial paths, in order of strength:

1. If the player returned `audioTrack` data, `formats[*].language` and `language_preference == 10` identify the audio language independently of captions, and a manual track can be matched by code.
2. Outside yt-dlp, YouTube Data API v3 documents `snippet.defaultAudioLanguage` as "the language spoken in the video's default audio track" ([videos resource](https://developers.google.com/youtube/v3/docs/videos)) and `captions.snippet.audioTrackType`, where `primary` "corresponds to the video's primary audio track" ([captions resource](https://developers.google.com/youtube/v3/docs/captions)).
3. Otherwise, no way is established.

## 5. Local install

`/usr/bin/yt-dlp`, version `2026.10.26`, two releases behind `2026.12.06` (`2026.11.23` in between). The installed extractor has the same `-orig` logic at shifted lines (`4309`, `4316`, `4333`) and the same per-format `language` at `3471`. No URL was run.

## Not established

- Whether YouTube ever returns an ASR track with `isTranslatable` false, which would remove the `-orig` key.
- Whether an ASR track can exist whose language is not the original audio language, which would make `-orig` ambiguous on multi-audio videos.
- Whether `audioTrack` data is present for ordinary single-audio videos. If it is absent and ASR is absent, `formats[*].language` is absent too.
- Whether `snippet.defaultAudioLanguage` is populated for most videos. It is uploader metadata and the docs do not state a default.
