# YouTube desktop web design language and readyourvid template mapping

Scope: current YouTube desktop web tokens, measured component geometry, motion, and a target mapping for the seven templates on `main` in this repository. This is pre-implementation research; it proposes tokens and layout values, not code outside this note.

Provenance: captured 2026-12-22 with headless Edge 159.0.4402.72, 1440x1000 viewport, `en-US`, `gl=US`. The captured client width is 1425px because the scrollbar occupies 15px. Live sources: [main stylesheet][main-css] (`ytmainappweb.base_module_set.jCg_jcnf5EM.L.X.O`), [home skeleton stylesheet][home-skeleton] and [watch skeleton stylesheet][watch-skeleton] under build hash `17af9725`, [Google Fonts stylesheet][fonts-css], and the rendered [home][home-page], [search][search-page], [channel][channel-page], and [watch][watch-page] pages. Measured values come from those captures; light watch values use the light capture and dark watch values use the dark capture. The light channel capture and the light half of the watch capture were unreliable because the theme did not switch, so they are excluded. Theme selectors observed on the captured pages include `html[darker-dark-theme]` and `dark` on the dark pages.

## Findings

- YouTube's current desktop light and dark themes share one component geometry. Most color differences come from `--yt-sys-color-baseline--*` tokens, and the live un-flagged pages use the filled additive chip and tonal button recipes.
- The core units are a fixed 56px masthead, a 640px search group with a 536px input and 64px button, 40px pill actions, 12px rounded thumbnails and panels, 32px chips, and a 16/22 500 card title.
- Page geometry at 1440px: rich grid cards measured 347.3px wide in three columns with a visible guide, search result thumbs measured 500x280.5px, the channel banner measured 1070x172.5px with a 160px avatar, and the watch page measured a 989px primary column beside a 388px rail.
- The tokens map cleanly to `--readyourvid-*` custom properties with a light `:root` block and a dark override. The main open choices are theme selection, font sourcing, moving search into the masthead, search result layout, and article prose size.

## 1. Color tokens

Every value in this section comes from `--yt-sys-color-baseline--*` declarations in the live [main CSS][main-css] captured 2026-12-22. Light values are the active light theme values; dark values are under `[dark], html[dark]` and `html[darker-dark-theme][dark]`.

One naming detail: the base light `--yt-sys-color-baseline--text-primary` declares `#030303`, and the active `html[darker-dark-theme]` override declares `#0f0f0f`; the dark override declares `#f1f1f1`. The table uses the active `#0f0f0f` / `#f1f1f1` pair that rendered on the captured pages.

### 1.1 Surfaces, text, outlines, and inverses

| Token | Light | Dark |
| --- | --- | --- |
| `--yt-sys-color-baseline--base-background` | `#fff` | `#0f0f0f` |
| `--yt-sys-color-baseline--raised-background` | `#fff` | `#212121` |
| `--yt-sys-color-baseline--surface-container` | `#f9f9f9` | `#181818` |
| `--yt-sys-color-baseline--menu-background` | `#fff` | `#282828` |
| `--yt-sys-color-baseline--text-primary` | `#0f0f0f` | `#f1f1f1` |
| `--yt-sys-color-baseline--text-secondary` | `#606060` | `#aaa` |
| `--yt-sys-color-baseline--text-disabled` | `#909090` | `#717171` |
| `--yt-sys-color-baseline--text-primary-inverse` | `#fff` | `#0f0f0f` |
| `--yt-sys-color-baseline--text-secondary-inverse` | `#aaa` | `#606060` |
| `--yt-sys-color-baseline--outline` | `rgba(0,0,0,0.1)` | `rgba(255,255,255,0.2)` |
| `--yt-sys-color-baseline--outline-opaque` | `#e5e5e5` | `#3f3f3f` |
| `--yt-sys-color-baseline--additive-background` | `rgba(0,0,0,0.05)` | `rgba(255,255,255,0.1)` |
| `--yt-sys-color-baseline--tonal-background` | `rgba(0,0,0,0.1)` | `rgba(255,255,255,0.1)` |
| `--yt-sys-color-baseline--solid-background` | `#0f0f0f` | `#e6e6e6` |
| `--yt-sys-color-baseline--inverted-background` | `#0f0f0f` | `#f1f1f1` |
| `--yt-sys-color-baseline--inverted-background-hover` | `#3f3f3f` | `#d9d9d9` |

### 1.2 Actions, brand, and status

| Token | Light | Dark |
| --- | --- | --- |
| `--yt-sys-color-baseline--call-to-action` | `#065fd4` | `#3ea6ff` |
| `--yt-sys-color-baseline--call-to-action-hover` | `#0556bf` | `#65b8ff` |
| `--yt-sys-color-baseline--suggested-action` | `#def1ff` | `#263850` |
| `--yt-sys-color-baseline--static-brand-red` | `#f03` | `#f03` |
| `--yt-sys-color-baseline--red-indicator` | `#e1002d` | `#e1002d` |
| `--yt-sys-color-baseline--error-indicator` | `#c30027` | `#f57` |
| `--yt-sys-color-baseline--error-background-red` | `rgba(255,85,119,0.2)` | `rgba(255,85,119,0.2)` |
| `--yt-sys-color-baseline--text-error` | `#990412` | `#ffbfbd` |
| `--yt-sys-color-baseline--background-warning` | `#ffeacf` | `rgba(124,41,0,0.6)` |
| `--yt-sys-color-baseline--text-warning` | `#7c2900` | `#ffcd97` |
| `--yt-sys-color-baseline--background-complete` | `#deffde` | `rgba(0,63,13,0.6)` |
| `--yt-sys-color-baseline--text-complete` | `#005917` | `#a4ffa4` |
| `--yt-sys-color-baseline--themed-green` | `#107516` | `#2ba640` |

### 1.3 Overlays, elevation, and interaction states

| Token | Light | Dark |
| --- | --- | --- |
| `--yt-sys-color-baseline--overlay-text-primary` | `#fff` | `#fff` |
| `--yt-sys-color-baseline--overlay-text-secondary` | `rgba(255,255,255,0.7)` | `rgba(255,255,255,0.7)` |
| `--yt-sys-color-baseline--overlay-background-medium` | `rgba(0,0,0,0.6)` | `rgba(0,0,0,0.6)` |
| `--yt-sys-color-baseline--overlay-background-heavy` | `rgba(0,0,0,0.8)` | `rgba(0,0,0,0.8)` |
| `--yt-sys-color-baseline--frosted-glass-desktop` | `rgba(255,255,255,0.9)` | `rgba(15,15,15,0.8)` |
| `--yt-sys-color-baseline--shadow-medium` | `rgba(0,0,0,0.25)` | `rgba(0,0,0,0.25)` |
| `--yt-sys-color-baseline--mono-filled-hover` | `#272727` | `#d9d9d9` |
| `--yt-sys-color-baseline--mono-tonal-hover` | `rgba(0,0,0,0.1)` | `rgba(255,255,255,0.2)` |
| `--yt-sys-color-baseline--button-chip-background-hover` | `rgba(0,0,0,0.1)` | `rgba(255,255,255,0.2)` |
| `--yt-sys-color-baseline--state-mono-standard-hovered` | `rgba(0,0,0,0.05)` | `rgba(255,255,255,0.05)` |
| `--yt-sys-color-baseline--state-mono-standard-pressed` | `rgba(0,0,0,0.1)` | `rgba(255,255,255,0.1)` |

## 2. Typography

The live [main CSS][main-css] and measured `html` attributes set `font-size: 62.5%` and `font-family: Roboto, Arial, sans-serif`. One rem is 10px. The [Google Fonts stylesheet][fonts-css] loads Roboto weights 300, 400, 500, and 700, plus the variable `YouTube Marquee` family with optical size, width, and weight axes. The `--yt-ref-typography-values--display-font-family` token names `"YouTube Sans", Roboto, sans-serif`, while the computed channel and watch titles use `"YouTube Marquee", Roboto, sans-serif` at weight 600. That difference is visible in the current live CSS and page captures.

### 2.1 Reference scale

All values in this table are `--yt-ref-typography-values--*` sizes and line heights converted from rem to pixels. Source: live [main CSS][main-css].

| Style | XL | L | M | S | XS |
| --- | --- | --- | --- | --- | --- |
| Display | | 56/78 | 40/54 | 32/44 | 24/32 |
| Headline | | 32/44 | 24/32 | 20/28 | 18/26 |
| Title | | 22/32 | 20/28 | 18/24 | |
| Body | 18/26 | 16/22 | 14/20 | 12/18 | 10/16 |
| Action | 18/26 | 16/22 | 14/20 | 12/18 | 10/16 |

Weights: light 300, regular 400, medium 500, semibold 600, bold 700, black 900. Source: `--yt-ref-typography-values--*weight*` in the live [main CSS][main-css].

### 2.2 Measured typography in components

| Element | Family | Size/line height | Weight | Notes and source |
| --- | --- | --- | --- | --- |
| Channel title | `"YouTube Marquee", Roboto, sans-serif` | 36/50 | 600 | Primary text; measured [channel page][channel-page] |
| Watch title | `"YouTube Marquee", Roboto, sans-serif` | 20/28 | 600 | Primary text, 2-line clamp; measured [watch page][watch-page] and `h1.ytd-watch-metadata` in [main CSS][main-css] |
| Rich grid card title | Roboto | 16/22 | 500 | 2-line clamp, 24px right padding for the menu button; measured [channel page][channel-page] |
| Search result title | Roboto | 18/26 | 400 | 2-line clamp; measured [search page][search-page] |
| Search input | Roboto | 16/22 | 400 | Measured [search page][search-page] |
| Watch channel name | Roboto | 16/22 | 500 | Measured [watch page][watch-page] |
| Subscribe and follower count | Roboto | 12/18 | 400 | Secondary text; measured [watch page][watch-page] |
| Watch description body | Roboto | 14/20 | 400 | Measured [watch page][watch-page] |
| Watch description metadata row | Roboto | 14/20 | 500 | Measured [watch page][watch-page] |
| Search result metadata | Roboto | 12/18 | 400 | Secondary text; measured [search page][search-page] |
| Button and chip labels | Roboto | 14px | 500 | Chip line height 20px; measured [search page][search-page], [watch page][watch-page], and `.ytSpecButtonShapeNextHost` in [main CSS][main-css] |
| Channel tabs | Roboto | 16/22 | 500 | `.ytTabShapeTab`; measured [channel page][channel-page] and [main CSS][main-css] |
| Duration badge | Roboto | 12/18 | 500 | White text on `rgba(0,0,0,0.6)`; measured [channel page][channel-page] |

## 3. Shape, spacing, shell, and scale

### 3.1 Radii and icons

Measured radii, from the live components and [main CSS][main-css]:

| Component | Radius |
| --- | --- |
| Thumbnails | 12px |
| Buttons at 40px height | 20px, or 50% for round icon buttons |
| Chips | 8px |
| Duration badge | 4px |
| Search input and search button | 40px on the outer corners |
| Description panel | 12px |

Radius tokens exist for 2, 4, 8, 12, 16, 18, 20, 24, 32, and 48px through the measurement and reference dimension tokens in the live [main CSS][main-css].

Icon usage: 24px in the search button, action buttons, and menu buttons; 12px inside thumbnail badges (`.ytBadgeShapeThumbnailBadge .ytBadgeShapeIcon`); 16px in metadata rows. The `--yt-sys-measurement--icon-size-*` tokens in the live [main CSS][main-css] are 12px (mini), 16px (standard), 18px (compact), 20px (cozy), 24px (comfortable), 36px (expanded), 40px (prominent), and 48px (hero).

### 3.2 Shell and page geometry

- Masthead: fixed, 56px tall. Measured on every captured page as rect `0,0 1425x56` with `position: fixed`; CSS declares `--ytd-toolbar-height: 56px` and fixed `#masthead-container.ytd-app`. Source: [main CSS][main-css], [search page][search-page].
- Guide sidebar: 240px expanded at 1440px, measured as rect `0,56 240x944`. Source: [channel page][channel-page].
- Guide responsive rules: the [home skeleton stylesheet][home-skeleton] hides `#guide-skeleton` below 792px, shows it at `min-width: 792px`, and sets its width to 72px between 792px and 1311px. The same sheet defaults the skeleton guide to 240px, and `ytd-app` in the live [main CSS][main-css] declares `--ytd-persistent-guide-width: 240px` and `--ytd-mini-guide-width: 72px`.
- Search group: 640px wide and 40px tall at 1440px, measured at `358.5,8`. The input box is 536x40px including 1px top and bottom borders, with `padding: 0 4px 0 16px` and `border-radius: 40px 0 0 40px`; the search button is 64x40px with `border-radius: 0 40px 40px 0` and a 24px search icon; the mic button is 40x40px with a 50% radius. Sources: [search page][search-page], `.ytSearchboxComponentInputBox`, `.ytSearchboxComponentSearchButton`, and `.ytSpecButtonShapeNextIconOnlyDefault` in [main CSS][main-css].
- Rich grid variables on `html`: `--ytd-rich-grid-items-per-row: 4`, `--ytd-rich-grid-item-margin: 16px`, `--ytd-rich-grid-row-margin: 32px`, `--ytd-rich-grid-gutter-margin: 16px`, `--ytd-rich-grid-item-min-width: 310px`, `--ytd-rich-grid-item-max-width: 500px`. Source: live [main CSS][main-css]. With the guide visible at 1440px, the rendered channel grid had 3 columns of 347.3px cards; card height was 273.4px with 32px bottom margin on each item. Source: [channel page][channel-page].
- Watch page at 1440px: primary column 989.25px wide plus 16px side padding, secondary rail 387.75px wide with a 320px minimum width. CSS declares a default sidebar width of 402px and a 24px horizontal page margin. Source: [watch page][watch-page] and `ytd-watch-flexy` in [main CSS][main-css].

## 4. Component anatomy

### 4.1 Search and masthead

Search sits in the fixed 56px masthead. At 1440px the search wrapper is 640x40px with 8px top offset. The input side is 536x40px including borders, with a 1px top and bottom border and no right border; the button side is 64x40px and carries the 24px magnifier. A separate 40x40px circular mic button sits to the right. Sources: [search page][search-page] and `.ytSearchboxComponent*` rules in the live [main CSS][main-css].

| State | Light | Dark | Source |
| --- | --- | --- | --- |
| Input background | `#fff` | `#121212` | [search page][search-page] capture |
| Input border | `#c6c6c6` | `#303030` | [search page][search-page] capture |
| Input inset shadow | `0 1px 2px #eee` | none measured | [search page][search-page] capture, `.ytSearchboxComponentInputBoxDark` in [main CSS][main-css] |
| Input text | `#0f0f0f` | `#fff` | [search page][search-page] capture |
| Search button background | `#f8f8f8` | `rgba(255,255,255,0.08)` | [search page][search-page] capture |
| Search button border | `#d3d3d3` | `#303030` | [search page][search-page] capture |
| Focus border | `#1c62b9` | `#1c62b9` | `.ytSearchboxComponentInputBoxHasFocus` in [main CSS][main-css] |
| Focus inset shadow | `0 1px 2px rgba(0,0,0,0.3)` | same | `.ytSearchboxComponentInputBoxHasFocus` in [main CSS][main-css] |

The button hover rule lightens the light button to `#f0f0f0` with a `#c6c6c6` border; the dark button keeps its background on hover. Source: [main CSS][main-css] `.ytSearchboxComponentSearchButton:hover` and `.ytSearchboxComponentSearchButtonDark:hover`.

### 4.2 Chips

Chips are 32px high, 8px radius, 14/20 weight 500, with 12px horizontal padding on the text-only form and 8px gaps between items (measured `margin: 8px 8px 8px 0`). Source: `.ytChipShapeChip`, `.ytChipShapeOnlyTextPadding`, and [search page][search-page].

| State | Light | Dark | Source |
| --- | --- | --- | --- |
| Active background and text | `#0f0f0f` / `#f1f1f1` | `#f1f1f1` / `#0f0f0f` | [search page][search-page] capture, `.ytChipShapeActive` and dark variable values in [main CSS][main-css] |
| Inactive background | `rgba(0,0,0,0.05)` | `rgba(255,255,255,0.1)` | [search page][search-page] capture, `.ytChipShapeInactive` in [main CSS][main-css] |
| Inactive hover fill | `rgba(0,0,0,0.1)` | `rgba(255,255,255,0.2)` | `--yt-sys-color-baseline--button-chip-background-hover` in [main CSS][main-css] |

The stylesheet also contains feature-gated redesign variants (`.ytChipShapeInactiveRedesign` is transparent with a 1px border), but the un-flagged live search page rendered the additive filled chip. Source: [main CSS][main-css], [search page][search-page]. Copy the filled chip.

### 4.3 Rich grid card

Measured at 1440px with the guide visible: card width 347.3px, thumbnail 347.3x195.4px (16:9), thumbnail radius 12px, and 32px between rows. Source: [channel page][channel-page] and `--ytd-rich-grid-*` variables in [main CSS][main-css].

- Thumbnail: 16:9 media clipped to 12px radius, no card border or surrounding box. The duration badge is 12/18 weight 500 white text on `rgba(0,0,0,0.6)`, radius 4px, padding `1px 4px`, inset 8px from the right and bottom edges. Source: [channel page][channel-page], `.ytBadgeShapeThumbnailBadge` in [main CSS][main-css].
- Title: Roboto 16/22 weight 500, primary text, 2-line clamp, 24px right padding reserved for a 40x40px menu button. Source: [channel page][channel-page].
- Secondary metadata: 12/18 weight 400 secondary text, matching the measured search metadata recipe; render channel and view counts as separate short pieces with minimal punctuation. Source: [search page][search-page], card capture [channel page][channel-page].
- Hover: the thumbnail touch feedback fades and scales the hover fill; no border change and no card background swap. Source: `.ytSpecTouchFeedbackShapeHoverEffect` in [main CSS][main-css].

### 4.4 Search result row

At 1440px the result is a horizontal row: thumbnail 500x280.5px (16:9) with 16px right margin; the standard-width CSS variant uses `min-width: 240px` and `max-width: 360px`, while the expanded metadata variant declares 500x280px with 16px margin. Source: [search page][search-page], [main CSS][main-css] `ytd-video-renderer`.

- Text column starts at the thumbnail edge plus 16px; title is Roboto 18/26 weight 400, primary text, 2-line clamp. Source: [search page][search-page].
- Metadata line uses a 24px channel avatar, channel name, and counts in Roboto 12/18 weight 400 secondary text. Source: [search page][search-page].
- Rows sit on the page background with no card border, no surface fill, and no radius around the row. Source: [search page][search-page].

### 4.5 Channel header and tabs

Measured at 1440px: banner 1070x172.5px starting below the masthead, avatar 160x160px with a 50% circular radius, title Roboto-family display stack at 36/50 weight 600, and a 48px tab row. Source: [channel page][channel-page].

- Tabs: each tab host is at least 48px high and 48px wide with 24px right margin; label is Roboto 16/22 weight 500; active label uses primary text, inactive labels use secondary text, and the selected tab carries a 3px bottom selection bar. The `.ytTabShapeTab` rule in [main CSS][main-css] declares the 16px/500 label, `.ytTabShapeHost` declares 48px height, 48px min width, and 24px margin, and the measured tab row was 48px high. Source: [channel page][channel-page], [main CSS][main-css].
- Channel metadata under the title uses secondary text, with handle and counts at 14/20 weight 500 on the measured page. Source: [channel page][channel-page].

### 4.6 Watch page title, owner, and action row

At 1440px the watch page places a 989.25px primary column and a 387.75px secondary rail, each with 16px horizontal padding at the edges. Source: [watch page][watch-page].

- Title: 20/28 weight 600 in the `"YouTube Marquee", Roboto, sans-serif` stack with `font-variation-settings: "wdth" 25`, primary text, 2-line clamp. Source: [watch page][watch-page], `h1.ytd-watch-metadata` in [main CSS][main-css].
- Owner row: 40x40px circular avatar, channel name 16/22 weight 500 primary text, follower count 12/18 weight 400 secondary text. Source: [watch page][watch-page] captures.
- Action row: buttons are 40px tall with 20px radius, 16px horizontal padding, 14/500 labels, 24px icons, and 8px between separate action groups. Like and dislike share one segmented group with 20px outer corners and no gap between segments. Source: [watch page][watch-page] captures, `.ytSpecButtonShapeNextSizeM` in [main CSS][main-css].
- Subscribe is the filled inverted button: light background `#0f0f0f` with `#f1f1f1` text, dark background `#f1f1f1` with `#0f0f0f` text. Like, dislike, share, and save are tonal buttons: additive background `rgba(0,0,0,0.05)` light and `rgba(255,255,255,0.1)` dark, with primary text. Source: [watch page][watch-page] captures, `.ytSpecButtonShapeNextFilled` and `.ytSpecButtonShapeNextTonal` in [main CSS][main-css].

### 4.7 Description panel

Measured at 1440px: panel 989px wide, 12px radius, additive background (`rgba(0,0,0,0.05)` light, `rgba(255,255,255,0.1)` dark), 12px outer margin and 12px inner inset. The body is Roboto 14/20 weight 400 primary text; the metadata row above it is 14/20 weight 500. The collapsed snippet is masked to 60px height with `overflow: hidden`. Sources: [watch page][watch-page] captures, `#description.ytd-watch-metadata` and `#description-inner.ytd-watch-metadata` in [main CSS][main-css].

### 4.8 Buttons

All action buttons use Roboto 14px weight 500 and a 40px medium size (`SizeM`), with 24x24px icons, 16px horizontal padding for text buttons, and 20px radius. Round icon buttons are 40x40px with a 50% radius. Segmented starts and ends keep the 20px outer corners and square inner corners. Source: `.ytSpecButtonShapeNextHost`, `.ytSpecButtonShapeNextSizeM`, `.ytSpecButtonShapeNextIconOnlyDefault` in [main CSS][main-css] and [watch page][watch-page].

| Variant | Fill and text | Hover and pressed | Source |
| --- | --- | --- | --- |
| Filled mono | Inverted background: `#0f0f0f` with `#f1f1f1` light, `#f1f1f1` with `#0f0f0f` dark | Hover `mono-filled-hover`: `#272727` light, `#d9d9d9` dark | [watch page][watch-page], [main CSS][main-css] |
| Tonal mono | Additive background light `rgba(0,0,0,0.05)`, dark `rgba(255,255,255,0.1)`, primary text | Hover `mono-tonal-hover`: `rgba(0,0,0,0.1)` light, `rgba(255,255,255,0.2)` dark | [watch page][watch-page], [main CSS][main-css] |
| Text and icon | Transparent background, primary text | Hover `state-mono-standard-hovered` (`rgba(0,0,0,0.05)` light, `rgba(255,255,255,0.05)` dark); pressed `state-mono-standard-pressed` (`rgba(0,0,0,0.1)` light, `rgba(255,255,255,0.1)` dark) | [main CSS][main-css] |
| Outline | Transparent background, 1px solid border from `outline`, primary text; medium size uses `0 15px` padding | Hover fills with the outline color token; call-to-action outline hover uses `suggested-action` | `.ytSpecButtonShapeNextOutline` in [main CSS][main-css] |

### 4.9 Motion, focus, scrollbars, loading, and errors

- Touch feedback: `.ytSpecTouchFeedbackShapeHoverEffect` transitions `opacity` and `transform` over `0.3s cubic-bezier(0.05, 0, 0, 1)`, starting at `scale(0.9)` and `opacity: 0` and ending at `scale(1)` and `opacity: 1`. Thumbnail hover overlays reuse this shape and set a 16px radius on the large thumbnail size. Source: live [main CSS][main-css] (`.ytSpecTouchFeedbackShapeHoverEffect`, `.ytSpecTouchFeedbackShapeThumbnailSizeLarge`).
- Focus visible: link-like rows use `outline: 2px solid currentColor; outline-offset: 2px; border-radius: 4px` (`.ytContentMetadataViewModelMetadataRow:focus-visible`); search and report controls use the same 2px solid text-color outline. Do not rely on the browser default focus ring. Source: live [main CSS][main-css].
- Durations observed in the stylesheet are mostly 0.1s to 0.3s. Keep the existing reduced-motion override.
- Dark scrollbar: computed `scrollbar-color: hsl(0,0%,67%) transparent`, close to the `#aaa` token; WebKit scrollbar is 16px wide with an 8px radius thumb, 4px transparent border, and the same 67% lightness fill. Source: `html{scrollbar-color:...}` and `::-webkit-scrollbar*` rules in [main CSS][main-css].
- Loading: use the overlay scrim `overlay-background-medium` (`rgba(0,0,0,0.6)`) or `overlay-background-heavy` (`rgba(0,0,0,0.8)`) with `overlay-text-primary` (`#fff`) and `overlay-text-secondary` (`rgba(255,255,255,0.7)`). Skeleton or placeholder fills use `additive-background`; panels use `raised-background` or `menu-background` with 12px radius and `shadow-medium` (`rgba(0,0,0,0.25)`). Use the watch skeleton stylesheet as the loading-state precedent. Sources: color tokens in section 1, [watch skeleton stylesheet][watch-skeleton].
- Error, warning, and completion states: error surfaces use `error-background-red` (`rgba(255,85,119,0.2)` both themes), text `text-error` (`#990412` light, `#ffbfbd` dark), and indicators `error-indicator` (`#c30027` light, `#f57` dark); warning uses `background-warning` with `text-warning`; completion uses `background-complete` with `text-complete` and `themed-green`. Source: section 1 tokens from the live [main CSS][main-css].

### 4.10 What the main-branch templates use today

The current readyourvid templates are a dark-only, amber-accent, serif reading theme with bordered cards:

- `templates/base.html` L8-L24 declares `color-scheme: dark`, canvas `#101010`, surface `#1B1B1B`, raised `#232323`, text `#F3F1EC`, secondary `#C2BEB6`, muted `#8F8B84`, accent `#F5B942`, and serif prose. L42-L74 uses a 760px site header and 1120px browse main. L101-L126 puts forms in 14px-radius bordered cards with 44px inputs and 10px-radius buttons. L127-L141 makes buttons 44px tall with 10px radius. L190-L241 lays out bordered 14px-radius video cards in an auto-fill grid with 240px minimum and 20px gap. L329-L335 uses serif 17px prose at 1.65 line height. L370-L386 has a 560px media query and the `prefers-reduced-motion` override.

## 5. Template mapping

### 5.1 `templates/base.html`

Target shell and tokens:

- Replace the dark-only `:root` block with the `--readyourvid-*` mapping in section 6. Light is the default; dark follows `prefers-color-scheme` or an explicit `data-theme`.
- Set body font to Roboto, Arial, sans-serif and use the measured body sizes: 14/20 for UI and metadata, 16/22 for card titles, 12/18 for secondary metadata. Keep the current reduced-motion block unchanged.
- Make `header.site` fixed at 56px height with `raised-background` or `base-background` and a subtle `outline` bottom hairline instead of the current 760px static header. Keep the text wordmark `Read Your Vid`; do not copy the YouTube logo or brand mark. The masthead search group is 40px tall with the 536px input plus 64px button construction from section 4.1.
- Reserve 56px above `main`. Browse pages keep a roughly 1090px content width (current 1120px max width minus padding is close and yields three about 347px cards at 1440px like the measured grid). Reading pages use the watch-page primary column of about 989px with 16px side padding.
- Remove the 14px-radius bordered `.card` recipe. Use flat content on `base-background`, tonal panels (`additive-background`, 12px radius, 12px inset) for grouped metadata or progress, and borderless cards.
- Convert text inputs and selects to the search/control geometry: 40px height, 1px border in `#c6c6c6` light or `#303030` dark, radius 20px for standalone fields, and focus border `#1c62b9`. The masthead search uses the 536px input plus 64px button split from section 4.1.
- Convert buttons to the 40px medium pill recipe: 20px radius, 16px horizontal padding, 14/500 label, filled inverted for the primary action and tonal for secondary actions. Error and warning boxes use `error-background-red` / `text-error` / `error-indicator` or the warning pair, with 12px radius.
- Loading overlays use the `overlay-background-medium` (`rgba(0,0,0,0.6)`) or `overlay-background-heavy` (`rgba(0,0,0,0.8)`) scrim, `raised-background` or `menu-background` panels with 12px radius and `shadow-medium`, and `overlay-text-primary` or `overlay-text-secondary` text. Placeholder and skeleton fills use `additive-background`.
- Set dark scrollbars with `scrollbar-color: hsl(0,0%,67%) transparent` and the 8px-radius WebKit thumb on `[data-theme="dark"]` or the dark media query.
- Do not copy YouTube's 62.5% root font-size unless the templates switch to rem tokens. Either set `1rem = 10px` and use the scale table directly, or keep a 16px root and convert the pixel values above. Choose one in implementation.

### 5.2 `templates/index.html`

Current state (`templates/index.html` L7-L74): an index column with a 30px heading, a bordered search form card, followed-channel cards, an add-channel card, and a paste-URL card with a model select.

Target:

- Move the search form into the fixed masthead search group from section 4.1 if decision 3 is approved. If it stays in the page, use the same 536px input plus 64px button construction with 40px height and the measured light and dark search colors.
- Page heading uses the headline-m metrics at 24/32 and weight 600, matching the measured display title weight in the display stack when available or Roboto 700 as fallback, with a secondary `body-m` 14/20 lede. Keep the copy and remove the card borders.
- Followed channels become borderless rows with 16/22 weight 500 names and 32px chip-style or 40px tonal pill Remove buttons, separated by 16px spacing or a subtle `outline` hairline.
- The add-channel and paste-link forms use 40px pill inputs, 20px-radius fields, 40px filled pill primary buttons, and a 40px model select. No 14px-radius bordered card.
- Empty states use 14/20 secondary text. Errors use the error tokens in a 12px-radius tonal panel.

### 5.3 `templates/search.html`

Current state (`templates/search.html` L7-L36): page header with a back link, a search form card, and a `.video-grid` of card includes.

Target:

- Put the search field in the masthead. The page header shows the query with a `headline-m` or `title-l` heading and a secondary back link.
- On desktop replace `.video-grid` with YouTube search result rows: 500x280.5px 16:9 thumbnail with 12px radius and 16px right margin, 18/26 weight 400 two-line title, 24px channel avatar, and 12/18 weight 400 secondary metadata. Use no card border or surface background.
- Below desktop width, fall back to the borderless card grid from `video_card.html`.
- The current template has no filter model. If filter chips are added later, use the 32px radius 8px filled chip recipe in section 4.2; do not add empty filter controls now.
- Empty results use 14/20 secondary text. Search or network errors use the error tokens; zero results is not an error color.

### 5.4 `templates/channel.html`

Current state (`templates/channel.html` L7-L26): a title header with a back link and the same `.video-grid` card list.

Target:

- Adopt the channel header geometry measured at 1440px: up to 1070px wide banner at 172.5px tall, 160px circular avatar, title at 36/50 weight 600 using the display stack where available, and secondary metadata. If the readyourvid channel record has no banner or avatar asset, render an additive-background banner placeholder and a circular initial avatar rather than a remote image call.
- Use the 48px tab row recipe if the page gains more than one view: 16/22 weight 500 labels, 24px right margin, 48px minimum width, primary active text, secondary inactive text, and a 3px bottom selection bar. With only one list, a single active Videos tab is enough; do not invent empty tabs.
- The video list uses the section 4.3 card recipe and a grid near 1090px wide (three columns of about 347px at 1440px) or the current 1120px browse max width minus padding. Cards have no border or surface box.
- The back link uses 14/500 primary or secondary text with a tonal hover, not the current amber accent.

### 5.5 `templates/video_card.html`

Current state (`templates/video_card.html` L1-L15): a bordered surface card with 14px radius, a 16:9 thumbnail, a mono duration badge, a 15px title, and 13px channel and view lines.

Target:

- Remove the card border, background, and outer radius; make the whole card a borderless link.
- Thumbnail: 16:9 image clipped to 12px radius. Duration badge: Roboto 12/18 weight 500 white text on `rgba(0,0,0,0.6)`, radius 4px, padding `1px 4px`, inset 8px from the bottom right.
- Title: Roboto 16/22 weight 500 primary text, 2-line clamp. YouTube reserves 24px right padding for its 40x40 menu button; omit that padding when readyourvid renders no menu button.
- Metadata: 12/18 weight 400 secondary text for channel and views. Drop the monospace badge font and the amber accent.
- Hover uses the additive touch feedback overlay from section 4.9 with 16px radius on the large thumbnail; the card itself does not change background or border.

### 5.6 `templates/article.html`

Current state (`templates/article.html` L6-L93): a 760px reading page with an `h1`, a facts `dl`, a progress card, a summary block, key points, sections, and streaming scripts.

Target:

- Layout: watch-page primary column of about 989px at 1440px with 16px side padding. Add the 388px secondary rail only when there is real secondary content such as a table of contents or related links; otherwise center or left-align the primary column. The current 760px serif column becomes the wider watch metadata column.
- Title: 20/28 weight 600 primary text. Use Roboto until the display font decision is approved; the measured YouTube stack is `"YouTube Marquee", Roboto, sans-serif`.
- Facts metadata panel: replace the plain `dl` spacing with one tonal panel: radius 12px, `additive-background`, 12px margin and 12px inner inset, panel width matching the primary column (989px at 1440px), metadata rows at 14/20 weight 500; description body copy uses 14/20 weight 400. If the facts are collapsed, mask the snippet at 60px height with `overflow: hidden`; the expanded state shows all rows.
- Action row: the main branch article template has no action toolbar. Do not add one during the restyle; if future actions are added, use 40px tall pill buttons with 20px radius, 16px horizontal padding, 14/500 labels, 24px inline SVG icons, and 8px gaps between separate actions. Use a segmented pair for a like/dislike or prev/next pair if added later, with 20px outer corners and no inner gap. Primary action uses filled inverted; secondary actions use tonal.
- Summary, key points, and sections sit on `base-background` without card borders. Prose uses Roboto instead of the current serif 17/1.65 stack. Choose body-l 16/22 or body-m 14/20 as recorded in decision 4; metadata and progress labels use 14/20 and 12/18.
- Timestamp links: replace the mono 13px amber link with an inline action-m 14/20 weight 500 link in `call-to-action` (`#065fd4` light, `#3ea6ff` dark) and `call-to-action-hover` (`#0556bf` light, `#65b8ff` dark). Keep the existing link targets and range text.
- Progress: keep the six stages but render progress inside a tonal panel with 12px radius and additive background, or as a modal scrim if the run blocks interaction. Use `call-to-action` for the fill, `error-indicator` and `text-error` for failed steps and the error box, and `themed-green` or `base-background` text for completed steps. The `#error` element uses `error-background-red` background, `text-error` text, 12px radius, and `error-indicator` for the failed state.
- `#no-stream` and `noscript`: tonal panel with 12px radius, additive background, and 14/20 secondary text.
- Keep the streaming JavaScript behavior, stage names, and event handling unchanged.

### 5.7 `templates/section.html`

Current state (`templates/section.html` L1-L4): a bordered section with an `h2` containing a mono amber range link and a `.prose` paragraph.

Target:

- Remove the top border and horizontal card feel; separate sections with 24px vertical spacing.
- Section heading uses 18/24 in the display stack at weight 600 when available, or Roboto 18/26 weight 500 as the fallback. The timestamp range uses 14/20 weight 500 in `call-to-action` with `call-to-action-hover` on hover, not monospace or amber.
- Prose uses Roboto at the chosen body size (16/22 body-l or 14/20 body-m) with primary text. Inline timestamp links inside prose use the same CTA link colors.
- Keep the per-section range link and streaming paragraph structure; drop any serif or monospace styling inherited from the old theme.

## 6. CSS variable mapping proposal

The names below mirror the measured YouTube tokens. Light values belong on `:root`; dark values go in `[data-theme="dark"]`, or in `@media (prefers-color-scheme: dark) { :root:not([data-theme="light"]) { ... } }`, or both if a manual selector is approved. Values come from section 1 and section 2.

```css
:root {
  color-scheme: light;
  --readyourvid-bg: #fff;
  --readyourvid-surface: #f9f9f9;
  --readyourvid-raised: #fff;
  --readyourvid-menu: #fff;
  --readyourvid-text: #0f0f0f;
  --readyourvid-text-secondary: #606060;
  --readyourvid-text-disabled: #909090;
  --readyourvid-outline: rgba(0, 0, 0, 0.1);
  --readyourvid-outline-opaque: #e5e5e5;
  --readyourvid-additive: rgba(0, 0, 0, 0.05);
  --readyourvid-tonal: rgba(0, 0, 0, 0.1);
  --readyourvid-solid: #0f0f0f;
  --readyourvid-solid-hover: #272727;
  --readyourvid-inverted: #0f0f0f;
  --readyourvid-inverted-hover: #3f3f3f;
  --readyourvid-cta: #065fd4;
  --readyourvid-cta-hover: #0556bf;
  --readyourvid-suggested: #def1ff;
  --readyourvid-error: #c30027;
  --readyourvid-error-bg: rgba(255, 85, 119, 0.2);
  --readyourvid-error-text: #990412;
  --readyourvid-warning-bg: #ffeacf;
  --readyourvid-warning-text: #7c2900;
  --readyourvid-complete-bg: #deffde;
  --readyourvid-complete-text: #005917;
  --readyourvid-green: #107516;
  --readyourvid-brand-red: #f03;
  --readyourvid-red-indicator: #e1002d;
  --readyourvid-overlay-text: #fff;
  --readyourvid-overlay-text-secondary: rgba(255, 255, 255, 0.7);
  --readyourvid-overlay-bg: rgba(0, 0, 0, 0.6);
  --readyourvid-overlay-bg-heavy: rgba(0, 0, 0, 0.8);
  --readyourvid-shadow: rgba(0, 0, 0, 0.25);
  --readyourvid-frosted: rgba(255, 255, 255, 0.9);
  --readyourvid-font: Roboto, Arial, sans-serif;
  --readyourvid-radius-thumb: 12px;
  --readyourvid-radius-panel: 12px;
  --readyourvid-radius-chip: 8px;
  --readyourvid-radius-pill: 20px;
  --readyourvid-radius-badge: 4px;
}

[data-theme="dark"] {
  color-scheme: dark;
  --readyourvid-bg: #0f0f0f;
  --readyourvid-surface: #181818;
  --readyourvid-raised: #212121;
  --readyourvid-menu: #282828;
  --readyourvid-text: #f1f1f1;
  --readyourvid-text-secondary: #aaa;
  --readyourvid-text-disabled: #717171;
  --readyourvid-outline: rgba(255, 255, 255, 0.2);
  --readyourvid-outline-opaque: #3f3f3f;
  --readyourvid-additive: rgba(255, 255, 255, 0.1);
  --readyourvid-tonal: rgba(255, 255, 255, 0.1);
  --readyourvid-solid: #e6e6e6;
  --readyourvid-solid-hover: #d9d9d9;
  --readyourvid-inverted: #f1f1f1;
  --readyourvid-inverted-hover: #d9d9d9;
  --readyourvid-cta: #3ea6ff;
  --readyourvid-cta-hover: #65b8ff;
  --readyourvid-suggested: #263850;
  --readyourvid-error: #f57;
  --readyourvid-error-bg: rgba(255, 85, 119, 0.2);
  --readyourvid-error-text: #ffbfbd;
  --readyourvid-warning-bg: rgba(124, 41, 0, 0.6);
  --readyourvid-warning-text: #ffcd97;
  --readyourvid-complete-bg: rgba(0, 63, 13, 0.6);
  --readyourvid-complete-text: #a4ffa4;
  --readyourvid-green: #2ba640;
  --readyourvid-brand-red: #f03;
  --readyourvid-red-indicator: #e1002d;
  --readyourvid-overlay-text: #fff;
  --readyourvid-overlay-text-secondary: rgba(255, 255, 255, 0.7);
  --readyourvid-overlay-bg: rgba(0, 0, 0, 0.6);
  --readyourvid-overlay-bg-heavy: rgba(0, 0, 0, 0.8);
  --readyourvid-shadow: rgba(0, 0, 0, 0.25);
  --readyourvid-frosted: rgba(15, 15, 15, 0.8);
}
```

If the project keeps only a media query, duplicate the dark block inside `@media (prefers-color-scheme: dark) { :root:not([data-theme="light"]) { ... } }`. Add `--readyourvid-*` aliases for the inverse text tokens (`#fff` and `#0f0f0f` on light, swapped on dark) and the interaction state tokens from section 1.3 when components need them.

## 7. Decisions to confirm before implementation

1. Theme selection: ship both themes with `prefers-color-scheme` or keep dark only, and whether to add a manual Device/Light/Dark selector like YouTube. The readyourvid templates currently force `color-scheme: dark` in `templates/base.html` L9.
2. Fonts: Roboto is open source, while YouTube Marquee is served from Google Fonts and its bundling license is unclear. Choose a network Google Fonts request, a local Roboto fallback, or vendored Roboto. Adding font files or a network font request changes dependencies and needs approval; the project dependency list in `Cargo.toml` is fixed.
3. Search placement and results: moving the search form into the masthead and switching search results from the current card grid to YouTube search rows. Both change `base.html` and `search.html` structure and the search template's loop.
4. Article prose size: use body-l 16/22 for a more readable long-form column or body-m 14/20 to match the measured watch description exactly.
5. Icons: use inline SVG icons at 24px (search, actions, menu) instead of adding an icon dependency. Inline SVGs avoid a new package in the fixed dependency list.

## 8. Limitations

- Measurements cover desktop at 1440x1000 with a 1425px client width only. Mobile and intermediate widths are not measured except for the sidebar breakpoints recorded in the home skeleton stylesheet (792px and 1311px).
- The data reflects live YouTube on 2026-12-22, including A/B experiments and build hash `17af9725`. Component markup and class names may change.
- Scope excludes the video player, Shorts, comments, live chat, notifications, dialogs, and voice search behavior. Only the search box, browse cards, search rows, channel header, watch metadata and actions, description panel, buttons, chips, loading skeletons, and error or status tokens are covered.
- The live CSS contains feature-gated redesign variants for chips and possibly other components. The note records the un-flagged rendered state from the captures.
- The light channel capture and the light half of the watch capture were excluded because the theme did not switch; the light watch values come from the separate light capture, and the channel geometry comes from the dark capture.
- Exact computed styles can vary with browser, fonts, and experiments; the token values are a snapshot, not a stable API contract.

[main-css]: https://www.youtube.com/s/_/ytmainappweb/_/ss/k=ytmainappweb.base_module_set.jCg_jcnf5EM.L.X.O/am=AAAAAIAAAAYABGB_/d=0/rs=AGKMywFZGzDJ9H-PRyMCZbVHmZxbeqRVRw
[home-skeleton]: https://www.youtube.com/s/desktop/17af9725/cssbin/www-main-desktop-home-page-skeleton.css
[watch-skeleton]: https://www.youtube.com/s/desktop/17af9725/cssbin/www-main-desktop-watch-page-skeleton.css
[fonts-css]: https://fonts.googleapis.com/css2?family=Roboto:wght@300;400;500;700&family=YouTube+Marquee:opsz,wdth,wght@9..72,25..125,300..800&display=swap
[home-page]: https://www.youtube.com/
[search-page]: https://www.youtube.com/results?search_query=lofi+hip+hop&hl=en&gl=US
[channel-page]: https://www.youtube.com/@YouTube/videos?hl=en&gl=US
[watch-page]: https://www.youtube.com/watch?v=testvideo03&hl=en&gl=US
