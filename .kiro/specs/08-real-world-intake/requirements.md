# Requirements: 08 — Real-world intake 
## Introduction
Today the recorder only makes a file on Ctrl-C, and every change event is typed
by hand with `curl`. This spec adds three ways to get closer to real use:
1. `POST /snapshot` writes a bundle of what is recorded so far and keeps recording.
2. `record --flags FILE` watches a flag file in flagd's format and records every
   flag edit as a change, with `reverts` when a flag goes back to an earlier
   setting.
3. The recorder notices a new `service.version` on incoming spans and adds a
   `deploy` change at export time.

Every change also gets an optional `source` field that says where it came from.

Out of scope: polling flags over OFREP (see design, "Why a file and not OFREP"),
deploy webhooks, reading anything from the snapshot request body, detecting
rollbacks from versions (open question D-Q1 in the design), authentication.

Requirement ids use a prefix per feature (SNAP, FLAG, DEP, SRC).

## Glossary
- **Snapshot**: a bundle written while the recording continues.
- **Flag file**: flagd's JSON flag definitions, `{"flags": {"<key>": {"state", "variants", "defaultVariant", "targeting"?, "metadata"?}}}`. The demo's file is `src/flagd/demo.flagd.json`.
- **Flag setting**: one flag's `state`, `variants`, `defaultVariant` and `targeting`, taken together.
- **Variant**: a named value of a flag, such as `"50%": 0.5`. The default variant is the one served when no targeting rule applies.
- **`service.version`**: a resource attribute, shared by all spans of one service instance, that names its version.

## SNAP — Snapshots
1. `POST /snapshot` with `Content-Type: application/json` and a body of at most 64 KiB SHALL write a bundle of the current recording and keep recording. The body is read and ignored, so an alert webhook can call it. Any other content type SHALL get `415`.
2. The file SHALL be written next to `--out` as `<stem>.snapshot-<unix secs>-<n>.autopsy`, where `<stem>` is the `--out` file name without `.autopsy` and `n` counts snapshots in this run (1, 2, ...). The request SHALL NOT choose the path.
3. The bundle SHALL be built exactly like the Ctrl-C export (complete buckets only, all changes) and SHALL NOT change any recorded statistic.
4. The request SHALL travel through the same bounded queue as spans: a full queue SHALL give `503` with `Retry-After: 1`.
5. Only one snapshot at a time: a request while another is being written SHALL get `409`. At most `max_snapshots` (default 50) per run; after that, `409`.
6. Nothing recorded yet SHALL give `409` with the export's message. A write failure SHALL give `500`.
7. Success SHALL return `200` and JSON `{ "path", "window_start", "window_end", "buckets", "changes" }`. `GET /status` SHALL show `snapshots_written`.
8. Encoding and writing the file SHALL NOT run on the async worker threads.

## FLAG — Flag watcher
1. `record --flags FILE` SHALL read and parse FILE at start. If it cannot, the recorder SHALL refuse to start with a clear message.
2. After that, it SHALL re-read FILE once per second. A read or parse failure (for example a half-written file) SHALL skip that tick, add 1 to `flag_read_errors`, and change nothing.
3. Limits: the file is at most 1 MiB (reading stops at 1 MiB + 1 byte), at most 1000 flags, keys at most 100 bytes. Over a limit, that tick counts as a read error.
4. The first successful read is the starting point and SHALL create no change.
5. Each later difference in one flag's setting SHALL become one change with `kind: feature_flag` and `source: flag_watcher`. Description, cut to 200 bytes:
   - default variant changed: `"<key>: <old> -> <new>"` (example `"paymentFailure: off -> 50%"`);
   - otherwise state changed: `"<key>: state ENABLED -> DISABLED"`;
   - otherwise: `"<key>: targeting changed"` (or `"variants changed"`);
   - new flag: `"<key>: added"`; flag gone: `"<key>: removed"`.
6. Services SHALL come from the flag's `metadata.services` (a comma-separated string) if present, else from `--flag-services FILE` (a JSON object mapping flag key to a list of service names). With neither, the change SHALL be skipped, counted in `flag_changes_no_service`, and a warning printed once per flag.
7. Revert: let the new change move flag k to setting S. If an earlier recorded change C of flag k started from S and is not undone yet, the new change SHALL set `reverts: C` (the latest such C). Its time SHALL be at least C's time + 1 s, because a revert must be strictly later than its target.
8. Changes SHALL go through the same bounded queue and the same `add_change` rules as `POST /changes`. If the queue has no room for 2 s, that flag's change SHALL be tried again on the next tick. Once a change is in the queue, the watcher SHALL wait for the answer and never send it again. So a change is never lost and never recorded twice.

## CHG — Fix to `POST /changes` (found while designing)
1. Today the handler answers `503` when the aggregator has not replied within 2 s, although the change is already queued and will be recorded. A client that retries on 503 then records it twice. After the change is queued, the handler SHALL wait for the answer without that timeout. The wait is still bounded, because the queue holds at most 32 messages ahead of it.
9. `GET /status` SHALL show `flag_reads`, `flag_read_errors`, `flag_changes_sent`, `flag_changes_no_service`.

## DEP — Deploys from `service.version`
1. The converter SHALL read the resource attribute `service.version` when it is a non-empty string of at most 32 bytes. Otherwise the span has no version; a longer value SHALL be counted as `versions_too_long`.
2. For every accepted span with a version, the aggregator SHALL keep the earliest end time per (service, version). At most `max_versions_per_service` (default 16) versions per service; spans with further versions still count as usual, but their version is ignored and counted as `versions_cap`.
3. At export (Ctrl-C and snapshot), for each service, versions sorted by (earliest time, version text): the first is the starting version and is not a change. Each later version SHALL become a change with `kind: deploy`, `source: trace_version`, `services: [service]`, time = its earliest time, description `"<service>: <previous version> -> <this version>"`, id `dep-<n>` with n counted in (time, service, version) order.
4. `POST /changes` SHALL refuse an id starting with `dep-` and `source: trace_version` with `400`, so recorded and derived changes cannot collide.
5. Derived changes SHALL only fill the room left under the bundle limit of 1000 changes. Extra ones (latest first) SHALL be dropped and counted as `deploys_dropped`. An export SHALL never fail because of derived changes.
6. The derived changes SHALL NOT depend on the order or batching in which the same spans arrive, when no cap is reached.

## SRC — Where a change came from
1. `ChangeEvent` SHALL get an optional `source`: `manual`, `flag_watcher` or `trace_version`. Absent means unknown (every bundle written so far). It SHALL be left out of the JSON when absent, so older bundles, the samples and the golden files stay byte-identical, and the format version stays 1.
2. `POST /changes` MAY set `manual` or `flag_watcher`.
3. `web/src/types.ts` SHALL mirror the field.

## Bounds added (rule 4 of `tech.md`)
| Structure | Cap | When full |
|---|---|---|
| Snapshots per run | 50 | `409` |
| Snapshots at the same time | 1 | `409` |
| `/snapshot` body | 64 KiB | `413` |
| Flag file | 1 MiB, 1000 flags | the tick is a read error |
| Flag history (recorded flag changes) | at most the recorder's change cap (1000) | follows the change cap |
| Versions per service | 16 (64 services, so at most 1024 entries) | version ignored, `versions_cap` |
| Derived deploy changes | room left under 1000 changes | dropped, `deploys_dropped` |
