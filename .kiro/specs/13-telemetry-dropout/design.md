# Design: 13 — Telemetry dropout

## How it works
```
CLIENT span (caller's view) --server.address--> peer
   aggregator: client_calls[(bucket, caller, peer)] += 1   (cap: max_edges keys)
   export: keep peers that are recorded services -> bundle.client_calls (optional)
engine, for each silent service S:
   callers' calls to S: normal period vs after S's onset
   still at least half the rate, and not failing more -> telemetry dropout (note)
   else -> spec 12 reading (upstream explains it, or S is a fault site)
```

## What breaks if done naively
| Naive version | What happens |
|---|---|
| Count CLIENT spans as edges | Every call counted twice (once per side) |
| Trust any caller view | One call a bucket "explains" an outage away; hence the 20-call minimum |
| Ignore the callers' errors | A dead service that callers still TRY to reach (and fail) would be called "telemetry only" |
| Write `client_calls: []` always | Every old sample and golden file changes for nothing |
| Keep calls to any address | Database hosts and IP addresses become fake services |

## Decisions
| Decision | Alternatives | Why | What breaks if naive |
|---|---|---|---|
| `server.address` as the callee | `peer.service`, `rpc.service`, URL parsing | Present on every client span seen on the demo, and equal to the service name there | Fewer calls matched |
| Filter to recorded services at export, not at ingest | Drop at ingest | The callee may simply not have sent a span yet | Early calls lost |
| Half the normal rate | Any calls at all | Load changes; a real outage often leaves a trickle of retries | A trickle of retries explains an outage away |

## Tests
Engine (`analysis.rs`, `real_traffic`): callers still served gives a dropout and no site;
callers stopped calling, it stays a fault site; callers' calls fail, it stays; too few
caller-side calls explain nothing. Recorder: a client span to a traced service is
exported, one to a database host is not, a self-call is not a call; `server.address`
parsing (port cut, empty, too long, not text). Mutation check: turning the rule off
fails the dropout test.

## Limits
- Services whose clients do not set `server.address`, or set an address that is not the
  service name (an IP, a load balancer), get no caller view.
- A caller view is itself telemetry: if caller and callee lose telemetry together, this
  cannot help.
