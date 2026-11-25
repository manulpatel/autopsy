# Requirements: 06 — Wording check

## Introduction
A claim has two parts: a sentence for humans (`text`) and a structured
assertion (`check`). The engine verifies only the assertion. An AI could
therefore write "errors reached 12%" next to a check of 31%, and the claim
would pass while misleading the reader. The wording check compares the
sentence with its own check and reports the result in a separate field. It
never changes the verdict.

## Glossary
- **Figure**: a number in a sentence that the scanner understands: a percentage (`12%`, `12.5 %`, `12 percent`), a UTC clock time (`14:03`, `14:03:20`), or a 10-digit unix time.
- **Precision**: how exact a figure is. `12%` is exact to a whole percent (10 per mille); `12.5%` to 1 per mille; `14:03` to a minute; `14:03:20` to a second.
- **Wording**: the result of comparing sentence and check: `matches`, `mismatch`, `not_checked`.

## Requirements

### R1 — The wording field
1. Every `ClaimResult` SHALL have `wording: { status, detail }`.
2. `status` SHALL be `matches`, `mismatch` or `not_checked`.
3. `detail` SHALL be plain language and, for `mismatch`, SHALL show both what the sentence says and what the check says.
4. The `status` of a claim (`supported`, `contradicted`, `unverifiable`) SHALL NOT depend on its sentence: replacing the sentence with any other text SHALL leave the verdict and its detail unchanged.

### R2 — Rules per check kind
1. `root_cause` and every kind that names a service: the service name SHALL appear in the sentence as a whole word, ignoring ASCII case. Otherwise `mismatch`. Other services MAY also be named.
2. `error_rate`: if the service is named and the sentence has at least one percentage, the wording is `matches` when at least one percentage agrees with `per_mille` within `tolerance_per_mille` plus half of the figure's precision, otherwise `mismatch`. A sentence may mention both before and after numbers.
3. `onset`: if the service is named and the sentence has at least one time (clock time or unix time), `matches` when at least one agrees with `at_unix_secs` within `tolerance_secs` plus the figure's precision (a minute-only time covers its whole minute), otherwise `mismatch`. Clock times are UTC.
4. `top_change`: `matches` when the sentence names the checked change id as a whole word; otherwise `mismatch` when it names a different change id from the report; otherwise `not_checked`.
5. If the rules above find nothing to compare (no percentage for `error_rate`, no time for `onset`), the wording SHALL be `not_checked`.

### R3 — Safety
1. The scanner SHALL work on bytes and never slice inside a UTF-8 character.
2. The scanner SHALL never panic, overflow or loop for any input, including very long numbers.
3. All maths SHALL be integer maths. Results SHALL be identical natively and as WebAssembly.
4. The check SHALL look only at the claim's sentence, which is already capped at 600 bytes at parse time.

### R4 — Surfaces
1. The WebAssembly output and `web/src/types.ts` SHALL carry the new field.
2. The command-line `analyze --postmortem` SHALL print an extra line for every claim whose wording is a `mismatch`.
3. The viewer SHALL show a wording mismatch next to the verdict, and a tally of mismatches.
4. A sample postmortem whose checks are right and whose sentences are wrong SHALL ship with the samples.

### Known limits (must appear in README)
- The scan catches wrong numbers, wrong times and missing names. It does NOT catch a wrong direction ("errors fell" next to a rising number), negation ("did not fail"), or a sentence that is simply vague.
- "At least one figure agrees" is lenient on purpose: a sentence may legitimately quote a before and an after number. A sentence that quotes the right number next to a wrong one passes.
- Only UTC clock times are understood.
