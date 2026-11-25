# Design: 04 — Checked claims, browser engine, viewer

Code:
[`claims.rs`](../../../crates/autopsy-core/src/claims.rs),
[`autopsy-wasm`](../../../crates/autopsy-wasm/src/lib.rs),
[`recorder analyze`](../../../crates/autopsy-recorder/src/main.rs),
[`web/`](../../../web/src)

## Pipeline

```
 AI (Kiro)                    Rust engine (native OR WebAssembly)
 ─────────                    ───────────────────────────────────
 postmortem.json ──parse──►  Postmortem  (limits enforced)
                                  │
 incident.autopsy ─decode─►  Bundle ─analyze─► Report
                                  │               │
                                  └─ check_postmortem(report, postmortem)
                                                  │
                                                  ▼
                              [ClaimResult { text, status, detail }]
```

The checker never reads the bundle directly. It compares each assertion with the
`Report` from spec 03. So there is one source of truth for "what happened", and
a claim can never be judged by a different rule than the one that ranked it.

## Data types

```
Postmortem { title, claims: [Claim] }
Claim      { text,  check: Check }          text = sentence, check = assertion
Check      = RootCause   { service }
           | TopChange   { change_id }
           | ErrorRate   { service, phase: before|after, per_mille, tolerance_per_mille }
           | Onset       { service, at_unix_secs, tolerance_secs }
Status     = supported | contradicted | unverifiable
ClaimResult{ text, status, detail }         detail always carries real numbers
```

`Check` is a serde "internally tagged" enum (`{"type": "root_cause", ...}`), so
the JSON an AI writes is flat and easy to get right.

## Decision table

| Decision | Alternatives | Why this one | What breaks naively |
|---|---|---|---|
| Each claim is a sentence plus a structured assertion | Parse the sentence with an AI or regex | The engine can only check exact things. The AI does the translation, the engine does the checking | Free text cannot be checked, so "checked claims" would be a slogan |
| Only four claim kinds | Open-ended expressions | Each kind has one exact meaning and one test per verdict | A flexible language means ambiguous verdicts |
| Three verdicts including `unverifiable` | true/false | "The bundle cannot say" (unknown service, no incident) is different from "the bundle says no" | An unknown service would show as a false claim, which is a wrong statement about the AI |
| Tolerances capped at parse time (10 points, 60 s) | Trust the postmortem | A claim with unlimited tolerance passes everything | An AI (or a person) can write `tolerance: 1000` and get all green |
| Check against `Report`, not the raw bundle | Re-derive numbers in the checker | One definition of "before", "after", "root" | Two code paths drifting apart |
| Wasm crate is a thin wrapper, every function takes bytes/text and returns JSON text | `serde-wasm-bindgen` objects, typed bindings | One boundary format (JSON) that the Node test and the browser both parse | Two types to keep in sync across the boundary |
| Pure `*_inner` functions return `Result<String, String>` | Test only through wasm | They run in ordinary `cargo test` | WASM-only code cannot be tested natively |
| `build-wasm.sh` refuses a mismatched `wasm-bindgen` CLI | Let it fail later | The mismatch error message is confusing ("schema version") | Hours lost to a version skew |
| Plain React state, no state library | Redux, Zustand | About a dozen `useState` values, and everything shown derives from three inputs: `bytes`, `excluded`, `pmText` | More moving parts than the app has |
| Hand-written SVG graph, layout in pure `graph.ts` | React Flow | Unit-testable with Vitest, no dependency | A large library for 8 to 12 nodes |
| Re-analyze on "rule out" | Cache and patch the report | The engine is fast, and a single code path is simpler | Stale reports |

## Viewer data flow

```
 file drop / sample ──► bytes (Uint8Array)
        │
        ├─ effect 1: inspect(bytes) + analyze(bytes, [])   → bundle, report, start position
        ├─ effect 2: analyze(bytes, excluded)              → report (when "rule out" changes)
        └─ effect 3: checkClaims(bytes, pmText, excluded)  → results (every edit, instantly)
```

Editing the postmortem JSON text re-runs effect 3, which is how a reader sees a
verdict flip from supported to contradicted without any server.

## Correctness properties (what the tests check)

- Claims: parsing limits (size, count, text length, tolerance), every verdict
  kind for every claim kind, no-incident cases (everything becomes `unverifiable`).
- Wasm: Node check that the wasm report is deep-equal to the native report for the
  same file. Bad input becomes a JavaScript exception with a message.
- Web: 9 Vitest unit tests for `graph.ts` (layout, depth with cycles, time helpers).
- Headless Chrome (manual run, recorded in tasks): engine starts, claims check,
  editing flips a verdict, rule-out re-ranks, a corrupt file shows an error, and the
  console stays clean.

## Known limits

- The prose is not checked. A sentence that says one thing while its assertion
  says another is visible only to a human. Task 11 puts them side by side.
- The postmortem samples are templated by a script. No AI has written one yet.
  The MCP server (task 10) is what changes that.
- The Pages deployment workflow exists but has never run.
