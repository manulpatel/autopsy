# Design: 14 — The forensic viewer

> **Superseded on 2026-12-03 by spec 15 (`../15-quiet-viewer/`).** The look described here was built, then replaced: it read as a template and hid the answer. Kept as a record of what was tried.

This file is written so that any coding agent (or person) can pick it up cold and build
it. Read §0 and §1 first, then §10 (what must not break), then work through
`tasks.md`. Every number here was measured on 2026-12-02 unless marked "to verify".

---

## 0. Start here (context for a new agent)

**What Autopsy is.** A flight recorder for microservice incidents. A Rust recorder
turns OpenTelemetry traces plus change events (feature-flag flips, deploys) into one
small `.autopsy` file. A deterministic Rust engine finds the incident and ranks the
changes that could have caused it. An AI agent (Kiro, through MCP) writes the
postmortem as structured claims, and the same engine, compiled to WebAssembly, checks
every claim in the browser: `supported`, `contradicted` or `unverifiable`, plus a
wording check (does the sentence say what its own check says). The viewer is a static
site: no server, no API key, nothing uploaded.

**Pitch on screen:** "An AI wrote your postmortem. Is it true?"

**Stack of the viewer (`web/`).** Vite 8, React 19, TypeScript strict
(`noUncheckedIndexedAccess` on), plain CSS in one file `web/src/styles.css`,
hand-written SVG (no chart or graph library), Vitest for pure helpers. The engine is in
`web/src/wasm/pkg` (generated; do not edit) and wrapped by `web/src/engine.ts`.

**Commands** (run from `web/` unless noted):
```
npm install
npm run dev                      # http://localhost:5173
npm test                         # Vitest
npm run build                    # tsc --noEmit && vite build -> web/dist
npx vite preview --port 4173     # serve the build
node ../scripts/browser-check.mjs   # from web/, with preview running; screenshots in /tmp/autopsy-check
```
`npm run wasm` rebuilds the engine; you do not need it for this spec (no Rust changes).

**Hard rules for this spec.**
- No Rust changes, no change to the bundle format or to engine output.
- Do not stop, restart or touch any running `autopsy-recorder` process, Docker
  container, `/tmp/autopsy/` or `opentelemetry-demo/`. Recordings may be running.
- No new runtime dependency except the three font packages in §3.2.
- Do not name companies in committed docs or commit messages (repository rule).
- Keep `web/src/types.ts` in sync if a Rust report struct is used differently (it is
  not expected to change here).
- The site must work offline after the first load.

**Files you will touch.**
| File | What changes |
|---|---|
| `web/src/styles.css` | Rewritten around the tokens of §3; sections in the order of §3–§8 |
| `web/src/main.tsx` | Import the font CSS files |
| `web/index.html` | `theme-color`, favicon colours |
| `web/src/App.tsx` | Masthead, loading state, loads the specimen data, case header |
| `web/src/components/Landing.tsx` | Hero layout, specimen, facts strip, parts strip |
| `web/src/components/ServiceGraph.tsx` | Flow edges, root glow, change sutures, `variant` prop |
| `web/src/components/Timeline.tsx` | Uses `VitalSigns` for the chart |
| `web/src/components/Claims.tsx` | Stamp badges, re-check sweep |
| `web/src/components/Suspects.tsx`, `Evidence.tsx`, `HowToRead.tsx` | Class names for the new surfaces only |
| new `web/src/components/VitalSigns.tsx` | The heartbeat line (§7.2) |
| new `web/src/components/Specimen.tsx` | The hero drawing (§7.1) |
| new `web/src/vitals.ts` + `vitals.test.ts` | Pure maths for beats and summaries |
| new `web/src/usePlayback.ts` | Loop timer with pause rules (§7.1) |
| `scripts/browser-check.mjs` | New checks (§10.2); old ones untouched |
| `docs/DESIGN.md` | Updated choices and contrast numbers |
| new `.kiro/steering/visual-design.md` | Appendix A, verbatim |

---

## 1. Decisions already made (do not reopen without asking)

| Decision | Alternatives considered | Why |
|---|---|---|
| Frankenstein theme | A plain developer look | The product is literally six technologies stitched together (OpenTelemetry, Rust, WebAssembly, React, MCP, Kiro) |
| Hero = the real incident drawn in SVG ("specimen") | A procedural Three.js 3D "stitched core" | Both were sketched. The 3D object only says "stitched"; the SVG shows the product's real answer before any click, adds ~0 KB instead of roughly 150 KB gzipped (estimate, to verify), and has no WebGL failure path |
| Palette "mortuary at 3 a.m." (§3.1): bone, oxide, surgical teal, brass, suture violet | Neon green and crimson; the current GitHub-like palette with pumpkin orange | Reads as a precise instrument. Neon and pumpkin read as a Halloween template |
| Fonts: Barlow Condensed (display), IBM Plex Sans (text), IBM Plex Mono (data) | Space Grotesk, Syne, JetBrains Mono, Inter | Condensed display gives the case-file headline; Plex Sans and Plex Mono are one family, which looks deliberate; Inter is the default of most generated UIs |
| Plain CSS and SVG only | WebGL shader backgrounds, a sci-fi frame library with sounds, a Tailwind component kit, a CSS "augmented" border library, a GLSL Vite plugin | Tech rules say plain CSS; shaders behind data hurt reading; `docs/DESIGN.md` rules out sound; fewer moving parts |
| Horror from light, precision and restraint | Skulls, blood, pumpkins, bats, dripping fonts | The theme must never hide the evidence (product steering). Balance: 65% precise instrument, 25% laboratory atmosphere, 10% horror |

---

## 2. Art direction

### 2.1 The idea in one paragraph
Autopsy is a coroner's console in a laboratory where a creature was stitched together.
The incident is the body on the table. The engine is the coroner: cold, exact, always
showing its numbers. The AI is the creature: it writes, and it gets checked. The page
should feel like a night shift in that lab: a dark room, a pool of warm light on the
specimen, hairline instruments, paper evidence tags, a heartbeat monitor. The unsettling
part is the precision, a red line that starts beating wrong at an exact second.

### 2.2 Where each Frankenstein / horror motif is allowed
| Motif | Where | Meaning it carries |
|---|---|---|
| Stitches (dashed seam with cross-stitches) | The six-parts strip joins; a claim with a wording mismatch | "Separate parts joined" and "a seam that does not hold" |
| Heartbeat (ECG) | Hero specimen; time machine in the case view | The service's real error rate over time |
| Time of death | Next to every onset | `incident_onset`, always with the literal word "onset" |
| Toe tag | The case file name in the case header | Which bundle you are looking at |
| Ink stamps | Claim verdicts | The engine's ruling |
| Galvanic spark | The logo bolt (existing), one flash when the engine becomes ready | The WebAssembly engine coming alive |
| Scanner sweep | Hero specimen (slow), claim list once after a re-check | "Being examined" |
| Pool of warm light, vignette, grain, drafting grid | Page background only | Atmosphere; never over data |

Anything not on this list does not get a horror treatment.

### 2.3 Anti-slop rules (banned list)
The page must not look generated. Do not use:
1. Purple-to-blue or any rainbow gradient; gradient text; glowing text.
2. Glassmorphism panels (frosted blur cards) or `backdrop-filter`.
3. Uniform rounded cards everywhere (`border-radius` above 4 px on panels). Radius:
   2 px panels and controls, 999 px only for pills and dots.
4. A grid of identical feature cards each with an icon in a circle.
5. Emoji as icons. Icon fonts. Mixed icon sets. (Symbols already used: ✔ ✖ ? ≈, plus
   hand-drawn SVG for the logo and the diamond.)
6. Fake numbers: hand-typed counters, made-up uptime, progress percentages the code
   does not know.
7. Marketing filler: "Unlock", "Supercharge", "Seamless", "Revolutionize",
   "Next-gen", "Powered by AI", exclamation marks.
8. Horror clip-art: skulls, bats, pumpkins, blood splatter, cobwebs, dripping or
   "creepy" display fonts, glitch effects on real text.
9. Everything glowing. At most two glowing things per screen (the root node, the
   status dot).
10. Centred hero with a big gradient blob behind it. The hero is left-aligned copy and
    an instrument on the right.
11. Motion on paragraphs or headings. Motion lives only in the specimen, the stamps,
    the sweep, the spark and the edge flow.

Self-check before calling a screen done: cover the logo; could this be any other
product? If yes, it needs more of the product's own data on screen, not more effects.

---

## 3. Design tokens

### 3.1 Colours
Contrast numbers are WCAG ratios, measured with the relative-luminance formula.
`carbon` is the panel colour, `void` the page colour.

```css
:root {
  /* surfaces */
  --void:      #080A0D;  /* page */
  --carbon:    #11161C;  /* panels */
  --raised:    #161D24;  /* inputs, nodes, rows on panels */
  --steel:     #202A33;  /* hairlines, decorative borders (1.25:1, decoration only) */
  --hair:      #2E3B46;  /* stronger hairline, node stroke at rest (decoration only) */
  --edge-ui:   #5E6B77;  /* borders of interactive controls: 3.33:1 on carbon */
  --bruise:    #33232A;  /* atmospheric tint only, never text */
  /* text */
  --bone:      #E9E3D8;  /* primary text: 14.2:1 on carbon, 15.5:1 on void */
  --bone-2:    #C9C3B8;  /* lead paragraphs: 10.4:1 */
  --muted:     #9AA3AD;  /* metadata: 7.1:1 on carbon, 6.7:1 on raised */
  /* states */
  --surgical:  #7BC8B6;  /* healthy, supported: 9.3:1 */
  --brass:     #D4A45E;  /* evidence markers, changes, onset, focus ring: 8.0:1 */
  --oxide:     #D95C4F;  /* critical fills and strokes: 4.8:1 (large or non-text only) */
  --oxide-ink: #F08A7E;  /* red TEXT on dark: 7.5:1 on carbon, 7.1:1 on oxide-bg */
  --oxide-bg:  #2A1517;  /* background of a bad node or a contradicted row */
  --violet:    #B9A3E8;  /* wording check and stitches only: 8.2:1 */
  --ink:       #14110D;  /* text on bone buttons: 14.7:1 */
  --ink-red:   #1A0B0B;  /* text on oxide (ROOT tag): 5.1:1 */
  color-scheme: dark;
}
```
Mapping: `ok` = surgical, `warn` = brass, `bad` = oxide (text in oxide-ink),
`unknown` = muted, wording = violet, focus = brass. The old `--pumpkin` and `--green`
go away; replace every use.

Red is a state colour only: never a heading colour except the hero's "Is it true?"
line, never a button colour.

### 3.2 Fonts (self-hosted)
Install exactly these (versions on npm on 2026-12-02):
```
npm install @fontsource/barlow-condensed@5.3.0 @fontsource/ibm-plex-sans@5.3.0 @fontsource/ibm-plex-mono@5.3.0
```
Import only Latin subsets and only these weights in `web/src/main.tsx`, before
`styles.css` (file names checked in the 5.3.0 tarballs: `latin-400.css`, `latin-600.css`,
`latin-700.css` exist in all three packages):
```ts
import '@fontsource/barlow-condensed/latin-700.css';
import '@fontsource/ibm-plex-sans/latin-400.css';
import '@fontsource/ibm-plex-sans/latin-600.css';
import '@fontsource/ibm-plex-mono/latin-400.css';
import '@fontsource/ibm-plex-mono/latin-600.css';
```
```css
--font-display: 'Barlow Condensed', 'Arial Narrow', sans-serif-condensed, sans-serif;
--font-text: 'IBM Plex Sans', -apple-system, 'Segoe UI', Roboto, sans-serif;
--font-mono: 'IBM Plex Mono', ui-monospace, Menlo, monospace;
```
Use: display for the hero headline, the wordmark and card titles (`h2`) only. Mono for
every number, time, id, trace id, label, tag, badge, eyebrow. Text for everything else.

Type scale (desktop; phone in brackets): hero headline 72/0.95 [44], `h2` 26/1.1
display uppercase-by-content [22], body 15/1.55, lead 17/1.55 [16], labels 11 mono with
letter-spacing 0.18em, data 12–13 mono. Never letter-space body text.

**Gotcha:** do not use `text-transform: uppercase` on anything the browser check reads
with `innerText` (Chrome returns transformed text). Write uppercase words in the source
when you want them uppercase, and keep the hero headline in sentence case in the DOM;
it may be uppercase by typing it so only if the check is updated to compare
case-insensitively. Simplest: keep the headline sentence case. The condensed font
carries the drama without capitals.

### 3.3 Spacing, lines, radius
- Spacing steps: 4, 8, 12, 16, 24, 32, 48, 72 px. Page side padding 40 px desktop,
  16 px phone. Max content width 1240 px.
- Radius: 2 px (panels, buttons, inputs, nodes), 999 px (pills, dots). Nothing else.
- Lines: 1 px `--steel` between sections, 1 px `--hair` around panels, 1 px
  `--edge-ui` around controls.

### 3.4 Surfaces
1. **Page background** (on `body`): `--void`, plus one warm pool of light behind the
   hero specimen: `radial-gradient(700px 500px at 72% 38%, rgba(217,92,79,.09), transparent 70%)`
   and `radial-gradient(600px 400px at 70% 55%, rgba(212,164,94,.05), transparent 70%)`.
   Use `background-attachment: fixed` off; the glow scrolls away with the hero.
2. **Drafting grid** (`body::before`, fixed, `pointer-events: none`, `z-index: 0`):
   two 1 px line gradients, `rgba(233,227,216,.035)`, 32 px cells.
3. **Grain** (`body::after`, fixed, `pointer-events: none`): an inline SVG
   `feTurbulence` (`baseFrequency .9`, `numOctaves 2`) as a data-URI background, tiled
   at 160 px, `opacity: .05`, plus the vignette
   `radial-gradient(ellipse at center, transparent 55%, rgba(0,0,0,.55))`. Static: never
   animate grain (repaint cost).
4. **Panel** (`.card`): `--carbon`, 1 px `--hair` border, radius 2 px, padding 20 px
   24 px. Instead of the old inner dashed stitch, four **corner brackets**: a `::before`
   with eight small linear-gradient backgrounds forming 10 px L-shapes in `--edge-ui`
   at each corner (no `clip-path`, so focus rings are never clipped).
5. **Panel label**: every panel title gets a small mono serial above it, for example
   `EXHIBIT 02 · SERVICE MAP`. The number is the panel's order on the page, fixed in the
   JSX, not data. Literal title stays in the `h2`.
6. **Specimen stage** (hero only): chamfered corners with `clip-path: polygon(...)`
   (22 px). Allowed here because nothing inside it is focusable.
7. **Buttons**: primary = `--bone` fill, `--ink` text; secondary = transparent, 1 px
   `--edge-ui`, `--bone` text; hover = border `--brass`; focus = 2 px `--brass` outline,
   offset 2 px. Height 44 px (touch target). No `clip-path` on buttons.
8. **Tags and pills**: mono 11 px, 1 px border in the state colour, text in the state
   text colour, background the state's dark tint. Pills 999 px radius; tags 2 px.

---

## 4. Layout

- Masthead (sticky is not needed): wordmark left, `CASE FILE // <name or "no case open">`
  centre (mono, muted), engine status right with the status dot. One line, 60 px tall,
  1 px `--steel` underline. On a phone: wordmark and status only.
- Landing: hero (two columns, 42% / 58%, min-height `calc(100vh - 60px)` capped at
  860 px), then "How it works", then "Stitched from six parts", then "Case files".
  Under 900 px wide the hero stacks: copy first, specimen under it at 16:10.
- Case view: case header (full width), legend, then a two-column grid: service map +
  time machine full width, suspects and evidence side by side, claims full width,
  notes. Same breakpoints as today (one column under 860 px).
- Test widths: 1440, 1280, 768, 390, 360.

---

## 5. Screens, element by element

### 5.1 Masthead (`App.tsx`)
- Wordmark: `AUTOPSY` in display 700, 22 px, letter-spacing .32em, then a 6 px oxide
  square (the full stop of a report). Keep the coffin-and-bolt `Logo` SVG to its left,
  recoloured: coffin stroke `--bone`, bolt `--brass`.
- Status (`.engine`, `role="status"`, keep the class): while loading,
  `starting engine… (reanimating WebAssembly)` plus a 60 px indeterminate scan bar (a
  2 px brass segment moving left to right, 1.2 s, reduced motion: static at 40%).
  When ready, the existing text `engine ready · <version>` and a surgical status dot
  that sparks once (brass glow 600 ms, one time, reduced motion: none).
- The browser check waits for `engine ready` in `document.body.innerText`; keep the
  exact words.

### 5.2 Hero (`Landing.tsx`)
Left column, top to bottom:
1. Eyebrow (mono 11, brass, letter-spacing .25em):
   `KIROWEEN 2026 · FRANKENSTEIN · SPECIMEN 001`
2. Headline (`<h2 id="hero-title">`, keep it the only `h2` in `.hero`): "An AI wrote
   your postmortem." on one line, then "Is it true?" in `--oxide-ink`. Display font,
   72 px. Text must still contain `Is it true`.
3. Lead (bone-2, 17 px, max 46ch): keep today's sentence about the creature and the
   coroner, or: "Autopsy turns a microservice incident into one file. The creature (an
   AI agent) writes the postmortem; the coroner (a Rust engine running in your browser)
   checks every claim against the evidence."
4. Buttons (keep labels and handlers exactly): primary `Open the real incident`,
   secondary `Watch a wrong claim get caught`.
5. Hint (muted 13): keep today's hint text.
6. Facts strip (mono 12, two rows each: value in bone, label in muted), computed from
   the specimen data, shown only when it loaded:
   `<n> services · traced`, `<m> changes · recorded`, `0 servers · runs in your browser`.
   `n` = distinct `bundle.series[].service`; `m` = `bundle.changes.length`. The third
   one is a fact about the site, not data, and is allowed.

Right column: the `Specimen` (§7.1). Above it, inside the stage, a mono label
`SPECIMEN · REAL RECORDING · REPLAYED FROM THE FILE`. Under it, a one-line visible
caption (muted 12) that is also the text alternative, for example:
`payment broke at 07:19:25 UTC · cause found: chg-1 paymentFailure: off -> 50%`
built from `report` (first fault site, its top suspect). If there is no incident:
`No incident detected in this recording.`

### 5.3 How it works
Three steps as a horizontal "procedure" with a 1 px brass line joining three numbered
mono markers (`01 RECORD`, `02 WRITE`, `03 CHECK`). Keep the `.step` elements (three of
them) and the texts. No icons.

### 5.4 Stitched from six parts
One strip of six cells (keep `<ul class="parts">` with six `<li>`), separated by
stitched joins: a vertical dashed violet line with small cross-stitches (an inline SVG
data URI background on each `li + li`, left edge). Each cell: mono label
`PART 0<n>` in muted, the technology name in bone display 20 px, its role in muted 13.
On phone: a 2-column grid, stitches on the left edge of every second cell, and the
horizontal joins as a dashed top border.

### 5.5 Case files
Keep the structure (`.sample`, `.tag`, buttons). Each sample is an evidence drawer: a
row with a mono index `CASE 0<n>` on the left, the name, the tag (`REAL RECORDING` in
brass outline, `SYNTHETIC` in muted outline), and the buttons as secondary buttons in
a wrapping row. The drop hint stays. Dragging a file over the page shows a brass dashed
outline (exists as `.page.dragging`; recolour).

### 5.6 Case header (the verdict card, `App.tsx`)
Keep `section.verdict.card`, the `CAUSE OF FAILURE` label, the headline text, the
trust line (`data-testid="trust"`), the `open another` link (`button.link`, it must stay
inside `.verdict`), and `ExportMarkdown`. Add:
- A toe tag: an inline-block mono label with the file name, 1 px brass border, a small
  circle "hole" on its left (CSS radial-gradient), slight rotation −1.5°.
- An onset row: `ONSET (TIME OF DEATH) 07:19:25 UTC` (mono, brass), only when
  `incident_onset` is not null.
- Remove the old neck-bolt background on this card (one less ornament).

### 5.7 Service map and time machine
See §7.3 and §7.2. The panel label: `EXHIBIT 01 · SERVICE MAP`. The time machine keeps
its head text (`Time machine`, the UTC time, `T+…s`, the chart hint) and its slider
(`input[type=range]`, `accent-color: var(--brass)`).

### 5.8 Suspects (`Suspects.tsx`)
Label `EXHIBIT 02 · SUSPECTS`. Rank as mono `#1` in brass for the top one, muted for
others. Score track: 4 px, `--raised`, fill brass for #1 and `--edge-ui` for others.
Keep `.site-group`, `.revert` and its status classes (`confirmed` surgical, `partial`
brass, `none` oxide-ink, `no_data` muted), and the `Rule out` buttons.

### 5.9 Evidence (`Evidence.tsx`)
Label `EXHIBIT 03 · EVIDENCE`. The before/after table becomes a lab report: mono
numbers right-aligned, header row muted 11 px, 1 px `--steel` rows. Trace ids in mono
bone, links underlined on hover. Keep `.numbers`, `.traces`, `.trace-template input`.

### 5.10 Claims (`Claims.tsx`)
Label `EXHIBIT 04 · CLAIMS UNDER EXAMINATION`. Keep the tagline "The creature writes.
The coroner checks." in display 20 px violet (not italic serif any more).
- Tally pills: keep `.tally .pill` and their exact text (`5 supported` etc.).
- Each claim row (`li.claim.<status>`): `--raised` background, 3 px left rule in the
  state colour (surgical, oxide, brass). Contradicted rows get `--oxide-bg`.
- Badge → stamp: keep `span.badge.<status>` and its text. Style: mono 600 11 px,
  letter-spacing .12em, 1.5 px border in the state colour with a 1 px inner second
  border (`box-shadow: inset 0 0 0 2px <tint>, inset 0 0 0 3px <state>`), rotation
  −2°, state text colour. Stamp-in: from `scale(1.35)` and `opacity:0` to normal in
  180 ms, `cubic-bezier(.2,.8,.2,1)`, staggered 40 ms per row, only the first time a
  given result list appears (key the animation class on a result signature).
- Wording mismatch: keep `.claim.misworded` (violet stitched seam on the right edge,
  drawn with the same stitch SVG as the parts strip) and `.wording-mismatch` with its
  `WORDING MISMATCH` badge.
- Re-check sweep: when `results` changes after an edit, one 2 px brass line crosses
  the list top to bottom in 500 ms (`::after` on `.claim-list` with a keyed class).
- The JSON textarea: `--void` background, mono 12, 1 px `--edge-ui`.

### 5.11 Legend, notes, footer
- Legend (`details.card.howto`): keep text and `summary`; label `READ ME FIRST`.
- Notes: label `CORONER'S NOTES`, literal title `Notes on this analysis` stays.
- Footer: keep both lines; add one muted mono line `Examined in your browser. Nothing
  leaves this page.`

### 5.12 States
- Engine loading: §5.1.
- Specimen loading: the stage shows the drafting grid and the label
  `PREPARING SPECIMEN…` with the same indeterminate scan bar. Failure: §HERO.6.
- Empty postmortem (`.empty`, keep `role="status"` and its text): dashed `--edge-ui`
  outline, label `EMPTY TRAY` above the text.
- Error (`.error`, `role="alert"`): `--oxide-bg`, 1 px oxide border, text `--bone`, a
  mono `ERROR` label. No animation.

---

## 6. Vocabulary (themed word always beside the literal)

| Literal (stays, the check may read it) | Themed addition |
|---|---|
| onset | time of death |
| Cause of failure | (none: already the coroner's phrase) |
| Service map / Suspects / Evidence / Claims | EXHIBIT 01–04 labels |
| case file name | toe tag |
| SUPPORTED / CONTRADICTED / UNVERIFIABLE | drawn as stamps |
| wording mismatch | stitched seam |
| starting engine… | (reanimating WebAssembly) |
| empty postmortem | EMPTY TRAY |
| Notes on this analysis | CORONER'S NOTES |

Buttons always say what they do. No themed button labels.

---

## 7. Components

### 7.1 `Specimen.tsx` (hero drawing) and `usePlayback.ts`
**Inputs:** `bundle: BundleJson`, `report: Report`, `onOpen: () => void`.
**Root element:** `<div className="specimen">` (the browser check finds it by this class).
**Draws:** `ServiceGraph` with `variant="specimen"` and `VitalSigns` for the focus
service, inside the chamfered stage, plus the slow scanner sweep.

Focus service: `report.sites[0]?.service ?? report.root_candidates[0] ??
report.services[0]?.service`. On the real sample this is `payment`.

`usePlayback(count: number, opts: { stepMs: number; endPauseMs: number; startAt: number; still: boolean })`
returns `{ index, setHover }` and a `ref` for the element to observe.
- `still` comes from `matchMedia('(prefers-reduced-motion: reduce)')` (listen to
  changes). When still, `index` stays at `startAt` and no timer runs.
- Otherwise a `setTimeout` chain (not `setInterval`) advances one bucket every
  `stepMs` (350), waits `endPauseMs` (2000) after the last bucket, restarts at 0.
- Paused while hovered, while the observed element is not intersecting
  (`IntersectionObserver`, threshold 0.1), and while `document.hidden`
  (`visibilitychange`). Clear every timer and observer on unmount.
- `startAt` = `max(0, round((onset - window.start) / 10) + 3)`, the same formula as
  `App.tsx` uses when opening a case.
- React state changes about 3 times a second; that is fine. Do not animate at frame
  rate in React state.

Scanner sweep: a 120 px wide gradient rect (transparent to `rgba(123,200,182,.10)`
with a 1 px `rgba(123,200,182,.55)` leading edge) crossing the stage in 6 s with
`ease-in-out`, CSS animation, `animation-play-state: paused` when the playback is paused.
Reduced motion: not rendered.

Accessibility: the stage `div` is `aria-hidden="true"`, the caption under it (§5.2) is
the text. Click handler on the stage calls `onOpen` (mouse convenience); cursor
`pointer`; it is not focusable (the primary button is).

**Data loading (in `App.tsx`):** after `engineReady` and the sample index are loaded,
fetch `samples/real-payment-failure.autopsy` once, run `inspect` and `analyze([])`,
keep `{ bytes, bundle, report }` in a `specimen` state. Errors set `specimen` to
`null` silently. Pass it to `Landing`. Do not set the main `bytes` state (that opens a
case). The existing `loadSample` flow for the buttons stays unchanged.

### 7.2 `VitalSigns.tsx` and `vitals.ts`
**Props:** `bundle`, `report`, `service: string | null`, `index: number`,
`width = 760`, `height = 110`, `variant: 'case' | 'specimen'`, optional
`children` (the Timeline adds its change ticks through it).
**Root element:** `<svg className="vitals">`; the oxide path of bad beats has class
`beat-bad`, the main path `beat` (the browser check reads these).

**Pure helpers in `vitals.ts` (unit-tested in `vitals.test.ts`):**
- `beats(points: {bucket; rate: number | null}[], normal: number | null): Beat[]`
  where `Beat = { bucket; rate: number | null; health: Health; amp: number; jitter: number }`.
  `amp` in 0..1: `rate === null ? 0 : 0.12 + 0.88 * min(1, rate / peak)` with
  `peak = max(100, max rate)` (rates are per mille, as in `seriesOf`). `health` from
  `healthOf(rate, normal)`. `jitter` in −1..1 from the bucket index only:
  `((i * 37) % 11 - 5) / 5` when `health === 'bad'`, else 0.
- `beatPath(beats, width, height): string`: per beat of width `w = width / n`, from
  the beat's left: flat to 0.30w, small P bump (height 0.06h) at 0.38w, Q dip at 0.46w,
  R spike up to `mid - amp * 0.42h + jitter * 0.06h` at 0.50w, S dip down to
  `mid + amp * 0.24h` at 0.54w, back to mid at 0.60w, T bump (0.08h) at 0.75w, flat to
  w. Buckets with `rate === null` are a flat line (rendered dashed in a separate path).
  Round coordinates to 0.1 px.
- `summary(service, beats, onset): string`: for example
  `payment error rate: normal 0.0%, peak 78.1% at 07:19:45 UTC, onset 07:19:25 UTC.`
  Use `percent` and `clock` from `graph.ts`.

**Drawing:**
- Background `--void` at 60%, 1 px `--steel` frame, faint horizontal grid every 25%.
- Split the same path with two `clipPath`s at the onset x: before = surgical stroke,
  from onset on = per-beat colour (bad beats oxide, others surgical). Simplest correct
  way: draw the full path in surgical, then the bad beats' path segments again in
  oxide on top.
- Phosphor glow: an SVG `feGaussianBlur` (stdDeviation 2) merged under the stroke.
  This is one of the two allowed glows.
- "Pen" effect: beats right of the playhead at 35% opacity; the playhead a 1.5 px bone
  line with a 3 px bone dot where it meets the line. Label `T+<s>s` at its foot.
- Onset: dashed brass line, label `onset (time of death) HH:MM:SS UTC` (mono 10).
- Peak: a small mono label `peak 78.1%` near the highest beat.
- Left-top mono label: `VITAL SIGNS · <service> error rate · one beat = 10 s`.
- Text alternative: `role="img"` and `aria-label={summary(...)}`; in the specimen
  variant the whole stage is `aria-hidden` instead (the caption carries it).
- `service === null` (case view before a click): flat line and the text
  `click a service to take its pulse`.

`Timeline.tsx` keeps its outer markup (`.timeline`, `.timeline-head`, the slider, the
hint) and replaces its `<svg class="chart">` content with `VitalSigns variant="case"`,
passing the change ticks (`.change-tick`, `.change-tick.suspect`, with their `<title>`)
as children so they keep their meaning. Change-tick colours: suspect brass, other
`--edge-ui`. Update the hint: "Brass ticks are changes that could be the cause. Grey
ticks could not. Hover a tick for details."

### 7.3 `ServiceGraph.tsx`
New prop `variant?: 'case' | 'specimen'` (default `case`). Specimen variant: no
`tabIndex`, no `role="button"`, no key handler, `aria-hidden` on the root svg (the
caption is the text), node names still drawn.

- **Nodes:** rect radius 2, fill `--raised`, stroke `--hair`. `ok`: stroke
  `rgba(123,200,182,.55)`; `warn`: stroke brass, fill `#221C10`; `bad`: fill
  `--oxide-bg`, stroke oxide 1.8 px, rate text `--oxide-ink`; `unknown`: dashed stroke
  `--edge-ui`. Selected: 2.5 px bone stroke. Name mono 600 12 px bone; rate mono 11 px.
- **ROOT tag:** keep (`rect.root-tag`, `text.root-tag-text` "ROOT"), oxide fill,
  `--ink-red` text, font must render (a sketch lost it: give the text an explicit
  `font-family: var(--font-mono)` and `font-weight: 600`).
- **Root glow:** for a root candidate that is `bad` at this bucket, a rect 6 px larger
  than the node, oxide, `filter: blur` via an SVG `feGaussianBlur stdDeviation 8`,
  opacity .45, pulsing opacity .45 ↔ .2 over 1.6 s (reduced motion: fixed .35).
- **Edges:** keep the cubic path and arrow marker. Class `edge` + `bad` when the
  callee is `bad` at this bucket. Stroke `--hair` (1.4 px) / oxide (1.8 px). Flow:
  `stroke-dasharray: 3 7; animation: flow 1.4s linear infinite` (`stroke-dashoffset`
  0 → −20). Bad edges: `3.2s steps(6)` so they stutter. Arrow heads match the edge
  colour (two markers: `arrow`, `arrow-bad`). Reduced motion: no animation, dashes
  stay for bad edges only, healthy edges solid.
- **Change sutures:** for each change in `bundle.changes` with
  `at_unix_secs <= bucket + 10`, for each of its `services` present in the layout:
  a brass diamond (8 px, rotated square) 18 px above the node's top-right corner, a
  dotted brass line (`stroke-dasharray: 2 4`) to the node's top edge, and the change id
  in mono 10 brass next to the diamond, with `<title>` = `id · HH:MM:SS · description`.
  If two changes hit the same node, offset each next diamond 14 px to the left. A
  change that `reverts` another is drawn in `--edge-ui` (it undid the fault).
- **Fit:** the viewBox must include the suture labels: add 28 px top padding when any
  change is drawn. In the specimen, scale with `preserveAspectRatio="xMidYMid meet"`;
  a sketch cut off the right column, which the real `layout()` avoids because it
  computes `width` from the deepest column.

---

## 8. Motion catalogue
All motion is wrapped in `@media (prefers-reduced-motion: no-preference)` or switched
off by `usePlayback`'s `still`. Nothing flashes more than 3 times per second.

| What | Duration / easing | Reduced motion |
|---|---|---|
| Specimen replay | 350 ms per bucket, 2 s end pause | Still frame at onset + 3 |
| Scanner sweep | 6 s ease-in-out loop | Not drawn |
| Edge flow | 1.4 s linear; bad 3.2 s steps(6) | None |
| Root glow pulse | 1.6 s ease-in-out | Fixed opacity |
| Engine scan bar | 1.2 s linear | Static |
| Engine-ready spark | 600 ms once | None |
| Logo spark (exists) | 6 s, 3% of the cycle | None (exists) |
| Stamp-in | 180 ms, 40 ms stagger, first time only | None |
| Re-check sweep | 500 ms once per re-check | None |

---

## 9. Performance and accessibility budget
- JS: today 78.7 KB gzipped (`index-*.js`, measured). Budget +15 KB. CSS today 3.6 KB
  gzipped; budget +8 KB. Fonts: at most 120 KB of woff2 in total. Measured from the
  5.3.0 packages: the five files are 99.6 KB (Barlow Condensed 700 22.4, Plex Sans 400
  22.6, Plex Sans 600 24.3, Plex Mono 400 14.7, Plex Mono 600 15.6).
- No layout shift when fonts arrive: `font-display: swap` (Fontsource default) and
  fallbacks of similar width (`Arial Narrow` for the display face).
- Keyboard: every control reachable, visible 2 px brass focus ring, skip link kept
  (restyle: brass background, ink text).
- Colour never alone: verdicts keep symbol + word; health keeps the percentage text;
  bad edges are also dashed/stuttering; the ROOT tag is text.
- Screen readers: decorative layers (`body::before/after`, stage, sweep, glows) are
  CSS or `aria-hidden`.

---

## 10. Browser-check contract (`scripts/browser-check.mjs`)

### 10.1 Must keep working (the check reads these)
- Text `engine ready` somewhere in `document.body.innerText`; element `.engine`.
- Button labels (exact `innerText`): `Right checks, wrong sentences`,
  `Postmortem with false claims`, `Postmortem with true claims`, `Open bundle only`,
  `Copy as Markdown`, `Written by Kiro through MCP (10 claims)`,
  `Draft written from memory (before checking)`, `The same draft, corrected by Kiro`,
  `Open the real incident`, `Watch a wrong claim get caught`. Link text `Download .md`.
- Selectors: `.claim`, `.claim .badge:not(.wording)`, `.tally .pill` (exact texts like
  `5 supported`, `3 contradicted`, `1 unverifiable`), `.wording-mismatch`,
  `.claim.misworded`, `textarea` (the first one on the page is the postmortem JSON),
  `.verdict button.link`, `.verdict`, `.site-group`, `.revert`, `.claim .assertion`,
  `.claim .assertion-type`, `.trace-template input`, `.traces a`, `.export-status`,
  `.hero h2` (contains `Is it true`), `.step` (3), `.parts li` (6), `.sample .tag`
  (first is `REAL RECORDING`, some `SYNTHETIC`), `a.skip`, `.howto summary`.
- Texts: `CAUSE OF FAILURE`, `real-payment-failure.autopsy`, `paymentFailure`.
- No console errors or warnings; no sideways scroll at 390 px on the landing page and on
  a case file.
- Do not add a second `textarea` before the postmortem one, and do not add buttons
  whose `innerText` equals any label above (the check clicks the first or last match).

### 10.2 New checks to add (append; do not edit old expectations)
1. Landing: `.specimen svg .node` count equals the number of services in the real
   bundle; `.specimen .root-tag-text` exists and reads `ROOT`; the caption contains
   `payment`.
2. Vital signs: on the real case file, `.vitals path.beat-bad` exists and the
   `aria-label` of `.vitals` contains `peak`.
3. Reduced motion: `Emulation.setEmulatedMedia` with
   `prefers-reduced-motion: reduce`; reload; record the specimen's playhead x; wait 1 s;
   it must be unchanged; `getAnimations()` on `.edge` elements returns none.
4. Fonts: `document.fonts.check('700 20px "Barlow Condensed"')` is true after
   `document.fonts.ready`; no request to a host other than the preview server
   (`Network.enable`, collect `requestWillBeSent` URLs).
5. Phone 360 px: same no-sideways-scroll rule as 390.
6. Screenshots: `landing.png` at 1440×900 (viewport, not full page) for the README.

---

## 11. Out of scope
WebGL or 3D, sound, a light theme, new routes, any change to the engine, the recorder,
the bundle format or the MCP server, new samples, a component library, icon packages.

## 12. Definition of done
- `npm test`, `npm run build` pass; `node ../scripts/browser-check.mjs` passes with the
  new checks.
- Screenshots at 1440, 768 and 390 looked at by a person (or attached for review).
- `docs/DESIGN.md` updated (palette, fonts, motifs, contrast table, what was rejected
  and why); `README.md` screenshots refreshed from `/tmp/autopsy-check`.
- `.kiro/steering/visual-design.md` exists with Appendix A.
- One commit per task in `tasks.md`.

---

## Appendix A — `.kiro/steering/visual-design.md` (create verbatim in task 1)

```markdown
---
inclusion: fileMatch
fileMatchPattern: "web/**"
---
# Visual design rules for the viewer

Full direction: `.kiro/specs/14-forensic-viewer/design.md`. Short form:

- Identity: a coroner's console in a Frankenstein laboratory. 65% precise instrument,
  25% laboratory atmosphere, 10% horror. The theme never hides the evidence.
- Colours only through the tokens in `:root` of `web/src/styles.css`. Red (oxide) is a
  state colour, never decoration. Red text uses `--oxide-ink`.
- Fonts: Barlow Condensed for the hero headline, the wordmark and panel titles; IBM Plex
  Mono for every number, time, id and label; IBM Plex Sans for the rest. Self-hosted.
- Every drawn shape in the specimen, the map and the vital signs comes from the bundle
  or the report. No hand-typed numbers, no fake progress.
- Themed words sit beside the literal ones. Buttons say what they do.
- Radius 2 px (999 px for pills). No gradients on panels, no glass, no glowing text, at
  most two glows per screen, no emoji, no clip-art, no glitch on real text.
- Motion only in: specimen replay, scanner sweep, edge flow, root glow, stamps,
  re-check sweep, engine spark. All of it off under `prefers-reduced-motion: reduce`.
- Never `text-transform` text that `scripts/browser-check.mjs` reads with `innerText`.
- Contrast: text 4.5:1, controls and focus 3:1; write new numbers in `docs/DESIGN.md`.
- Check it for real: build, `vite preview`, `node scripts/browser-check.mjs`, look at
  the screenshots.
```
