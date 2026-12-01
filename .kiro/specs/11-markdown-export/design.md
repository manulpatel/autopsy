# Design: 11 — Markdown export

## How it works, in plain words

`to_markdown` reads the report that `analyze()` already produced, the bundle
(for the window and the full list of changes) and, if there is one, the
postmortem. It checks the postmortem itself with `check_postmortem`, then
writes seven sections into one `String`, top to bottom. Every value that came
from outside (a service name, a change description, a claim sentence) passes
through `escape()` first, which turns Markdown's special characters into
their escaped form and replaces line breaks with spaces. Fixed text (headings,
labels, the limits paragraph) is written as is, and never contains a raw `<`,
`>`, `*`, `_`, `[` or backtick, so a test can check the whole output for them.

## What breaks if done naively

- **Pasting names into a table as they are.** A service called `a|b` adds a
  cell to its row and shifts every column after it. A description with a
  newline and `# Resolved` starts a new heading in the middle of the ticket. A
  claim sentence with `<img src=x onerror=...>` becomes HTML in renderers that
  allow it. A sentence `[see fix](https://evil.example)` becomes a link that
  looks like ours.
- **Formatting dates with a library or the system clock.** `chrono` with the
  local time zone gives different text on two machines, and the system clock
  is forbidden in core (and absent in the browser engine). We convert unix
  seconds to a date with the well-known "days from civil" integer algorithm.
- **One row per item with no cap.** A bundle may hold 1000 changes and a
  report thousands of steps; a hostile file could make the text megabytes
  long. Each section has a row cap and says how many rows it left out.

## New Rust concept: `fmt::Write` into a `String`

`use std::fmt::Write;` lets `writeln!(out, "...")` append to a `String`
instead of printing. It returns `fmt::Result`, which can never fail for a
`String`, but the workspace forbids `unwrap`. We ignore it explicitly with
`let _ = writeln!(...)` in one small helper `line(&mut out, text)`, so the rule
"no unwrap" holds and the code stays readable.

## Data structures

```rust
// markdown.rs
pub const MAX_MARKDOWN_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_IMPACT_ROWS: usize = 100;
pub const MAX_TIMELINE_ROWS: usize = 200;
pub const MAX_EVIDENCE_ROWS: usize = 50;
pub const MAX_LISTED_NAMES: usize = 100;
pub const MAX_NOTES: usize = 50;

pub fn to_markdown(report: &Report, bundle: &Bundle, postmortem: Option<&Postmortem>) -> String;
pub fn escape(text: &str, max_bytes: usize) -> String;   // clip, then escape
pub fn utc(unix_secs: i64) -> String;                    // "2023-11-14 22:13:20 UTC"

// private
struct Event { at: i64, id: String, kind: EventKind, id_text: String, what: String } // one row;
                                         // derives Ord in field order: time, then id, then kind
enum EventKind { Change, Revert, Onset, Step }  // last tie-break, when time and id are equal
```

## Escaping rules (`escape`)

Done in this order, character by character, after clipping to `max_bytes` at a
character boundary (a `…` marks a clip):

| Input | Output | Why |
|---|---|---|
| `\r`, `\n`, other control characters, U+0085, U+2028, U+2029 | space | no new line can start |
| bidirectional controls U+202A–U+202E, U+2066–U+2069 | U+FFFD | text cannot be shown reversed |
| `&` | `&amp;` | `&lt;` in the input stays text, not an entity |
| `<`, `>` | `&lt;`, `&gt;` | no HTML, no autolink `<http://...>`, no blockquote |
| `\ ` `` ` `` `*` `_` `[` `]` `#` `\|` `~` `$` `(` `)` `!` | backslash + char | no emphasis, code, link, table split, strike, math |
| `:` followed by `//` | `\:` | GFM bare-URL autolinks need a literal `://` |
| `.` right after `www` (any case) | `\.` | GFM `www.` autolinks |
| `@` | `\@` | GFM e-mail autolinks |

Untrusted text is never placed at the start of a line, so characters that
only matter there (`-`, `+`, `=`, `1.`) do not need escaping.

Trace ids are `TraceId` values: 32 lowercase hex characters, checked when the
bundle is read, so they are written without escaping.

## Sections

1. `# Autopsy incident report`, window line, bundle format line.
2. `## Summary`: onset, judgement, overall top suspect, the fault-site table
   (`Fault site | Onset (UTC) | Signal | Top suspect | Score | Lead time |
   Revert evidence`), the score formula, excluded changes.
3. `## Impact`: `Service | Role | Errors before → after | p50 before → after |
   p95 before → after`; then "Not affected" and "Not judged" name lists.
4. `## Timeline`: `Time (UTC) | Event | Id | What`. Onsets and steps use the
   bucket start and say "(10 s bucket)".
5. `## Claims`: the fixed honesty line, the title marked "not checked", the
   tally, then `# | Sentence (AI-written) | Structured check | Verdict |
   Engine detail | Wording`.
6. `## Evidence`: `Service | Example failed trace ids`.
7. `## Limits`: fixed bullets, then the report's notes.

All numbers use integer maths: per mille to `37.8%`, microseconds to `12.3 ms`
(rounded to a tenth).

## Surfaces

- CLI: `--markdown` flag on `analyze`; refused with `--json`.
- WASM: `markdown_inner(bytes, postmortem_json, excluded_json) ->
  Result<String, String>` returns a JSON string; `markdown_report` wraps it.
- Viewer: `web/src/markdown.ts` holds the pure helpers (`markdownFileName`,
  `copyMessage`) with Vitest tests; `web/src/components/ExportMarkdown.tsx`
  holds the button, the download link and the status line.

## Testing

- Unit tests in `markdown.rs`: `utc` on known dates (epoch, leap day,
  negative seconds), `escape` on each rule, M4 as a proptest, no incident, no
  postmortem, determinism (M1).
- `tests/markdown.rs`: the golden file (R8), M2 (rename a service and a
  description of the complex sample to arbitrary strings), M3 worst case.
- Recorder: argument parsing tests; wasm: `markdown_inner` tests.
