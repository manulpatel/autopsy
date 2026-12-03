# Requirements: 15 — A quiet viewer

> Superseded by spec 16 (the Kiroween viewer). Kept as a record of what was built and why.

## Introduction
The themed viewer of spec 14 was reviewed on the live site at 1440 px. Findings:
too much text at once (an explainer paragraph and a themed label on every panel, a
legend block, a technology strip), content in one narrow column with empty margins,
four accent colours, a condensed display face, theme words in place of plain ones, and
16 buttons in the case list. A first-time visitor had no single path. The heartbeat
chart also drew spikes for 0% buckets, which is not data.

This spec replaces the look. Engine behaviour, the bundle format and the claim checks
do not change.

## Requirements
1. The landing page SHALL show one question, one sentence, one primary button (the real
   recording with Kiro's postmortem) and one secondary button (the from-memory draft),
   next to the real recording replayed from the file.
2. The case list SHALL have one Open button per case. The choice of postmortem SHALL be
   made inside the case, with a switch.
3. The case view SHALL put the engine's answer first (title plus one cause line), then the
   claims, then the map. At 1440 px it SHALL use two columns.
4. Each panel SHALL have a title and at most one line of help.
5. A supported claim with matching wording SHALL show only its sentence until clicked. A
   contradicted, unverifiable or misworded claim SHALL show its reasoning at once, and a
   misworded claim SHALL carry a Wording badge next to its verdict.
6. The tally SHALL show only non-zero counts; the four counts SHALL stay available to tools.
7. Engine and bundle text SHALL show clock times next to unix seconds and real arrows. AI
   sentences SHALL be shown exactly as written.
8. The error-rate chart SHALL draw one bar per bucket on a fixed 0 to 100% scale and draw
   nothing for a 0% bucket.
9. Colour SHALL carry meaning only: one accent for interaction, red, amber and green for
   states. Two typefaces (IBM Plex Sans, IBM Plex Mono), bundled.
10. The page SHALL NOT list technologies; Kiro and MCP are named once, where they do the work.
11. The case view SHALL start with a "what happened" flow computed from the report: the
    top suspect change, the service that broke first, the broken services that call it,
    and the recovery when the change was undone. The claims SHALL have a verdict bar, the
    suspects a score bar, and each "how it works" step a small drawing.
12. Blood red SHALL be the brand colour and mean failure; ember orange SHALL mark changes
    and clickable things; violet SHALL mean unverifiable. Text colours SHALL keep 4.5:1.
13. The viewer SHALL NOT link to a tracing tool or to any localhost address.
14. Every existing browser check SHALL keep passing in substance (verdict counts, wording
    mismatches, Markdown export, trace links, reduced motion, no foreign requests, no
    sideways scroll at 390 and 360 px), updated to the new structure.
