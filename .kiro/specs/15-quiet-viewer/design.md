# Design: 15 — A quiet viewer

The rules, the layout and the measured contrast are in `docs/DESIGN.md`; the short form
for Kiro is `.kiro/steering/visual-design.md`. This file records the decisions.

| Decision | Alternatives considered | Why this one |
|---|---|---|
| Neutral graphite, one blue accent, three state colours | Keep the bone/oxide/brass/violet palette; a light theme | Fewest colours that still carry every state; a light theme would mean redoing every chart colour for no gain in clarity |
| Claims first in the case view | Map first (the old order) | The question the landing page asks is "is it true?"; the answer is the claims |
| Supported claims collapsed to one line | Show every check and every engine sentence (old) | Ten supported claims were 1,200 px of repetition; the problem rows still show everything |
| Postmortem switch inside the case | One button per postmortem on the landing page (old: 16 buttons) | One decision at a time; the variants are explained where they are used |
| Bars on a fixed 0 to 100% scale | The heartbeat line (old); bars scaled to the peak | The heartbeat drew blips for 0%; a peak-scaled chart makes a 2% wobble look like an outage |
| `readable()` for engine text only | Rewrite AI sentences too | The wording check compares the sentence as written; changing it on screen would hide what was checked |
| Independent design review from screenshots | Judge by eye only | A clean-context review found the misworded rows still showed only a green badge, which hid the point of that demo |

## Files
- `web/src/styles.css` rewritten. `web/src/chart.ts` (+ tests) replaces `vitals.ts`.
- `components/ErrorChart.tsx` replaces `VitalSigns.tsx`; `HowToRead.tsx` removed.
- `App.tsx`, `Landing.tsx`, `Claims.tsx`, `Suspects.tsx`, `Evidence.tsx`, `Timeline.tsx`,
  `Specimen.tsx`, `ServiceGraph.tsx` simplified. `graph.ts` gains `readable()`.
- `web/public/samples/index.json`: shorter postmortem labels.
- `scripts/browser-check.mjs`: same checks, new selectors; opens cases through `openCase`.
