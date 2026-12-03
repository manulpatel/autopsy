# Requirements: 16 — The Kiroween viewer

## Introduction

Spec 15 made the viewer quiet and readable. For the Kiroween entry it also needs an
identity of its own: a first screen that is memorable for a judge who has never seen
it, and a case view a newcomer can follow without help. The horror mood may not hide
the answer: spec 14 tried theme words on labels and dropped them for that reason.

Engine behaviour, the bundle format and the claim checks do not change.

## Glossary

- **Spectrogram**: the incident drawn as a grid, one row per service, one cell per
  10-second bucket, each cell's brightness from that bucket's error rate.
- **Scene**: a real photograph behind the top of a view, blended into the page black.
- **Claim score**: supported claims out of all claims, counted from the engine's results.

## SPEC — the spectrogram

1. Every cell's level SHALL come from the bundle's counts on a fixed scale (bins at
   0.1%, 5%, 15%, 30%, 60%), the same for every recording.
2. A bucket without requests SHALL be drawn as a gap, never as a healthy cell.
3. Only the two highest levels (30% and up) SHALL be red.
4. Rows SHALL list root candidates first, then other anomalous services, then the rest.
5. Hovering a cell SHALL show the service, the time and the rate as text. In the case
   view, clicking a cell SHALL select that service and move the timeline to that bucket.
6. Text in the chart SHALL render at its CSS size at every width (no viewBox shrink).

## HERO — the first screen

1. The hero SHALL replay the real recording as a sweep, pausable by a visible button,
   on hover, off-screen and in a hidden tab.
2. With `prefers-reduced-motion: reduce` the hero SHALL show the complete recording
   and nothing SHALL animate after the page settles.
3. The two hero buttons SHALL be the same size; only the fill marks the primary one.

## CASES — the case list

1. Each shipped case SHALL show its own spectrogram as its cover, computed in the browser.
2. The real recording SHALL be the large card; synthetic cases SHALL be smaller.
3. Each card SHALL show facts counted from its recording: services, window length, changes.

## CASE — the case view

1. A sticky bar SHALL offer three numbered steps (What broke, Is the postmortem true,
   The evidence) and mark the one on screen.
2. Beside the verdict, a claim score SHALL say how many claims the recording supports and
   link to the claims.

## LOOK — identity and honesty

1. Atmosphere SHALL come from openly licensed photographs, credited on the page and in
   `web/src/img/CREDITS.md`; no gradients, glows, noise or scan lines over the data.
2. Labels and answers SHALL stay literal; a gothic face is limited to the wordmark and
   the hero question.
3. The logo SHALL be an original drawing (a scene marker with the incident's trace).
4. Every font and image SHALL be bundled; the site still works with the network off.
5. Text contrast SHALL stay at or above WCAG AA (numbers in `docs/DESIGN.md`).
