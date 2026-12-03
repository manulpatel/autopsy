# Design: 16 — The Kiroween viewer

The full visual rules, tokens and contrast numbers are in `docs/DESIGN.md`. This file
records the structure and the decisions.

## World

A spectrum analyser left running under a streetlight on a foggy night. The interface is
quiet (graphite neutrals, hairlines, one lantern accent); the mood comes from two
public-domain photographs and two moments of motion: the sweep, and the light failing
once when the sweep reaches the onset, together with the hero question.

The direction was set with the Impeccable skill (product interview, direction roll),
the motion was reviewed with the review-animations, animation-performance and
choreograph skills, and the result was audited with the unslop skill.

## Files

| File | What it holds |
|---|---|
| `web/src/spectrum.ts` (+ test) | `levelOf` (fixed scale), `spectrumOf` (rows, rates, changes, onset), `factsOf`, `durationText` |
| `web/src/components/Spectrum.tsx` | The spectrogram in four sizes (`hero`, `panel`, `feature`, `thumb`); viewBox = measured width |
| `web/src/components/Landing.tsx` | Hero with sweep and pause, how it works, case stage |
| `web/src/components/CaseNav.tsx` | Sticky step bar, claim score |
| `web/src/components/art.tsx` | Logo (draws itself), trace loader, empty state, scalpel icon, verdict marks |
| `web/src/chart.ts` | `heroCaption` (moved from the removed `Specimen.tsx`) |
| `web/src/usePlayback.ts` | `frozen` option for the pause button |
| `web/src/img/`, `web/src/fonts/` | Photographs with credits; Pirata One, Big Shoulders Display |

## Decisions

| Decision | Alternatives | Why |
|---|---|---|
| Spectrogram hero from the real recording | service map replay; stock Halloween art; 3D scene | Shows every service at once, honest, and unlike any template |
| Sweep by moving a veil and a line with `transform` | per-cell class changes | 38 running transitions became 3; worst frame gap 133 ms became 33 ms (headless) |
| Real photographs for mood | CSS noise fog, radial washes | Decoration should show something true; washes read as generated |
| Gothic face in two places only | gothic headings | Readability; Pirata One over Grenze Gotisch, whose capital I reads as J |
| Claim score beside the verdict | claims list only | The page's question is answered in the first screen of a case |

## Checks

`scripts/browser-check.mjs` asserts the hero spectrogram (12 rows, payment first, a text
alternative, red cells), four computed covers, the real-or-synthetic tags, reduced
motion (no running animations, no sweep), bundled fonts with no foreign requests, and
no sideways scroll at 390 and 360 px.
