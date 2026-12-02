# Design: a coroner's console in a Frankenstein laboratory

Autopsy's look is a Frankenstein theme (different technologies stitched into one application). The look follows the story of the product, and the
rule is simple: the theme changes the vocabulary and the mood, never the information.
Every themed word sits next to the literal one. The full direction, written so that any
agent can rebuild it, is `.kiro/specs/14-forensic-viewer/design.md`; the short rules are
in `.kiro/steering/visual-design.md`.

## The story the page tells
- **The creature** is the AI agent that writes the postmortem. **The coroner** is the
  deterministic Rust engine, running in your browser, that checks every claim.
- **The incident is the body on the table.** The first screen replays the real
  recording: the service map, and a heartbeat line whose spikes are the payment
  service's real error rate, turning ragged and red at the onset ("time of death").
- **Stitched from six parts** (OpenTelemetry, Rust, WebAssembly, React, MCP, Kiro) is
  the Frankenstein category made visible, each part with its job, joined by stitched seams.
- The wrong-claim demo ("Watch a wrong claim get caught") is one click from the first
  screen.

## Accessibility rules and what was done
Sources are linked so the choices can be checked.
| Finding | Source | What we did |
|---|---|---|
| Normal text needs 4.5:1 contrast and UI parts 3:1; a dark mode does not pass by itself | [WCAG 2.2 contrast guide](https://www.web2generators.com/blog/design-an-accessible-color-system-contrast-states-dark-mode-and-css-tokens/), [dark mode pitfalls](https://tools.miku.ac/blog/dark-mode-contrast-pitfalls) | Measured every text colour on the surface it sits on; the full table is below. The dashed and stitched lines are decoration only |
| Focus must be visible with a 2 px outline and good contrast | [Focus guidance](https://lobehub.com/skills/kreek-agent-booster-pack-accessibility) | 2 px brass focus ring on every control (8.8:1 on the page colour), plus a skip link |
| Do not rely on colour alone | WCAG 1.4.1 | Verdict badges carry a symbol and a word (supported, contradicted, unverifiable, wording) |

## Choices
- **Balance:** 65% precise instrument, 25% laboratory atmosphere, 10% horror. The horror
  comes from light and precision (a pool of warm light, a vignette, a line that starts
  beating wrong at an exact second), never from clip-art.
- **Palette ("mortuary at 3 a.m."):** near-black ground (`#080A0D`), bone-white text,
  brass for evidence, changes and focus, surgical teal for "alive and checked", oxide red
  only for broken things, violet only for stitches and the wording check.
- **Fonts, all bundled with the site (99.6 KB, no request leaves it):** Barlow Condensed
  for the headline, the wordmark and panel titles; IBM Plex Mono for every number, time,
  id and label; IBM Plex Sans for the rest.
- **Surfaces:** a 32 px drafting grid, static grain and a vignette under the content;
  panels with 2 px corners and four corner brackets (drawn as backgrounds, so a focus ring
  is never clipped); exhibit labels (EXHIBIT 01 to 04) above each panel title.
- **Where each motif appears and what it means:**

| Motif | Where | Meaning |
|---|---|---|
| Heartbeat line | Landing specimen, the time machine | One beat per 10 s bucket, spike height from the real error rate |
| Time of death | Next to every onset, always with the word "onset" | `incident_onset` |
| Toe tag | The case header | Which file you are looking at |
| Ink stamp | Each claim verdict | The engine's ruling (word and symbol, not colour alone) |
| Stitched seam | The six-part strip; a claim whose sentence disagrees with its check | Separate parts joined; a seam that does not hold |
| Diamond on a dotted suture | The service map | A change stitched to the service it touched; grey if it undid another |
| Scanner sweep | The specimen (slow), the claim list (once after an edit) | Being examined |
| Spark | The logo, the status dot when the engine starts | The WebAssembly engine coming alive |

- **Words:** literal labels stay (CAUSE OF FAILURE, SUPPORTED, CONTRADICTED, UNVERIFIABLE,
  WORDING MISMATCH, onset). Themed lines are added beside them, never instead of them.
- **Orientation:** a short "How to read this page" legend, open the first time and
  remembered as closed. Hover text on each verdict explains what it means.
- **Honesty:** the real recording is shown as the engine answers it, false sites
  included, with a tag that says REAL RECORDING or SYNTHETIC. The hero's facts (services,
  changes) are counted from the file, and its caption says how many more services the
  engine flagged. The loading bar is indeterminate because the engine reports no progress.
- **Phones:** one column, buttons full width, the service map scrolls sideways inside its
  own box. The browser check fails if the page scrolls sideways at 390 px or 360 px.

## Motion (all of it off under `prefers-reduced-motion: reduce`)
| What | Duration | Reduced motion |
|---|---|---|
| Specimen replay (pauses on hover, off-screen, hidden tab) | 350 ms per bucket, 2 s end pause | One still frame, three buckets after the onset |
| Scanner sweep | 6 s loop | Not drawn |
| Calls flowing on the map; calls into a broken service stutter | 1.4 s; 3.2 s in six steps | None (broken calls stay dashed) |
| Glow on a broken root cause | 1.6 s | Fixed |
| Engine scan bar; one spark on the status dot | 1.2 s; 600 ms once | Static; none |
| Verdict stamps (once per set of verdicts) | 180 ms, 40 ms stagger | None |
| Claim-list sweep after an edit | 500 ms once | None |

Nothing flashes more than three times a second, and there is no sound.

## Contrast, measured (WCAG ratios from relative luminance)
Text needs 4.5:1, controls and the focus ring 3:1.

| Pair | Ratio |
|---|---|
| bone on carbon (body text) | 14.2 |
| bone-white lead text on carbon | 10.4 |
| muted on carbon / on raised / on void | 7.1 / 6.7 / 7.8 |
| surgical on its tint (supported) | 8.5 |
| brass on its tint (unverifiable, suspects) | 7.5 |
| violet on its tint (wording) | 7.3 |
| oxide-ink on its tint (contradicted) | 7.1 |
| oxide-ink on carbon | 7.5 |
| ROOT tag text on oxide | 5.1 |
| primary button text (ink on bone) | 14.7 |
| skip link text (ink on brass) | 8.3 |
| brass focus ring on the page colour | 8.8 |
| control border on carbon / on void | 3.3 / 3.6 |
| oxide stroke of a broken node on its fill | 4.6 |

Decoration (hairlines, the grid, the stitched lines) is allowed to be below 3:1; nothing
that carries meaning relies on it.

## What was tried and rejected
- **A 3D "stitched core" hero** (a procedural WebGL object with orbiting fragments). It was
  built as a sketch next to the SVG one. It only says "stitched together", costs a large
  download and needs a fallback when WebGL is missing. The SVG specimen shows the product's
  actual answer before any click and adds almost no code.
- **Neon green and crimson, pumpkin orange, glass panels, gradient text:** these read as a
  Halloween template. Banned in the design document.
- **Shader backgrounds, sound effects, a component kit with Tailwind, an icon font:** each
  hurts reading the data, breaks the offline or plain-CSS rules, or adds parts for no gain.
- No light theme.
