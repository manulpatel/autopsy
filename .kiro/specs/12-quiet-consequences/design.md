# Design: 12 — Quiet consequences

## How it works
`quiet_reason` in `crates/autopsy-core/src/analysis.rs` runs for every service whose
signal is `TrafficDrop`:
1. If the service has visible callers: breadth-first walk up the callers. A loud
   (anomalous, not silent) caller explains the silence (`FailingUpstream`). A silent
   caller is walked through. A healthy caller is not.
2. If it has no visible caller: the earliest loud service whose onset is at or before
   this service's onset explains it (`NoVisibleCaller`).
3. Otherwise the service stays a fault site.

## What breaks if done naively
| Naive version | What happens |
|---|---|
| Any silent service is a consequence | A consumer that leaves its group (the demo's `kafkaConsumerDead`) is never found |
| Walk through healthy callers too | Any failure anywhere upstream explains every silence below, even when the work kept arriving |
| No-caller rule without the time order | A consumer that dies FIRST is blamed on a service that broke later because of it |
| Walk without a visited set | A call cycle loops forever |

## Decisions
| Decision | Alternatives | Why | What breaks if naive |
|---|---|---|---|
| Fix the reading in the engine | Fix the missing Kafka edge in the recorder first | The recorder fix needs raw spans from the demo to debug; the engine rule also covers any service whose caller is not traced | Wait for a recorder fix that may not cover other cases |
| Time order for services with no visible caller | Any loud service explains it | Keeps "the consumer died first" as a cause | Real silent faults hidden |
| A note per consequence | Silently drop the site | The reader sees why a quiet service is not blamed | Hidden reasoning |

## Properties and tests
Unit tests (`analysis.rs`, `mod quiet`): a chain of silence is explained by the loud
service above it; a healthy caller stops the walk; a consumer with no visible caller is
explained by an earlier break; one that goes quiet first stays a fault site; a lone
silent service stays a fault site; a cycle of silent services ends. Mutation check:
removing the time order makes "goes quiet first" fail.

## Root cause of the missing Kafka edges (found and fixed 2026-12-02)
Raw spans (`crates/autopsy-recorder/examples/span_dump.rs`): the consumers' spans HAVE a
parent, a local span of their own new trace, and a link to the producer. The recorder
used the parent first, so no edge to the producer existed. It now uses the link for
every CONSUMER span that has one. The engine rule stays: real systems always have some
caller that is not traced.
