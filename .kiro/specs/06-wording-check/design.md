# Design: 06 — Wording check

## How it works, in plain words
The engine already checks the structured assertion of each claim. Now it also
reads the claim's sentence. A small scanner walks the sentence once, byte by
byte, and picks out three kinds of figures: percentages, clock times and unix
times. Then a rule per check kind compares those figures (and the names in the
sentence) with the claim's own check. The answer goes into a new field,
`wording`, next to the verdict. The two answers are separate questions:
"is the assertion true?" (verdict) and "does the sentence say the same thing as
the assertion?" (wording).

## What breaks if done naively
- **A regex crate or float parsing.** A regex crate adds size to the browser build, and floats can round differently from integers: `12.5` as `f64` times 10 is `125.0`, but `0.1 + 0.2` shows the trap. We use integers only, so the wasm build and the native build always agree.
- **Slicing the text by byte position.** `&text[i..j]` panics if `i` falls inside a multi-byte character such as `é` or `≈`. The scanner reads `text.as_bytes()` and never slices the `str`.
- **Merging wording into the verdict.** A reader could no longer tell "the AI made a mistake in its sentence" from "the evidence disagrees". It would also let the sentence influence the status, which breaks requirement R1.4.

## New Rust concept: working with bytes and `Option` arithmetic
- `str::as_bytes()` gives `&[u8]`. ASCII digits and letters are single bytes, and every byte of a multi-byte character is `>= 0x80`, so ASCII tests on bytes never split a character.
- `slice.get(i)` returns `Option<&u8>` instead of panicking like `slice[i]`. The workspace denies `unwrap`/`expect` but allows indexing; we still use `get` so a bug returns "nothing" instead of crashing the browser.
- `checked_mul` and `checked_add` return `None` on overflow, so a sentence with a 40-digit number is ignored instead of wrapping around.

## Data structures
```rust
// wording.rs
pub enum WordingStatus { Matches, Mismatch, NotChecked }        // JSON: snake_case
pub struct Wording { pub status: WordingStatus, pub detail: String }

pub struct Percent { pub per_mille: u64, pub precision: u64 }   // 12% -> (120, 10); 12.5% -> (125, 1)
pub struct Clock   { pub second_of_day: u32, pub precision_secs: u32 } // 14:03 -> (50580, 60)
pub struct Figures {
    pub percents: Vec<Percent>,
    pub clocks: Vec<Clock>,
    pub unix_times: Vec<i64>,        // 10-digit integers
}

pub fn scan(text: &str) -> Figures;
pub fn mentions(text: &str, name: &str) -> bool;                // whole word, ASCII case-insensitive
pub fn check_wording(text: &str, check: &Check, known_changes: &[&ChangeId]) -> Wording;
```
`ClaimResult` gains `pub wording: Wording`. `check_postmortem` fills it; its
signature is unchanged.

## The scanner (`scan`)
One pass, index `i` over the bytes:
1. If the byte at `i` is not an ASCII digit, move on.
2. If the byte before is an ASCII letter, digit, `_` or `.`, this digit is part of a longer token (`v2`, `p95`, `3.5.1`). Skip the whole run of digits and move on.
3. Read the integer part. If followed by `.` and a digit, read the fraction digits too.
4. Decide what the token is, in this order:
   - **Clock**: integer part of 1-2 digits, no fraction, then `:` and exactly 2 digits (minutes below 60), optionally `:` and 2 digits (seconds below 60), hour below 24, and the next byte is not a digit. `14:03` has precision 60 s; `14:03:20` has precision 1 s.
   - **Percent**: the number is followed by optional single space and then `%` or the word `percent`. `per_mille = int * 10 + first fraction digit`; `precision` is 10 for a whole percent and 1 when a fraction is present (more fraction digits are ignored).
   - **Unix time**: exactly 10 digits, no fraction, next byte not a digit or letter.
   - Anything else is ignored.
5. Jump `i` to the end of the token.

Values that overflow `u64` are dropped.

## The rules (`check_wording`)
Matching intervals use integers only:

- Percent figure `p` matches claim `c` with tolerance `t` when `|p.per_mille - c| <= t + p.precision / 2`. (`12%` stands for 120 per mille give or take 5: 115 to 125 per mille, so half the precision of 10 is 5 on each side.)
- Clock figure `k` matches claim time `a` with tolerance `t` when the circular distance from `k` to `a`'s second-of-day, measured from the start of the figure's interval, is within `[-t, precision - 1 + t]`. `14:03` covers `14:03:00` to `14:03:59`. Circular, so a sentence near midnight does not fail.
- Unix figure `u` matches `a` when `|u - a| <= t`.

| Check | Steps |
|---|---|
| `root_cause` | Service named? `matches` : `mismatch` |
| `error_rate` | Service not named: `mismatch`. No percent in the sentence: `not_checked`. Any percent matches: `matches`. Else `mismatch` |
| `onset` | Service not named: `mismatch`. No clock or unix time: `not_checked`. Any figure matches: `matches`. Else `mismatch` |
| `top_change` | Checked id named: `matches`. Else a different known id named: `mismatch`. Else `not_checked` |

Mismatch details name both sides, for example:
`The sentence says 12.0% but this claim checks 31.0% (tolerance 2.0%).`

`mentions(text, name)` does a case-insensitive byte comparison, then checks
that the bytes on both sides are not name bytes. Name bytes are ASCII letters,
digits, `_`, `-` and anything `>= 0x80`. Reason: `frontend` must not match
inside `frontend-proxy`, and a service named `caf` must not match inside
`café`.

## Where the code goes
- New file `crates/autopsy-core/src/wording.rs`, registered in `lib.rs`.
- `claims.rs`: `ClaimResult` gets `wording`; `check_postmortem` collects known change ids from the report (`ranking` plus `unranked`) and calls `check_wording`.
- `autopsy-wasm`: no code change; the JSON gains the field. A test checks it.
- `autopsy-recorder` CLI: print a line for every wording mismatch.
- `web/src/types.ts` and `components/Claims.tsx`: show it.
- `examples/synth.rs`: templated sentences use percentages; a new `--wording-lie` option writes the sample whose checks are right and sentences are wrong.

## Property-based invariants (proptest)
- W1: `scan` never panics for any Unicode text (including long digit runs).
- W2: `scan` is deterministic and returns figures in text order.
- W3: for every `per_mille` in 0..=1000 formatted as `N.D%` the scanner returns exactly that value with precision 1.
- W4: the verdict (`status` and `detail`) does not depend on the sentence: for any text, `check_postmortem` gives the same status and detail as for the empty sentence.
- W5: a sentence generated from the claim's own check (right service, right figure) is never a `mismatch`.
- W6: changing the figure in such a sentence by more than the tolerance plus precision is always a `mismatch`.
- W7: `mentions` is false when the name only appears inside a longer name (`name + "x"`, `name + "-x"`).

## Honest limits
Written in the requirements and repeated in the README: direction, negation and
vague sentences are not caught; one right figure beside a wrong one passes.
