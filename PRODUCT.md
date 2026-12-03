# Product

Autopsy: a flight recorder for microservice incidents. Turn an incident into a file you can hand to anyone, and the file explains itself.

## Platform

web

## Stack

Static Vite + React 19 + TypeScript SPA in `web/`, plain CSS, hand-written SVG. The Rust engine runs in the browser as WebAssembly. No server, works offline after load.

## Users

Backend and SRE engineers reading or writing a postmortem on a laptop, and anyone who needs one incident's evidence without production access. For the Kiroween entry: judges and visitors seeing it for the first time.

## Product Purpose

Records OpenTelemetry traces and change events, attributes the incident to a change with deterministic evidence, exports a small `.autopsy` bundle, and replays it in the browser. An AI agent (Kiro via MCP) writes the postmortem as structured claims; the engine checks each claim against the bundle: supported, contradicted or unverifiable.

## Positioning

AI incident postmortems where every claim is checked against the evidence. Not a monitoring dashboard. The ranking is deterministic; AI text is never trusted without a check. Attribution is a ranked hypothesis, not proof.

## Operating Context

Read after an incident, often days later, by someone who was not there. Dark rooms and late nights are common. The landing page must persuade in seconds; the case view must be scanned quickly and trusted.

## Capabilities and Constraints

- Every number, bar and shape comes from the bundle or the report. Charts use a fixed 0-100% scale; nothing is drawn for data that is not there.
- AI sentences are shown exactly as written. Engine text goes through `readable()`.
- No links to tracing tools or localhost. Content Security Policy: self only (fonts and images must be bundled).
- Desktop first (1360 px, two columns); phones work without sideways scrolling.

## Brand Commitments

Name "Autopsy". Kiroween (Halloween) entry: a horror atmosphere is wanted, but the product must still read as a professional tool, "not completely formal but somewhat". Answers stay literal ("payment broke at 17:10:30 UTC"); the mood lives in visuals, motion, icon and imagery, not in theme words on labels.

## Evidence on Hand

Real recording of the OpenTelemetry Demo payment failure, synthetic cases, Kiro-written and deliberately wrong postmortems (`web/public/samples`).

## Product Principles

1. The answer and the evidence come first.
2. Checked, not trusted: show what the engine verified and what it could not.
3. Honest drawings: nothing invented to look alive.

## Accessibility & Inclusion

WCAG 2.2 AA contrast (text 4.5:1, controls 3:1). Meaning never by colour alone. `prefers-reduced-motion` gets still frames. Keyboard reachable everywhere.
