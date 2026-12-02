# Design: a Halloween lab that never hides the evidence

Autopsy's look is a Frankenstein theme (different technologies stitched into one application). The look follows the story of the product, and the
rule is simple: the theme changes the vocabulary and the mood, never the information.
Every themed word sits next to the literal one.

## The story the page tells
- **The creature** is the AI agent that writes the postmortem. **The coroner** is the
  deterministic Rust engine, running in your browser, that checks every claim.
- **Stitched from six parts** (OpenTelemetry, Rust, WebAssembly, React, MCP, Kiro) is
  the Frankenstein category made visible on the first screen, each part with its job.
- The wrong-claim demo ("Watch a wrong claim get caught") is the moment a judge should
  see in the first minute, so it is one click from the landing page.

## Accessibility rules and what was done
Sources are linked so the choices can be checked.
| Finding | Source | What we did |
|---|---|---|
| Normal text needs 4.5:1 contrast and UI parts 3:1; a dark mode does not pass by itself | [WCAG 2.2 contrast guide](https://www.web2generators.com/blog/design-an-accessible-color-system-contrast-states-dark-mode-and-css-tokens/), [dark mode pitfalls](https://tools.miku.ac/blog/dark-mode-contrast-pitfalls) | Measured every text colour on the panel colour: muted 5.9:1, orange 8.4:1, violet 6.8:1, green 11.3:1, red 6.9:1. The dashed "stitch" lines are decoration only |
| Focus must be visible with a 2 px outline and good contrast | [Focus guidance](https://lobehub.com/skills/kreek-agent-booster-pack-accessibility) | 2 px pumpkin-orange focus ring on every control, plus a skip link |
| Do not rely on colour alone | WCAG 1.4.1 | Verdict badges carry a symbol and a word (supported, contradicted, unverifiable, wording) |

## Choices
- **Palette:** near-black ground, laboratory green for "alive and checked", pumpkin
  orange for focus, hover and the spark, violet for the wording check and the
  "creature writes, coroner checks" line, red only for errors.
- **Motifs:** a coffin with a lightning bolt as logo and favicon, stitched (dashed)
  seams inside every card, a neck bolt on the verdict card, a faint green fog at the top
  of the page. The logo spark flickers only when the reader has not asked for reduced
  motion.
- **Words:** literal labels stay (CAUSE OF FAILURE, SUPPORTED, CONTRADICTED, UNVERIFIABLE,
  wording mismatch). Themed lines are added beside them, never instead of them.
- **Orientation:** a short "How to read this page" legend, open the first time and
  remembered as closed. Hover text on each verdict explains what it means.
- **Honesty:** the real recording is shown as the engine answers it, false sites
  included, with a tag that says REAL RECORDING or SYNTHETIC.
- **Phones:** one column, buttons full width, the service map scrolls sideways inside
  its own box. The browser check fails the build if the page scrolls sideways at 390 px.

## Not done
- No sound, no heavy animation, no jump scares: they cost accessibility and add nothing
  to checking a claim.
- No light theme.
