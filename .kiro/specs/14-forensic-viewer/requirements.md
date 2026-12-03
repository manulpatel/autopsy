# Requirements: 14 — The forensic viewer (themed look, second pass)

> Superseded by spec 16 (the Kiroween viewer). Kept as a record of what was built and why.

> **Superseded on 2026-12-03 by spec 15 (`../15-quiet-viewer/`).** The look described here was built, then replaced: it read as a template and hid the answer. Kept as a record of what was tried.

## Introduction
The viewer (`web/`) already works and already has a first themed pass (landing page, legend, verdict symbols, coffin-and-bolt logo, phone layout).
It reads as a tidy dark developer page. This spec gives it a distinct identity, a
forensic instrument in a Frankenstein laboratory, and one signature first screen: the
real recorded incident replayed as a "specimen", with a heartbeat line drawn from the
real error rate.

Read `design.md` before writing code. It holds the full art direction, the tokens, the
component specs, the browser-check contract and the anti-slop rules. `tasks.md` is
the order of work.

Glossary:
- **Bucket**: 10 seconds of aggregated numbers in the bundle (`bundle.series`).
- **Onset**: the time the engine says the incident started (`report.incident_onset`).
- **Specimen**: the real incident drawn on the landing page (service map plus heartbeat).
- **Vital signs**: an ECG-style line whose spike height comes from a service's real
  error rate, one beat per bucket.

## THEME — identity
1. The viewer SHALL use the design tokens of `design.md` §3 (colours, fonts, spacing,
   surfaces) through CSS custom properties. No colour literal outside `:root`, except
   inside SVG data URIs.
2. Every text colour SHALL reach 4.5:1 on the surface it sits on; interactive borders
   and the focus ring SHALL reach 3:1. The measured numbers SHALL be written in
   `docs/DESIGN.md`.
3. Fonts SHALL be self-hosted (bundled by Vite from npm packages). The built site SHALL
   make no request to a third-party host.
4. Themed words SHALL sit beside the literal label, never replace it (`design.md` §6).
5. The page SHALL NOT use any item on the banned list (`design.md` §2.3).

## HERO — the specimen on the landing page
1. After the engine starts, the landing page SHALL load `real-payment-failure.autopsy`
   through the engine (`inspect`, `analyze`) and draw it: the service map of the real
   bundle and the vital signs of the first root candidate (or the first fault site).
2. Every shape in the specimen SHALL come from the bundle or the report: node colours
   from `errorRateAt` and `healthOf`, the ROOT tag from `is_root_candidate`, the onset
   line from `incident_onset`, change markers from `bundle.changes`. Nothing is drawn
   from hand-typed numbers.
3. The specimen SHALL replay the incident in a loop (one bucket per 350 ms, a 2 s pause
   at the end). It SHALL pause while the pointer is over it, while it is off-screen and
   while the tab is hidden.
4. With `prefers-reduced-motion: reduce`, the specimen SHALL show one still frame: the
   bucket three after the onset (the same bucket a case file opens on).
5. A click on the specimen SHALL open the real incident with Kiro's postmortem (the same
   action as the primary button). The primary button stays the keyboard and screen
   reader path; the specimen drawing is `aria-hidden` and has a text summary next to it.
6. If the bundle cannot be loaded or analysed, the hero SHALL show the copy and buttons
   without the specimen, and no error banner.
7. The facts strip under the buttons SHALL be computed from the loaded data (service
   count, change count). No hand-typed counters.

## VITAL — the heartbeat line
1. One component SHALL draw vital signs for one service: one beat per bucket, spike
   height proportional to the bucket's error rate (a floor height for 0%), a flat dashed
   segment and the word "no data" for buckets without requests.
2. Beats in buckets whose health is `bad` SHALL be oxide red and ragged; the raggedness
   SHALL be computed from the bucket index (no `Math.random`), so two renders are
   identical.
3. It SHALL draw the onset line with the literal word "onset" and the themed label
   "time of death", the playhead at the selected bucket, and the peak error rate as a
   number.
4. It SHALL carry a text alternative: service, normal rate, peak rate and its time,
   computed from the data.
5. The case view's time machine SHALL use it in place of the plain error-rate line,
   keeping the change ticks, the slider and the hint text.

## MAP — the service map
1. Edges SHALL animate a slow flow (dash offset) toward the callee; edges into a `bad`
   callee SHALL be oxide red and stutter. Under reduced motion, no edge moves.
2. A root candidate that is `bad` in the shown bucket SHALL have a soft oxide glow and
   keep the literal ROOT tag (text visible, 4.5:1).
3. A change SHALL appear as a brass diamond with a dotted suture line to each service it
   touches, from its own bucket onward, with its id as a label and a `<title>` holding
   its description.
4. The map SHALL keep its current keyboard behaviour (Tab to a node, Enter or Space
   selects it) and aria labels.

## CASE — the case view
1. The verdict card SHALL show a case header: a toe-tag label with the file name, the
   onset time labelled "onset (time of death)", the confidence pill, and keep the
   literal "CAUSE OF FAILURE" label and the "open another" link.
2. Claim verdicts SHALL look like ink stamps (double border, slight rotation, symbol and
   word). They stamp in once when a result first appears (under 250 ms, not under
   reduced motion). The literal words SUPPORTED, CONTRADICTED, UNVERIFIABLE stay.
3. A claim with a wording mismatch SHALL keep its violet stitched seam.
4. When the claims are re-checked after an edit, a thin scan line SHALL sweep the claim
   list once (reduced motion: none).

## STATES — loading, empty, error
1. While the engine starts, the masthead status SHALL read "starting engine…" with an
   indeterminate scan bar. No fake percentage.
2. Empty states SHALL say what to do next in one sentence and look like an empty
   specimen tray (dashed outline, a short label).
3. Errors SHALL use the oxide alert style with plain words: what failed, what to do. No
   glitch effect, no joke.

## QUALITY — must not regress
1. `scripts/browser-check.mjs` SHALL pass unchanged in its expectations (the contract
   in `design.md` §10). New checks are added, none removed.
2. `npm run build`, `npm test` (Vitest) and the TypeScript strict build SHALL pass.
3. No page SHALL scroll sideways at 390 px or 360 px wide.
4. No new runtime dependency except the three font packages in `design.md` §3.2.
5. Gzipped JavaScript SHALL grow by at most 15 KB; fonts at most 120 KB in total.
6. Nothing flashes more than 3 times a second (WCAG 2.3.1). No sound.
7. The site SHALL work with the network disconnected after the first load.
