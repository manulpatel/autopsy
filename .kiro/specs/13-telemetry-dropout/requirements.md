# Requirements: 13 — Telling a telemetry dropout from an outage

## Introduction
In a real recording (2026-12-02, the viewer's first sample) the engine reported `quote`
as the first service to break, 3.5 minutes before the injected payment fault. Its own
container log showed it answered every request: its spans had stopped reaching the
recorder, not its work. From the callee's own spans, "the service went quiet" and "its
telemetry went quiet" look the same. The caller's CLIENT spans are a second,
independent view of the same calls (measured on the demo: `server.address` names the
callee, for example `shipping -> quote`, `checkout -> email`, `frontend -> cart`).

## CLIENT — recording the callers' view
1. For a CLIENT span the recorder SHALL read `server.address`, cut a `:port` suffix,
   and keep it as the callee when it is a non-empty name of at most 128 bytes.
2. The aggregator SHALL count such spans per (bucket, caller, callee), with the same
   statistics as edges, capped at `max_edges` keys, evicted with the other buckets.
   Counters: `client_calls_recorded`, `client_calls_cap`; size: `client_call_entries`.
3. At export, only calls to services that sent spans of their own SHALL be written (a
   database host or an IP address is not a traced service).
4. The bundle SHALL carry them in an optional `client_calls` list, validated like
   `edges`. An empty list SHALL NOT be written, so older bundles, the samples and the
   golden files stay byte-identical; the format version stays 1.

## DROPOUT — reading it
1. Before any other reading of a silent service, the engine SHALL compare its callers'
   calls to it in the normal period with those after its onset.
2. It SHALL be a telemetry dropout, not a fault site and not a candidate (also not in
   the call-cycle fallback), when the normal period has at least
   `MIN_BASELINE_REQUESTS` caller-side calls, the calls after the onset are at least
   half of the normal rate (`DROPOUT_KEEP_DEN` = 2), and their error rate is less than
   `MIN_ERROR_JUMP_PM` above normal.
3. The report SHALL carry a note with the numbers (calls a bucket before and after, and
   how many fail).
4. Bundles without caller-side calls SHALL be analysed exactly as before.
