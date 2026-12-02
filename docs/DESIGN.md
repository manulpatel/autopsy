# Design of the viewer

The viewer is a tool for engineers reading an incident, most of them on a laptop. It
should look like a calm instrument, not a poster. The rules below are what the code
follows; `.kiro/steering/visual-design.md` is the same list in short form, for Kiro.

## What a first-time visitor sees
1. **Landing page.** One question ("An AI wrote your postmortem. Is it true?"), one
   sentence that says what Autopsy does, one primary button (the real recording with the
   postmortem Kiro wrote) and one secondary button (a draft with wrong claims). On the
   right, the real recording replayed from the file: service map and error rate.
   Below: three steps (Record, Write, Check) and the list of cases, one **Open** each.
2. **Case view.** The engine's answer as a title ("payment broke at 17:10:30 UTC") with
   the cause on the line under it. Then the claims, because checking them is the point;
   suspects and notes beside them. Below: the service map with the timeline, and the
   numbers for the selected service beside it.

## Rules
| Rule | How |
|---|---|
| One primary action per screen | One filled button on the landing page. Everything else is outlined or a text link |
| Progressive disclosure | Each panel has a title and at most one line of help. A supported claim shows its sentence only; its structured check and the engine's reasoning open on click. Contradicted, unverifiable and misworded claims show the reasoning at once, because that is where the problem is. Traces, the postmortem JSON and the "not suspects" list are collapsed |
| Use the width | Desktop first: content up to 1360 px, two columns (main panel and a 400 px side column). Below 1100 px the columns stack; below 560 px the map scrolls sideways inside its own box |
| Colour means something | Warm black and bone for the page. **Blood red** is the brand (the logo spark, the hairline across the top, the question "Is it true?", the step numbers) and also means failure, so a red thing on this page is either the brand or something broken. **Ember orange** marks changes and anything you can click. **Violet** means unverifiable or a wording mismatch (and the AI in the drawings). **Green** means supported. Amber is kept for a service that is slightly worse. No gradients except one static red glow at the top right, no grain, no animation except the replay |
| Two typefaces | IBM Plex Sans for text, IBM Plex Mono for ids, numbers and times. Both bundled with the site |
| Cards and drawings | Each is computed from the report or explains an idea without numbers. "What happened" is a four-step flow (change, broke first, spread to, undone) from `chain.ts`; the claims have a verdict bar; each suspect has a score bar; "How it works" has one small drawing per step. Nothing shows a number the data does not hold |
| Honest charts | The error-rate chart draws one bar per 10-second bucket on a fixed 0 to 100% scale. A 0% bucket draws nothing, a bucket without requests is a thin grey mark, nothing is invented to look alive |
| Readable engine text | Engine and bundle text shows clock times next to unix seconds and real arrows (`→`). The AI's own sentences are shown exactly as written, because that is what the wording check compares |
| Hide zero | The claim tally shows only non-zero counts ("10 claims · 10 supported") |
| Plain words | No theme vocabulary in the interface. The product name and the logo carry the identity |
| No localhost links | The viewer never builds a link to a tracing tool (an earlier template defaulted to `localhost:8080` and looked broken). Example trace ids are shown as plain text to copy |
| No technology list | The page names Kiro and MCP once, where they do the work (step 2). The stack is in the README |
| Motion | Only the landing-page replay (one bucket every 350 ms, pauses on hover, off-screen and in a hidden tab). Under `prefers-reduced-motion` it shows one still frame |

## Contrast (WCAG 2.2, from relative luminance)
Text needs 4.5:1, controls and the focus ring 3:1.

| Pair | Ratio |
|---|---|
| bone `#ece6dc` on surface `#161313` | 14.9 |
| secondary text `#b4aba0` on surface | 8.2 |
| tertiary text `#948a80` on surface / on a node `#1c1818` | 5.5 / 5.2 |
| ember `#f2975a` on surface | 8.2 |
| red text `#f2766c` on surface / on its tint `#2a1313` | 6.7 / 6.3 |
| violet `#bba6ea` on its tint `#211a31` | 7.8 |
| green `#78c79d` on its tint `#12231a` | 8.2 |
| amber `#dcb64e` on its tint `#2a2411` | 8.0 |
| white on `#c93c37` (step numbers, ROOT tag) | 5.0 |
| primary button `#0e0c0c` on bone | 15.7 |
| blood `#d6453d` for shapes on surface | 4.2 (shapes only, never text) |

Computed with the WCAG relative-luminance formula from the hex values in `web/src/styles.css`.

## What was tried and dropped (spec 14, the first themed look)
A "coroner's console" theme: condensed display type, a drafting grid with grain and a
vignette, corner brackets, ink-stamp verdicts, a heartbeat line, theme words beside the
literal ones ("time of death", "toe tag", "exhibit"), a strip listing six technologies.
It looked like a template, hid the answer under labels and pushed the content into one
narrow column. The heartbeat also drew small spikes for 0% buckets, which is not data.
