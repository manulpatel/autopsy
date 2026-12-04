---
inclusion: always
---

# Product: Autopsy — a flight recorder for microservice incidents

## One-line pitch
Turn an incident into a file you can hand to anyone, and the file explains itself.

## The problem
During a cascading microservice failure, the evidence is scattered: traces in a
tracing UI, deploys in GitHub, config changes in a feature-flag service. A week
later it is gone and the postmortem is written from memory. Sharing the
evidence usually means giving someone access to production.

## What Autopsy does
1. **Records** OpenTelemetry traces (OTLP/HTTP) plus change events (flag flips,
   deploys) on the user's machine or next to a service.
2. **Attributes** the incident to a specific change with deterministic,
   checkable evidence: anomaly start time, change time, before/after numbers,
   example trace IDs.
3. **Exports** a small, versioned `.autopsy` bundle.
4. **Replays** the bundle on a static website. The same Rust engine runs in the
   browser as WebAssembly. No server, no production access.

## The AI layer: checked claims
Pitch: **AI incident postmortems where every claim is checked against the evidence.**
1. The Rust engine finds the evidence deterministically (ranking, numbers).
2. An AI agent (Kiro, via the Autopsy MCP server) investigates and writes the
   postmortem as **structured claims** (service, metric, before/after, change id).
3. The Rust engine **checks each claim against the bundle**, also in the browser
   (WASM). Each claim is `supported`, `contradicted` or `unverifiable`.
4. The AI postmortem is generated once on the user's machine and can be stored in
   the bundle (`attach`); the shipped samples keep it in a file next to the bundle.
   The public static site only checks it. No API key, no server.
- The AI never decides the ranking and never counts as evidence by itself.
- Only Kiro (through MCP) is used as the LLM. No separate API key.
- Optional extras, not built: a small benchmark of agent accuracy with/without
  Autopsy tools. The "AI agent stuck in a loop" incident (OTel Demo flags
  `aiRunawayAgent`, `aiSlowResponse`) was cut: it needs rate signals first.

## What Autopsy is NOT (keep the claims honest)
- Not a live monitoring dashboard or a replacement for a full monitoring platform.
- The ranking is deterministic. AI text is never trusted without a check.
- "Exclude this change" re-ranks suspects. It is NOT a counterfactual simulation.
- Attribution is a ranked hypothesis with evidence, not proof of causation.

## Signal scope
- **Traces only** are ingested (OTLP/HTTP `/v1/traces`). RED stats are derived
  from spans.
- **Metrics** (e.g. memory, queue lag) were a stretch task and are now dropped (see
  below). **Logs** are out of scope.
- Known blind spot to document: memory leaks and queue lag are mostly metric
  signals, so a traces-only build sees them weakly.

## Cut / future scope (do NOT build unless asked)
- Metrics ingestion (dropped), logs, any live hosted server.
- Free-form AI summaries that are not structured, checkable claims.

## Audience
Backend/SRE engineers writing postmortems, and anyone who needs to share one
incident's evidence without sharing production access.

## Look
Kiroween edition: a spectrum analyser left running under a streetlight on a foggy night. The horror is in the
atmosphere, not in the words; it must still read as a professional tool. The answer and the
evidence come first (`docs/DESIGN.md`).
