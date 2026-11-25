---
inclusion: always
---

# Rust conventions and best practices

Follow standard Rust idioms and community conventions. When in doubt, check
the official Rust book (doc.rust-lang.org/book/) or the Rust API guidelines
(rust-lang.github.io/api-guidelines/).

## Naming
- **Types and traits:** `PascalCase` (e.g. `ServiceId`, `RedStats`, `LogHistogram`)
- **Functions and variables:** `snake_case` (e.g. `bucket_index`, `error_rate`)
- **Constants:** `SCREAMING_SNAKE_CASE` (e.g. `BUCKET_SECS`, `NUM_BUCKETS`)
- **Lifetimes:** short lowercase with leading apostrophe (e.g. `'a`, `'static`)
- Acronyms in names are treated as one word: `HttpClient`, not `HTTPClient`

## Module organization
- One concept per module, small files (`ids.rs`, `time.rs`, `histogram.rs`)
- `pub use` the main types in `lib.rs` so users can write `use autopsy_core::ServiceId`
  instead of `use autopsy_core::ids::ServiceId`
- Tests live in a `#[cfg(test)] mod tests` submodule inside the same file

## Doc comments
- Public items (functions, types, modules) get triple-slash `///` doc comments
- Module-level docs use `//!` at the top of the file
- First line is a short summary, a blank line, then details
- Use Markdown: backticks for code, blank lines between paragraphs

```rust
/// Round `secs` DOWN to the start of its bucket.
///
/// `div_euclid` rounds toward negative infinity, so -1 s lands in the
/// bucket starting at -10.
pub fn from_unix_secs(secs: i64) -> Self { ... }
```

## Error handling
- Library code: return `Result<T, E>` with a typed error from `thiserror`
- Binary/CLI code: `Result<T, anyhow::Error>` is OK
- Never `.unwrap()` or `.expect()` outside tests (enforced by workspace lints)
- Use `?` to propagate errors up the call stack

## Ownership and borrowing
- **Take `&self`** when you only read: `pub fn count(&self) -> u64`
- **Take `&mut self`** when you modify: `pub fn record(&mut self, v: u64)`
- **Take `self`** (consuming) rarely, only when transferring ownership
- **Return owned values** when they're small (`u64`, `BucketTs`) or when the
  caller needs to own them
- **Return `&T`** when lending a reference is enough: `pub fn hist(&self) -> &LogHistogram`

## Types and traits
- Derive `Debug` on all public types (for debugging with `{:?}`)
- Derive `Clone` when the type should be copyable
- Derive `Copy` only for small, plain types with no heap allocation
- Derive `PartialEq` and `Eq` for types that can be compared with `==`
- Derive `PartialOrd` and `Ord` for types that can be sorted
- Newtype wrappers around strings or integers: derive `Serialize`, `Deserialize`
  with `#[serde(transparent)]` to keep JSON clean
- Keep fields private unless there's a reason to expose them; add getters

## Collections
- Use `Vec<T>` for growable arrays
- Use `BTreeMap<K, V>` when you need sorted iteration (deterministic outputs)
- Use `HashMap<K, V>` when order doesn't matter and speed is important
- Use `BTreeSet<T>` / `HashSet<T>` for unique values

## Patterns
- `if let Some(x) = opt { ... }` when you only care about the `Some` case
- `match` when you handle all cases or need guards
- `unwrap_or(fallback)` supplies a default value; never plain `.unwrap()`
- `?` operator for early-return on errors or `None`

## Performance
- `clone()` is explicit and visible, so it's fine when needed
- Pass small `Copy` types (integers, `BucketTs`) by value
- Pass larger types (`String`, `Vec`, `LogHistogram`) by reference
- Use iterators over loops when it's clear; loops when it's clearer
- Avoid premature optimization; measure first

## Testing
- Unit tests in `#[cfg(test)] mod tests` at the bottom of the file
- One `#[test]` function per logical case
- Property tests with `proptest` for invariants that must hold for all inputs
- Use `assert_eq!(got, expected)` so failure messages show both values
- Use `prop_assert!` in proptests so shrinking works

## Comments
- Explain *why*, not *what* (the code already says what)
- Good: `// div_euclid rounds toward -∞, so -1 lands in bucket -10`
- Bad: `// divide by BUCKET_SECS` (that's obvious from the code)
- Tricky parts or failure modes: always comment

## When code calls out for a comment
- Non-obvious integer math (bit shifts, modulo)
- Why one approach over another (`BTreeMap` instead of `HashMap`)
- Edge cases (`n == 0` early return to avoid storing empty buckets)
- Safety: any `unsafe` block explains why it's sound (we have none)
