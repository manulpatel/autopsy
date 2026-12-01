# Tasks: 11 — Markdown export

Each task ends with: fmt, clippy `-D warnings`, tests with `--all-features`, the
wasm32 check without features and a local commit.

- [x] 1. Core: `markdown.rs` (`to_markdown`, `escape`, `utc`), re-exported in `lib.rs`. Unit tests, M1 and M4.
- [x] 2. Golden file `tests/golden/complex-outage.md` (honest postmortem), M2 (hostile names), M3 (worst case). Hand-mutated: dropping `|` escaping is caught by M2 (shrunk to `description = "|"`), dropping `<` escaping is caught by M2.
- [x] 3. CLI `analyze --markdown` (with `--postmortem`, a stored postmortem, `--exclude`; refused with `--json`), usage text, end-to-end tests on the real binary against the same golden file.
- [x] 4. WASM `markdown_report` / `markdown_inner`, native test.
- [x] 5. Viewer: "Copy as Markdown" button, "Download .md" Blob link, status line; `web/src/markdown.ts` helpers with Vitest. Checked in headless Chrome (`scripts/browser-check.mjs`): blocked clipboard shows the fallback, granted clipboard holds exactly the downloaded text.
- [x] 6. README.
