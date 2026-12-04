---
inclusion: fileMatch
fileMatchPattern: "web/**"
---
# Visual design rules for the viewer

Full rules and the reasons: `docs/DESIGN.md`. Short form:

- World: a spectrum analyser left running under a streetlight on a foggy night (Kiroween). Horror lives in the
  atmosphere, motion, icon and imagery; labels and answers stay literal. Professional first.
- Desktop first (content up to 1360 px); phones must work without sideways scrolling.
- One primary (filled) button per screen. Everything else is outlined or a text link.
- Each panel: a title and at most one line of help. Details open on click.
- Accent and status colours only through the tokens in `:root` of `web/src/styles.css`; new
  neutrals should be tokens too (some near-black shades are still literals, see `docs/DESIGN.md`). Red only for failure
  (spectrogram 30%+, failing nodes, contradicted claims) and the brand. Lantern orange: changes
  and clickable. Violet: unverifiable. Green: supported.
- The spectrogram uses the fixed scale in `web/src/spectrum.ts`; no-data is a dash, not a dark cell.
- Atmosphere comes from the public-domain photographs in `web/src/img` only. Gradients only
  to mask the photos into the page black. No glows, noise, scan lines, pumpkins or dripping type. Gothic type (Pirata One) only for the
  wordmark and "Is it true?".
- Motion: the hero sweep (pausable), one headline surface, the question and streetlight failing
  once at the onset, the logo drawing itself. Hover changes colour and border; arrows nudge 4 px, the logo trace redraws, the scalpel tilts. All off under
  `prefers-reduced-motion`.
- Four typefaces, all bundled: Pirata One (gothic, two uses), Big Shoulders Display, IBM Plex Sans, IBM Plex Mono.
- Every drawn shape comes from the bundle or the report. Charts use a fixed 0 to 100% scale.
- Engine text goes through `readable()`. AI sentences are shown exactly as written.
- Never build a link to a tracing tool or any localhost address.
- Contrast: text 4.5:1, controls and focus 3:1; put new numbers in `docs/DESIGN.md`.
- Check it for real: build, `vite preview`, `node scripts/browser-check.mjs`, and look
  at screenshots at 1440 x 900 and 390 x 844.
