---
inclusion: fileMatch
fileMatchPattern: "web/**"
---
# Visual design rules for the viewer

Full rules and the reasons: `docs/DESIGN.md`. Short form:

- A calm tool for engineers on a laptop. Desktop first (content up to 1360 px, two
  columns); phones must still work without sideways scrolling.
- One primary (filled) button per screen. Everything else is outlined or a text link.
- Each panel: a title and at most one line of help. Details open on click. Never add an
  explainer paragraph, a legend block or a second sub-heading.
- Colours only through the tokens in `:root` of `web/src/styles.css`. Blue accent for
  interaction only. Red, amber and green only for states. No gradients, glow, grain,
  grids, theme words or decorative motion.
- Two typefaces: IBM Plex Sans (text) and IBM Plex Mono (ids, numbers, times). Bundled.
- Every drawn shape comes from the bundle or the report. Charts use a fixed 0 to 100%
  scale; nothing is drawn for data that is not there.
- Engine text goes through `readable()` (clock times, real arrows). AI sentences are
  shown exactly as written.
- Do not list technologies on the page. Name Kiro and MCP only where they do the work.
- Contrast: text 4.5:1, controls and focus 3:1; put new numbers in `docs/DESIGN.md`.
- Check it for real: build, `vite preview`, `node scripts/browser-check.mjs`, and look
  at screenshots at 1440 x 900 and 390 x 844.
