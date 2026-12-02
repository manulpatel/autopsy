# Requirements: 12 — A service that goes quiet because of something upstream is a consequence

## Introduction
On the real OpenTelemetry Demo recordings (2026-12-01 and 2026-12-02), most false fault
sites were services that went quiet (requests under a quarter of normal) only because
the work upstream of them stopped: the Kafka consumers `accounting` and
`fraud-detection` when checkout stopped placing orders, and `email` behind a quiet
checkout. Before this spec a silent service was a consequence only when a DIRECT caller
was failing loudly. In the recordings the consumers had no visible caller at all (no
edge from the producer was recorded), and chains of silence had a quiet caller, not a
loud one.

## QUIET
1. A silent service SHALL be a consequence, not a fault site, when a service upstream
   of it is anomalous and not silent. Upstream means its callers, found by walking up
   through callers that are themselves anomalous (each service visited once).
2. A healthy caller SHALL stop the walk: it still sends its normal work, so nothing
   above it explains the silence below.
3. A silent service with NO visible caller SHALL be a consequence when another service
   that is anomalous and not silent had its onset at or before the silent service's
   onset. Otherwise it SHALL stay a fault site (a consumer that dies first is the cause).
4. Each consequence SHALL get a note that names the upstream service and says which
   rule applied.
5. Nothing else in detection or ranking SHALL change.

## Measured (fault sites against the answers written before the runs)
| Data | Before | After |
|---|---|---|
| 100 users (development) | 17 of 29 real, 24 false | 17 of 29 real, 16 false |
| 400 users (not used for tuning) | 21 of 31 real, 53 false | 21 of 31 real, 38 false |
