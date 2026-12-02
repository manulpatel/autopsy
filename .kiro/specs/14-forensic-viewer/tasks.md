# Tasks: 14 — The forensic viewer

> **Superseded on 2026-12-03 by spec 15 (`../15-quiet-viewer/`).** The look described here was built, then replaced: it read as a template and hid the answer. Kept as a record of what was tried.

Read `design.md` §0, §1 and §10 before task 1. Each task ends with, from `web/`:
`npm test`, `npm run build`, `npx vite preview --port 4173` in the background, then
`node ../scripts/browser-check.mjs`, a look at the screenshots in `/tmp/autopsy-check`,
and one local commit (no company names in the message). Do not touch running
recorder processes, Docker, `/tmp/autopsy/` or `opentelemetry-demo/`.

Order is by value: if time runs out, tasks 1–4 alone give the new look and the hero.

- [x] 1. Foundation
  - Create `.kiro/steering/visual-design.md` from design Appendix A.
  - Install the three font packages (design §3.2), import the five files in
    `main.tsx`, confirm the file names exist and the woff2 total stays under 120 KB.
  - Replace `:root` in `styles.css` with the tokens of §3.1; map every old colour use
    (`--green`, `--pumpkin`, `--red`, `--amber`, `--blue`, `--violet`, `--stitch`, hex
    literals) to the new tokens. Background, grid, grain, vignette (§3.4 items 1–3).
  - Panels with corner brackets, buttons, pills, tags, focus ring, skip link (§3.4).
  - `index.html`: `theme-color` `#080A0D`, favicon recoloured (bone coffin, brass bolt).
  - Done when: the browser check passes unchanged, and no hex colour is left outside
    `:root` (`grep -nE '#[0-9a-fA-F]{3,6}' web/src/styles.css` shows only `:root`
    lines and data URIs).

- [x] 2. Masthead and states
  - Masthead layout, wordmark, case-file centre label, status with scan bar and
    one-time spark (§5.1). Error, empty and loading states (§5.12).
  - Done when: `engine ready` still appears; reduced motion shows no animation on the
    scan bar (check in DevTools rendering panel or with the new check in task 8).

- [x] 3. Vital signs
  - `vitals.ts` with `beats`, `beatPath`, `summary` and Vitest tests: amp floor for 0%,
    amp 1 at the peak, `rate === null` gives a flat beat, jitter identical across two
    calls, jitter 0 for non-bad beats, summary text for the real sample's `payment`
    series (normal 0.0%, peak, onset).
  - `VitalSigns.tsx` (§7.2); `Timeline.tsx` uses it, keeping ticks, slider and hint.
  - Done when: tests pass; the case view shows a teal heartbeat turning ragged red at
    the onset for `payment` on the real sample.

- [x] 4. Service map
  - Flow edges, bad edges, two arrow markers, root glow, change sutures, node styles,
    ROOT text font, `variant` prop (§7.3).
  - Done when: on the real sample at the opening bucket, `checkout` and `payment` are
    red, the edge `checkout -> payment` stutters, `chg-1` hangs over `payment`; keyboard
    selection still works (Tab, Enter).

- [x] 5. Hero specimen
  - `usePlayback.ts` with the pause rules (§7.1). `Specimen.tsx`. Specimen data loaded
    in `App.tsx` (§7.1 "Data loading"). Hero layout, eyebrow, headline, facts strip,
    caption (§5.2). Stage label, scanner sweep, loading and failure states.
  - Done when: the landing page replays the real incident in a loop; hovering pauses it;
    clicking it opens the real incident with Kiro's postmortem; with the sample file
    renamed away (local test only, restore it) the hero still shows copy and buttons
    with no error.

- [x] 6. Landing sections
  - Procedure steps (§5.3), stitched six-parts strip (§5.4), case-file drawers (§5.5).
  - Done when: 3 `.step`, 6 `.parts li`, tags unchanged; no sideways scroll at 360 px.

- [x] 7. Case view
  - Case header with toe tag and onset row, neck bolt removed (§5.6). Exhibit labels,
    suspects, evidence, legend, notes, footer (§5.7–5.11). Claims stamps, stamp-in,
    wording seam, re-check sweep, textarea (§5.10).
  - Done when: every old expectation passes; editing one number in the JSON shows the
    sweep once and the stamps do not re-animate.

- [x] 8. Checks and docs
  - Add the new browser checks of design §10.2 (append only).
  - Update `docs/DESIGN.md`: new palette with the measured contrast table, fonts,
    motif table, motion table, what was rejected (3D hero, shaders, sound, component
    kits) and why. No company names.
  - Refresh `docs/img/landing.png` and `docs/img/kiro-corrected.png` from the check's
    screenshots; README image references stay valid.
  - Done when: the full check passes, including reduced motion, fonts, no third-party
    requests and 360 px.
