# Design of the viewer

## The world (Kiroween redesign)

A spectrum analyser left running under a streetlight on a foggy night. Two real photographs
(public domain, `web/src/img/CREDITS.md`) carry the atmosphere: a streetlight in fog above the
landing instrument and, fainter, behind the case verdict; foggy woods behind the case list.
The interface over them stays quiet: graphite neutrals, hairlines, one lantern accent. The
incident appears as a spectrogram (every service a row, every 10 s a cell); where the fault is,
the signal brightens from teal through amber into red. The horror is in the photographs, the
gothic voice and two moments of motion; answers stay literal ("payment broke at 17:10:30 UTC").

Passed through the `unslop` skill (heydamir/unslop, CC BY 4.0): no washes, glows, noise
textures, uppercase tracked labels, unicode glyphs as icons (the → and ↗ arrows after
button and link text are the one exception), or hover lifts.

Audience: Kiroween judges first, then engineers. It should feel made for Halloween and still
read as a professional tool.

## What a first-time visitor sees
1. **Landing page.** One question ("An AI wrote your postmortem. Is it true?"), one
   sentence that says what Autopsy does, one primary button (the real recording with the
   postmortem Kiro wrote) and one secondary button (a draft with wrong claims), both the
   same size. Beside them, under a streetlight in fog, the real recording sweeps in as a
   spectrogram, with a pause button. Below: three steps (Record, Write, Check), then the
   cases on a stage: the real recording as one large card, the synthetic ones smaller,
   each with its own computed spectrogram and counted facts.
2. **Case view.** A sticky bar with three steps (What broke, Is the postmortem true, The
   evidence) and the export buttons. The engine's answer as a title ("payment broke at
   17:10:30 UTC") with the cause under it and the claim score beside it. Then the
   "what happened" flow, the spectrogram of every service, the claims with suspects and
   notes beside them, and the service map with the timeline and the selected service's
   numbers.

## Rules
| Rule | How |
|---|---|
| One primary action per screen | One filled button on the landing page. Everything else is outlined or a text link |
| Progressive disclosure | Each panel has a title and at most one line of help. Details open on click |
| Use the width | Desktop first: content up to 1360 px. Hero: the headline spans the width, then lead and buttons (4 of 12 columns) beside the instrument (8). Case view: two columns (main and a 400 px side). Below 900 px everything stacks; phones never scroll sideways (the case spectrogram scrolls inside its own box) |
| The spectrogram (`spectrum.ts`, `Spectrum.tsx`) | One row per service, one cell per 10 s bucket. Fixed scale for every recording: level 0 below 0.1%, then 0.1%, 5%, 15%, 30%, 60%+ (`LEVEL_BOUNDS` in per mille). A bucket without requests is a thin grey dash, never a dark cell. Root candidates first, then other anomalous services, then the rest. Change marks: lantern for the top suspect, grey for others, dashed for an undo. Onset is a dotted bone line. Hover shows service, time and rate in one line under it |
| Red is earned | Red only for failure: the two highest spectrogram levels (30% and up), failing nodes and bars, contradicted claims, and the brand (logo trace, top hairline, "Is it true?"). Amber is the 15% level and warnings; it is not red |
| Colour means something | Lantern orange `--accent` marks changes and anything clickable; violet unverifiable; green supported. Accent and status colours only through the tokens in `:root` of `web/src/styles.css`. Some near-black surface shades, the photo masks, shadows, the white hover fill of the primary button and white text on red marks are still written directly in `styles.css` (to tidy: move them into tokens) |
| Type | Pirata One (a readable blackletter) for the wordmark and the one question "Is it true?" only. Big Shoulders Display (600, uppercase) for the hero line, section titles and the case verdict. IBM Plex Sans for text, IBM Plex Mono for ids, numbers and times. All four bundled (`web/src/fonts`, `@fontsource`) |
| Chart text | The spectrogram's SVG viewBox is its measured pixel width, so 1 unit is 1 px: labels are 14 px in the hero, 12 px in the case view, legend 13 px. Narrow screens (under 520 px) shrink the label column instead of the text. The legend labels the bins 0%, under 5%, 5 to 15%, 15 to 30%, 30 to 60%, 60%+; the "0%" bin is level 0, so it also holds rates under 0.1% |
| Hero buttons | Both are 360 px wide and 48 px high; only the fill says which is primary |
| Case list | A stage: a bundled CC0 photo behind (darkened, `web/src/img/CREDITS.md`), one large file card for the real recording, three smaller for the synthetic ones. Each card has a file-name bar, a framed glass slide with corner marks holding the computed spectrogram, and three counted facts (services, window length, changes). Borders are `--border-strong` so cards never merge |
| Covers | Each case in the list shows its own recording as a small spectrogram, computed in the browser from the shipped file. `web/public/cover.png` (social card) and `docs/img/banner.png` are screenshots of the real page, regenerated by rendering the landing page with reduced motion |
| Case view | A sticky bar with three numbered steps (What broke, Is the postmortem true, The evidence) that mark the one on screen, and the export buttons. The verdict sits beside a claim score (supported out of total, counted from the engine's results) that links to the claims |
| Project links | Watch the demo (film frame), Read the write-up (case file), Dissect the code (scalpel): drawn icons in the mark's stroke. Top bar: compact chips, icons only on phones. Footer: one row each, with the host in mono and an outward arrow. Set at build time (`web/src/links.ts`); a link that is not set is not shown |
| Footer | The mark drawn large when it scrolls into view, then the small print and photo credits |
| Icon | A scene marker (the tent beside evidence) with the incident's red trace cutting through it. Same drawing as favicon and wordmark (`components/art.tsx`); it draws itself on load (tent, ground, then the trace). Verdict badges use drawn marks, not text glyphs. The earlier sheet ghost was dropped because it read as a Pac-Man ghost. Loading: the trace draws itself on a loop. Empty state: an empty marker |
| Atmosphere | Real photographs only, masked into the page black (the only gradients). No glows, noise or scan lines. When the sweep reaches the onset, the streetlight fails once together with the question |
| Motion | Reviewed with the `review-animations`, `animation-performance` and `choreograph` skills and audited with `unslop`. One lead at a time: the logo draws itself (tent, ground, then the trace); the headline lines surface (600 ms, 110 ms steps, 6 px blur); lead and buttons rise at 330 ms; the sweep starts at 800 ms (one bucket per 90 ms, 3.2 s pause, repeats; a Pause button, and it also pauses on hover, off-screen and in a hidden tab). "Is it true?" flickers and the streetlight fails once, at the moment the scan line reaches the onset. The sweep is composite-only: cells are memoised; a veil and the scan line move by `transform`. Hover: colour and border changes; the arrows on buttons and case cards move 4 px (`transform`); the logo trace redraws, the scalpel tilts. The footer mark draws itself when scrolled into view. Card press: `scale(0.98)`, 160 ms. Easing `cubic-bezier(0.22, 1, 0.36, 1)`. Under `prefers-reduced-motion`: a 300 ms fade only, the full recording, every drawing complete and still |
| Honest drawings | Every cell, bar and node comes from the bundle or the report. Charts use a fixed 0 to 100% scale; nothing is drawn for data that is not there |
| Readable engine text | Engine text goes through `readable()`. The AI's sentences are shown exactly as written |
| Plain words | No theme vocabulary in labels or answers |
| No localhost links | The viewer never builds a link to a tracing tool. Example trace ids are plain text |
| No technology list | Kiro and MCP are named once, where they do the work (step 2) |

## Contrast (WCAG 2.2, from relative luminance)
Text needs 4.5:1, controls and the focus ring 3:1.
| Pair | Ratio |
|---|---|
| bone `#e6e8e3` on surface `#0d0f12` | 15.6 |
| secondary `#a9aea8` on surface | 8.5 |
| tertiary `#8a908b` on surface / on `#13161a` / on instrument glass `#0b0e11` | 5.9 / 5.6 / 5.9 |
| lantern `#f0a45c` on surface | 9.3 |
| red text `#ff7a6e` on surface / on its tint `#2a1012` / hero on page `#07080a` | 7.5 / 7.0 / 7.9 |
| violet `#bba8ff` on its tint `#1c1830` | 8.3 |
| green `#7fd3a3` on its tint `#0f2219` | 9.3 |
| amber `#e2bd52` on its tint `#29230f` | 8.7 |
| white on `#c2352c` (step numbers, ROOT tag) | 5.5 |
| primary button `#07080a` on bone | 16.2 |
| blood `#e0483c` for shapes on surface | 4.7 (shapes only) |
| spectrogram levels against the empty cell `#14181c`: 30% red / 15% amber / 5% green / 0.1% teal | 4.4 / 7.4 / 2.7 / 1.4 |

The two lowest spectrogram levels are deliberately faint (they are near-normal). The hover
read-out and the error-rate chart give every value as text. Computed with the WCAG formula
from the hex values in `web/src/styles.css`.

## What was tried and dropped (spec 14, the first themed look)

Kept as a warning for the Kiroween look: the mood may not replace or hide the answer.
A "coroner's console" theme: condensed display type, a drafting grid with grain and a
vignette, corner brackets, ink-stamp verdicts, a heartbeat line, theme words beside the
literal ones ("time of death", "toe tag", "exhibit"), a strip listing six technologies.
It looked like a template, hid the answer under labels and pushed the content into one
narrow column. The heartbeat also drew small spikes for 0% buckets, which is not data.
