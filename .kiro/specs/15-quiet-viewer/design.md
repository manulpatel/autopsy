# Design: 15 — A quiet viewer

The rules, the layout and the measured contrast are in `docs/DESIGN.md`; the short form
for Kiro is `.kiro/steering/visual-design.md`. This file records the decisions.

| Decision | Alternatives considered | Why this one |
|---|---|---|
| Warm black and bone; blood red as brand and failure; ember orange for changes and links; violet for unverifiable | Neutral graphite with one blue accent (first pass of this spec); the old oxide/brass palette | The first pass was calm but had no identity for a Halloween entry. Red is both brand and failure on purpose: on this page red is either the logo or something broken. Orange is the Halloween colour and keeps "a change" distinct from "a failure". Violet is Kiro's colour and separates "unverifiable" from "failing" |
| "What happened" flow from the report (`chain.ts`) | A longer text summary | A reader sees change, first failure, spread and recovery in one glance, and each box links to the service on the map |
| Remove the trace-link template | Keep it with a blank default | Its default pointed at `localhost:8080` and looked broken to every visitor; example ids are shown as text |
| Claims first in the case view | Map first (the old order) | The question the landing page asks is "is it true?"; the answer is the claims |
| Supported claims collapsed to one line | Show every check and every engine sentence (old) | Ten supported claims were 1,200 px of repetition; the problem rows still show everything |
| Postmortem switch inside the case | One button per postmortem on the landing page (old: 16 buttons) | One decision at a time; the variants are explained where they are used |
| Bars on a fixed 0 to 100% scale | The heartbeat line (old); bars scaled to the peak | The heartbeat drew blips for 0%; a peak-scaled chart makes a 2% wobble look like an outage |
| `readable()` for engine text only | Rewrite AI sentences too | The wording check compares the sentence as written; changing it on screen would hide what was checked |
| Independent design review from screenshots | Judge by eye only | A clean-context review found the misworded rows still showed only a green badge, which hid the point of that demo |

## Files
- `web/src/styles.css` rewritten. `web/src/chart.ts` (+ tests) replaces `vitals.ts`.
- `components/ErrorChart.tsx` replaces `VitalSigns.tsx`; `HowToRead.tsx` removed.
- New: `chain.ts` (+ tests), `components/FailureChain.tsx`, `components/HowItWorks.tsx`. Removed: `traceLinks.ts` and its tests.
- `App.tsx`, `Landing.tsx`, `Claims.tsx`, `Suspects.tsx`, `Evidence.tsx`, `Timeline.tsx`,
  `Specimen.tsx`, `ServiceGraph.tsx` simplified. `graph.ts` gains `readable()`.
- `web/public/samples/index.json`: shorter postmortem labels.
- `scripts/browser-check.mjs`: same checks, new selectors; opens cases through `openCase`.
