# Design: 08 — Real-world intake (snapshots, flag watcher, deploys from versions)

## Learn first (plain words)
**1. A snapshot is a photo taken while the camera keeps rolling.**
`Aggregator::build_bundle(&self)` takes `&self`, a shared borrow. The compiler
then guarantees that building the bundle cannot change any statistic. So a
snapshot is the Ctrl-C export without the "stop" part: the aggregator gets a
`Msg::Snapshot`, builds the bundle, sends it back, and keeps reading the queue.
*Naive version that breaks:* the handler locks the statistics and builds the
bundle itself. Then the handler and the aggregator fight over one lock, and a
slow export holds up every span batch.

**2. Why the file is written with `spawn_blocking`.** tokio runs async tasks on
a few worker threads (about one per CPU core). Turning a bundle into JSON,
gzipping it and writing it can take tens of milliseconds. Doing that on a worker
thread stalls every request scheduled on it. `tokio::task::spawn_blocking(move || ...)`
runs the closure on a separate pool meant for blocking work. *New Rust:* the
`move` closure takes ownership of the bundle and the path, because the closure
may outlive the handler (it must be `'static + Send`).

**3. "One at a time" with a guard that cleans up after itself.** A flag
(`AtomicBool`) says "a snapshot is running". We set it with
`compare_exchange(false, true)`. That fails if it is already set, so we answer
409. We clear it in the `Drop` of a small guard struct. `Drop` runs on every
way out of the function: success, error, or the handler's future being
dropped (which the server may do when the client hangs up). *New Rust:* the `Drop` trait, and RAII ("a
resource's lifetime is a value's lifetime"). *Naive version:* clearing the flag
by hand at the end, which an early `return` or `?` skips, so every later
snapshot gets 409 for ever.

**4. Watching the flag file by reading it every second.** Editors and UIs
often save a file by writing a new one and renaming it over the old one. File
change notifications then break or arrive twice. Reading a 6 KB file once a
second costs almost nothing, works whatever the writer does, and needs no new
crate. We compare what we read with what we read last time.

**5. Why a file and not OFREP (found while designing).** The first idea was to poll
flagd's OFREP API. OFREP *evaluates* each flag for a given "context" (the user,
the product...) and returns the result. The demo's `productCatalogFailure` is
switched on by editing a targeting rule, "if product_id is OLJCESPC7Z then on".
An evaluation with an empty context never matches that rule, so OFREP keeps
answering "off" while the fault is on. The flag file shows the rule itself, so
the watcher sees every edit. The cost: the file works only for flagd with a
file source, while OFREP works with any flag service that speaks it. The
diffing code (`flags.rs`) does not care where a setting came from, so an OFREP
reader can be added later behind it.

**6. Canonical JSON.** Two settings are "the same" if they mean the same, even
if the keys are written in another order. `serde_json::Value` keeps objects in
a sorted map unless the `preserve_order` feature is on (it is off in this
workspace; checked with `cargo tree`). So `serde_json::to_string(&value)`
gives one fixed text per meaning. A test pins this, so turning that feature on
later would fail loudly.

**7. Deploys from `service.version`, and why "earliest time".** Every span
carries its service's version. When `payment` starts sending `3.1.1` next to
`3.1.0`, it was deployed. *Naive version:* "make a deploy change when the first
3.1.1 span arrives". Spans arrive out of order, so a late 3.1.0 span after
that would look like a rollback, and the result would depend on arrival
timing. Keeping the earliest end time per (service, version) is a minimum. A
minimum does not depend on order, so the result is the same for any order
(same idea as "the 3 smallest trace ids" in spec 05).

## Overview
```
                 POST /v1/traces ----> handler --try_send--+
                 POST /changes   ----> handler --try_send--+
 webhook/curl -> POST /snapshot  ----> handler --try_send--+--> bounded queue (32) --> aggregator task
                                         ^                 |                            | Msg::Snapshot -> build_bundle(&self)
                                         | bundle (oneshot)|                            | Msg::Change   -> add_change
                                         +-----------------|----------------------------+
                                         spawn_blocking: encode + write <stem>.snapshot-<t>-<n>.autopsy
 flag file --(read every 1 s)--> flag watcher task --send(2 s timeout)--+
                                   flags.rs: parse, diff, revert link   |
 spans with service.version ----> Observation.version ----> versions map (earliest per service+version)
                                                            build_bundle: + dep-<n> deploy changes
```

## Code map
| File | Change |
|---|---|
| `autopsy-core/src/change.rs` | `ChangeSource` enum and `ChangeEvent::source` (optional, skipped when absent). Struct literals in tests and `synth.rs` get `source: None` |
| `autopsy-recorder/src/config.rs` | `Limits::max_snapshots` (50), `Limits::max_versions_per_service` (16) |
| `autopsy-recorder/src/otlp.rs` | read `service.version` next to `service.name`; `ConvertCounts::versions_too_long` |
| `autopsy-recorder/src/aggregate.rs` | `Observation::version`; versions map; derived deploys in `build_bundle`; `ChangeDraft::source`; refuse `dep-` ids and `trace_version`; new `Stats` counters |
| `autopsy-recorder/src/flags.rs` (new) | pure: parse the flag file, diff two readings, describe an edit, find the revert target, remember accepted changes |
| `autopsy-recorder/src/server.rs` | `Msg::Snapshot`, `POST /snapshot`, `SnapshotTarget`, the guard, `run_flag_watcher` task, new counters in `/status`; `/changes` no longer times out after its change is queued (CHG-1) |
| `autopsy-recorder/src/main.rs` | `--flags FILE`, `--flag-services FILE`, start checks |
| `otel-demo-config/flag-services.json` (new) | the demo's flags mapped to service names |
| `web/src/types.ts` | `source?` on changes |

`flags.rs` stays pure (no tokio, no file system, no clock) like `otlp.rs` and
`aggregate.rs`. The task in `server.rs` does the reading, the waiting and the sending.

## Data types (sketch)
```rust
// autopsy-core, change.rs
#[serde(rename_all = "snake_case")]
pub enum ChangeSource { Manual, FlagWatcher, TraceVersion }
pub struct ChangeEvent {
    /* ...as today... */
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<ChangeSource>,
}

// autopsy-recorder, aggregate.rs
pub struct Observation { /* ...as today... */ pub version: Option<String> }
// in Aggregator:
versions: BTreeMap<ServiceId, BTreeMap<String, i64>>, // version -> earliest end (unix secs)

// server.rs
pub enum Msg { /* ...Spans, Change, Finish... */
    Snapshot { reply: oneshot::Sender<Result<Bundle, ExportError>> } }
pub struct SnapshotTarget { dir: PathBuf, stem: String } // built from --out, never from a request
struct SnapshotGuard<'a>(&'a AtomicBool);                // Drop clears the flag

// flags.rs
pub struct FlagSetting {
    canonical: String,               // the four fields as sorted JSON text: equality and revert matching
    default_variant: Option<String>, // for the description
    state: Option<String>,
}
pub type FlagSet = BTreeMap<String, FlagSetting>; // key -> setting, sorted, so diffs come out in a fixed order
pub enum FlagFileError { TooLarge, NotJson(String), NoFlags, TooManyFlags, KeyTooLong }
pub fn parse_flag_file(bytes: &[u8]) -> Result<FlagSet, FlagFileError>;
pub struct Edit { pub key: String, pub from: Option<FlagSetting>, pub to: Option<FlagSetting> } // None = absent
pub fn diff(old: &FlagSet, new: &FlagSet) -> Vec<Edit>; // sorted by key
pub fn describe(edit: &Edit) -> String;                 // cut to 200 bytes on a character boundary
pub struct FlagHistory { per_flag: BTreeMap<String, Vec<Recorded>> }
struct Recorded { id: ChangeId, at: i64, from: Option<String>, to: Option<String>, undone: bool }
impl FlagHistory {
    pub fn revert_target(&self, edit: &Edit) -> Option<(ChangeId, i64)>; // latest not-undone C with C.from == edit.to
    pub fn record(&mut self, edit: &Edit, accepted: &ChangeEvent);
}
```

## How each piece works

### Snapshot handler
1. Content type must be JSON (same reason as `/changes`: a web page cannot
   send that type to another site, so it cannot trigger writes). Read at most
   64 KiB with the existing `read_body`, then ignore it.
2. `count >= max_snapshots` gives 409. `compare_exchange` on the running flag
   fails, also 409. Otherwise create the guard.
3. `try_send(Msg::Snapshot { reply })`: Full gives 503, Closed gives 500. Wait
   for the reply (no timeout: the aggregator answers right after the batches
   queued before it).
4. `NothingRecorded` gives 409. Otherwise build the path from `SnapshotTarget`,
   `spawn_blocking(move || write_bundle(&path, &bundle))`, bump
   `snapshots_written`, answer 200 with the JSON summary.
5. If the client hangs up during step 4, the guard is dropped and the write
   still finishes in the background. A second snapshot can then start
   alongside it. Both files are complete; this is accepted.

### Flag watcher task
```
current = parse(read(file))   // at start; failure stops the recorder before it listens
every 1 s (missed ticks are skipped, not caught up):
    next = read(file, 1 MiB + 1) then parse; on error: flag_read_errors += 1; continue
    for edit in diff(current, next):            // sorted by key
        services = metadata.services or the --flag-services map
        if none: warn once, flag_changes_no_service += 1, current[key] = next[key]; continue
        target = history.revert_target(edit)
        at = now, or target.at + 1 if that is later
        draft = ChangeDraft { kind: feature_flag, source: flag_watcher, services,
                              description: describe(edit), reverts: target.id, at }
        match tx.send_timeout(Msg::Change { draft, reply }, 2 s):
            no room in 2 s  -> leave current[key]: the same edit comes back next tick
            queued          -> wait for the reply (no timeout; it always comes)
                accepted(event) -> history.record(edit, event); current[key] = next[key]
                refused (rules) -> warn; current[key] = next[key] (never retried for ever)
```
`current` is updated per flag only after its change is settled. That is what
makes FLAG-8 true: a change is retried until it is queued, and never queued twice.

The watcher uses a waiting `send_timeout`, not `try_send`. Rule 3 of `tech.md`
is about HTTP handlers, which must answer at once. The watcher is one
background task with nobody waiting on it, so waiting up to 2 s for room is
the right behaviour, and the queue is still bounded.

*Found while designing this:* a timeout AFTER the message is queued cannot
mean "not done", because the aggregator will still process it. The existing
`POST /changes` handler has exactly this flaw (it answers 503 after 2 s, and
a retry duplicates the change). Requirement CHG-1 fixes it the same way: time
out only while waiting for room, never while waiting for the answer.

### Deploys at export
```
room = 1000 - recorded changes
derived = []
for (service, versions) in versions:                  // BTreeMap: sorted by service
    ordered = versions sorted by (earliest time, version text)
    for each neighbour pair (previous, this) in ordered:
        derived.push((this.time, service, previous, this))
sort derived by (time, service, version); keep the first `room`; deploys_dropped += the rest
number them dep-1, dep-2, ... in that order; append to the recorded changes
Bundle::new(...)                                       // sorts all changes by (time, id)
```
A snapshot and the final file can number deploys differently if a late span
moves an earliest time. A postmortem is checked against one particular bundle,
so this is accepted.

## Properties (proptest)
| # | Property | Catches |
|---|---|---|
| P1 | Spans A, snapshot, then spans B in later buckets only: every snapshot series and edge entry equals the same entry in the final bundle | A snapshot that changes or loses data |
| P2 | `diff(s, s)` is empty, and applying `diff(a, b)` to `a` gives `b` | Missed or invented edits |
| P3 | For any sequence of flag files fed through the watcher logic: every `reverts` points to an earlier change of the same flag that started from this change's target setting; no change is undone twice; the changes pass `Bundle::new` | Revert links that the bundle rules reject at export |
| P4 | The same setting with its keys shuffled gives the same `canonical` text | Fake "targeting changed" edits from key order |
| P5 | Shuffling and re-batching spans that carry versions gives the same derived deploys (extends A1) | Arrival-order bugs |
| P6 | Recorded plus derived changes never exceed 1000, and export never fails because of versions (extends A3) | An export that fails after an hour of recording |
| P7 | A service with one version gives no deploy; the earliest version is never a change | False deploys |

Example tests: `/snapshot` gives 200 and the file decodes; 415, 413, 409
(nothing recorded, over the cap); a full queue gives 503; the guard clears
after an error. Watcher: a half-written file is skipped; `paymentFailure`
off -> 50% -> off gives two changes, the second reverting the first; a flag
with no service is skipped once with a warning. `POST /changes` refuses
`dep-1` and `trace_version`.

## Decisions
| Decision | Alternatives | Why this one | What breaks if done naively |
|---|---|---|---|
| Snapshot through the queue, built with `&self` | lock shared by handler and aggregator | No lock; the compiler proves the export changes nothing | A slow export holds up all span batches |
| Files named from `--out`, never from the request | path in the body | A caller cannot write anywhere it likes | `{"path": "/etc/..."}` |
| 409 for "busy" and "cap reached" | 429 | 429 asks the caller to retry later; for the cap a retry can never work | An alert webhook retries for ever |
| Flag file read inside `record` | separate `watch-flags` command over HTTP | No HTTP client crate; same queue and rules; one process to start | Two processes, a new dependency, and a second place to get retries wrong |
| Read the file every second | file-change notifications (`notify` crate) | Survives save-by-rename, no new crate, 6 KB a second | Missed or doubled events on rename |
| Flag file instead of OFREP | OFREP bulk evaluation | Sees targeting edits (`productCatalogFailure`) | A fault that is on while the watcher says "off" |
| Revert = back to the setting before an earlier change | only an exact "flip back" of the last change | Also covers off -> 50% -> 90% -> off (reverts the first) | Revert evidence lost on multi-step flips |
| Revert time at least target + 1 s | reject such reverts | Keeps the link; the shift is at most 1 s | A quick flip-back in the same second loses its revert link |
| Time out only while waiting for room in the queue | time out while waiting for the answer | Once queued, the aggregator will record it; a retry would duplicate it | One flag flip recorded as two changes |
| Earliest time per version, deploys built at export | change made when the first new span arrives | Order-independent (a minimum) | A late old-version span looks like a rollback |
| `dep-` ids reserved, `trace_version` refused on `/changes` | renumber on collision | Simple, and the ids stay readable | Duplicate ids make the export fail |
| Derived deploys only fill the room left | refuse changes earlier | Recorded changes always win; export cannot fail | An hour of recording lost at Ctrl-C |
| `source` optional and skipped when absent | required field, or bundle version 2 | Old bundles and golden files stay byte-identical | Every sample and golden file changes |

## Decisions on the open questions (2026-11-30)
Chosen for a tool a team could actually run, not for the demo alone.
1. **D-Q1, rollbacks from versions: INCLUDED, labelled a heuristic.** Real teams
   roll back far more often than they hope, and a tool that records deploys but
   not rollbacks tells half the story. Keep, per (service, version), both the
   earliest and the LATEST end time. When a version that is older than the
   current one is still seen more than 30 s after a newer version first
   appeared, and the newer version is no longer seen, record a rollback change
   (`kind: deploy`, `source: trace_version`, description
   `"<service>: <newer> -> <older> (rollback)"`) with `reverts` pointing at the
   deploy of the newer version. Built after the core of R2, R3 and R11; if time
   is short it is the first part of spec 08 to be cut and is documented as a limit.
2. **F-Q1, flag source: a small `FlagSource` interface, with the FILE source
   built now.** The file source is real: flagd in file mode, a Kubernetes
   ConfigMap mounted as a flag file, and the OpenFeature Operator all use the
   same JSON format. Anything else (LaunchDarkly-style SaaS, other flag tools)
   uses `POST /changes` from a webhook or a CI step, which already exists. An
   OFREP source stays a documented next step (it needs an HTTP client, and it
   misses targeting-rule edits). The point: the diff and revert logic in
   `flags.rs` never knows where a setting came from.
3. **Snapshot file name:** `<stem>.snapshot-<unix secs>-<n>.autopsy`, as proposed.
4. **Cut order inside the spec, first to go:** rollbacks, then deploy detection
   (R11), then the snapshot cap and 409 details; the file watcher (R3) and the
   snapshot endpoint (R2) are the last to go.

## To verify on the real demo (R4)
- flagd-ui writes `src/flagd/demo.flagd.json`. Likely: compose mounts the same
  folder into flagd-ui at `/app/data`.
- flagd reloads when the file is edited on the Mac through Docker Desktop's file sharing.
- flagd accepts `metadata.services` as a string (flagd allows only string, number and bool metadata values).
- The real `service.name` values, for `flag-services.json`.
- `service.version` can be changed for one service with a restart (for the
  harmless-deploy run in R5); the exact command will be found then.

## Implementation notes for R11 (2026-12-02)
Built as specified (DEP 1 to 6, P5 to P7, the bounds rows). Rollbacks (D-Q1) are
not built: they are first in the cut order. Where the text left a choice:
- **`deploys_dropped` is a current value, not a running total.** It says how many
  derived deploys an export made now would leave out. A total bumped at every
  export would count the same deploy again at each snapshot. It is refreshed after
  each span batch and each recorded change, from counts only (n versions give
  n - 1 deploys), so `build_bundle` still takes `&self` and a snapshot changes
  nothing.
- **Any accepted span gives its version, whatever its kind.** A CLIENT or
  INTERNAL span proves the version runs as well as a SERVER span. Spans dropped
  before the service slot (out of range, duplicate, service cap) give none.
- **`versions_too_long` is counted per kept span**, like the other converter
  counters, so it says how much traffic lost its version. The aggregator checks
  the 32-byte limit again, so any `Observation` keeps the description under 200
  bytes; a `const` assertion fails the build if the limits are ever raised so far
  that it would not.
- **The room is `MAX_CHANGES` (1000) minus the recorded changes**, the bundle's
  limit, as DEP-5 says, not `Limits::max_changes`.
- **Found by P6 while building:** `live_start` returned `None` when no three live
  buckets in a row existed, so bursty traffic exported "nothing recorded". It now
  keeps everything, as its doc comment always said.
