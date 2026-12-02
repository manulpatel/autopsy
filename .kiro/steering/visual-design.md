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
- Colours only through the tokens in `:root` of `web/src/styles.css`. Blood red is the
  brand and means failure; ember orange means a change or something clickable; violet
  means unverifiable; green means supported. One static red glow at the top of the page
  is the only gradient. No grain, grids, theme words or decorative motion.
- Prefer a small computed card or chart to a paragraph. Every card is built from the
  report; drawings that explain an idea carry no numbers.
- Never build a link to a tracing tool or any localhost address.
- Two typefaces: IBM Plex Sans (text) and IBM Plex Mono (ids, numbers, times). Bundled.
- Every drawn shape comes from the bundle or the report. Charts use a fixed 0 to 100%
  scale; nothing is drawn for data that is not there.
- Engine text goes through `readable()` (clock times, real arrows). AI sentences are
  shown exactly as written.
- Do not list technologies on the page. Name Kiro and MCP only where they do the work.
- Contrast: text 4.5:1, controls and focus 3:1; put new numbers in `docs/DESIGN.md`.
- Check it for real: build, `vite preview`, `node scripts/browser-check.mjs`, and look
  at screenshots at 1440 x 900 and 390 x 844.
