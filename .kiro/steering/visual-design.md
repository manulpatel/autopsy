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
