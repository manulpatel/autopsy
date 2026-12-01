# Requirements: 11 — Markdown export of an incident

## Introduction

Teams paste postmortems into their docs and tickets. Today Autopsy shows its
evidence in the viewer and in the terminal, but there is no text a reader can
paste. This spec adds one pure function in `autopsy-core` that turns the
analysis report, the bundle and an optional postmortem into Markdown. The
command line (`analyze --markdown`) and the viewer ("Copy as Markdown",
"Download .md") call the same function, so they print the same bytes.

The Markdown must keep Autopsy's honesty: the ranking is a hypothesis with
evidence, not proof; AI-written sentences appear next to their verdicts and
are never presented as facts.

## Glossary

- **Untrusted text**: any string that comes from the bundle or the postmortem
  (service names, change ids, descriptions, claim sentences, the title, and
  engine messages that quote them). A hostile bundle chooses all of it.
- **Markdown injection**: untrusted text that changes the structure of the
  document instead of being shown as text: a `|` that splits a table cell, a
  newline followed by `# ` that starts a heading, `[x](https://...)` that makes
  a link, `<img src=...>` that becomes HTML.
- **Escaping**: rewriting a character so a Markdown renderer shows it as
  itself (`|` becomes `\|`, `<` becomes `&lt;`).
- **Unescaped character**: a character that is not preceded by an odd number
  of backslashes.

## Requirements

### R1 — One pure function in core
1. `autopsy_core::markdown` SHALL be a new module, re-exported from `lib.rs`.
2. It SHALL provide `to_markdown(report, bundle, postmortem) -> String`, where
   `postmortem` is optional. When a postmortem is given, the function SHALL
   check it with `check_postmortem` itself, so the verdicts in the text always
   belong to the report in the text.
3. The function SHALL be pure: no clock, no locale, no file or network access.
   The same inputs SHALL give the same bytes, natively and as WebAssembly.
4. Times SHALL be printed in UTC as `YYYY-MM-DD HH:MM:SS UTC`, computed from
   unix seconds with integer maths.

### R2 — Sections, in this order
1. **Title** and the recording window.
2. **Summary**: incident onset (or "no incident detected"), how "normal" was
   measured, every fault site with its onset, signal, top suspect, score,
   lead time and revert evidence, and how the score is computed. Changes the
   reader excluded SHALL be named, with the sentence that excluding re-ranks
   and does not simulate.
3. **Impact**: one table row per affected (anomalous) service, with its role
   (fault site or affected), error rate and p50/p95 latency before → after,
   all taken from the report. Healthy and unjudged services are listed by name.
4. **Timeline**: onsets, changes, steps and reverts, sorted by time, then id,
   then kind. Each change says what the ranking did with it.
5. **Claims**: when a postmortem is present, every sentence, its structured
   check, its verdict, the engine's detail and the wording status, with a
   tally and a fixed line saying the AI text is checked, not trusted. Without
   a postmortem, one line saying there are no claims.
6. **Evidence**: example failed trace ids per service.
7. **Limits**: fixed text (the ranking is a hypothesis; "exclude" re-ranks and
   is not a counterfactual; traces only, so metric-only faults are seen
   weakly; AI sentences are not evidence), then the report's own notes.

### R3 — Untrusted text is escaped
1. Every untrusted string SHALL go through one escaping function before it is
   written. It SHALL neutralise at least: `|`, `` ` ``, `<`, `>`, `[`, `]`,
   `*`, `_`, `#`, `\`, `&`, `~`, `$`, carriage returns and newlines (and other
   control characters, Unicode line separators and bidirectional overrides).
2. Untrusted text SHALL never start a line: every line begins with fixed text.
3. Bare links SHALL be disarmed: `://`, `www.` and `@` are escaped so GFM
   autolinks do not fire.
4. The fixed text SHALL use no raw `<` or `>` at all (arrows are `→`).
5. Property (proptest): for any service name and change description, every
   table row has the same number of unescaped `|` as its table's header, that
   number is one of the known table widths, the output has no raw `<` or `>`,
   no unescaped `` ` ``, `[`, `]`, `*`, `_`, and every line that starts with
   `#` is one of the fixed headings.

### R4 — Bounded size
1. Each untrusted string SHALL be clipped to its bundle cap (name 128 bytes,
   change id 64, description 200, claim text 600, title 200) at a character
   boundary before escaping, so hand-built inputs obey the same bounds.
2. Each list or table SHALL have a fixed row cap, with an "N more not shown"
   line when it is reached.
3. The output SHALL never exceed `MAX_MARKDOWN_BYTES` (4 MiB). A test builds a
   worst-case input (every cap reached, every character expanding the most)
   and checks it.

### R5 — Command line
1. `autopsy-recorder analyze FILE.autopsy --markdown` SHALL print the Markdown.
2. It SHALL work with `--postmortem FILE.json`, with a postmortem stored in
   the bundle (`attach`), and with `--exclude`.
3. `--markdown` together with `--json` SHALL be refused with a message.
4. The usage text SHALL list `--markdown`.

### R6 — WebAssembly
1. `autopsy-wasm` SHALL export one function, `markdown_report(bytes,
   postmortem_json, excluded_json)`, following the existing pattern: a pure
   `markdown_inner` returning `Result<String, String>`, tested natively.
2. It returns JSON text (a JSON string) like the other functions. An empty
   `postmortem_json` means "no claims section content" (the viewer has already
   put a stored postmortem into its text box).

### R7 — Viewer
1. A "Copy as Markdown" button SHALL call the engine and write the text with
   `navigator.clipboard.writeText`. If the clipboard is blocked, a message
   SHALL say so and point to the download link.
2. A "Download .md" link SHALL offer the same text as a file through a `Blob`
   URL (no network).
3. Both SHALL be accessible (visible text, `aria-label`, a status line with
   `role="status"`). Pure helpers SHALL have Vitest tests.

### R8 — Golden file
1. A committed Markdown file for `complex-outage.autopsy` with its honest
   postmortem SHALL be compared byte for byte with today's output.

## Correctness properties (proptest)
- **M1 Determinism.** Two calls with equal inputs give equal bytes.
- **M2 Table shape.** R3.5, for arbitrary service names and descriptions.
- **M3 Size.** Output length ≤ `MAX_MARKDOWN_BYTES`; the worst case is a fixed test.
- **M4 Escape round trip.** For any string, the escaped text has no newline,
  no raw `<`/`>`, and every special character in it is preceded by an odd
  number of backslashes.
