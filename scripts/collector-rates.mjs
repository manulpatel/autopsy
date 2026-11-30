#!/usr/bin/env node
// How many spans does the demo's collector accept, send to Jaeger, send to Autopsy,
// and drop on the way to Autopsy? Reads the collector's own counters from the
// demo's Prometheus (the collector exports them there).
//
//   node scripts/collector-rates.mjs [seconds=60]
//
// Why this exists: on 2026-11-30 the collector's `enqueue_failed_spans` counter for
// our exporter was 177,560 against 422,196 sent. Our config was dropping data, and
// only this counter said so. A recorder that silently receives a fraction of the
// traffic produces thin baselines that look like real data.
const PROM = process.env.PROM ?? 'http://localhost:9090';
const seconds = Number(process.argv[2] ?? 60);

async function query(expr) {
  const url = `${PROM}/api/v1/query?query=${encodeURIComponent(expr)}`;
  const r = await fetch(url, { signal: AbortSignal.timeout(8000) });
  const body = await r.json();
  if (body.status !== 'success') throw new Error(`prometheus: ${JSON.stringify(body)}`);
  return body.data.result.reduce((sum, row) => sum + Number(row.value[1]), 0);
}

const metrics = {
  accepted: 'sum(otelcol_receiver_accepted_spans_total)',
  refused: 'sum(otelcol_receiver_refused_spans_total)',
  jaeger: 'sum(otelcol_exporter_sent_spans_total{exporter="otlp_grpc/jaeger"})',
  autopsy: 'sum(otelcol_exporter_sent_spans_total{exporter="otlp_http/autopsy"})',
  dropped: 'sum(otelcol_exporter_enqueue_failed_spans_total{exporter="otlp_http/autopsy"})',
  failed: 'sum(otelcol_exporter_send_failed_spans_total{exporter="otlp_http/autopsy"})',
};

async function snapshot() {
  const out = {};
  for (const [name, expr] of Object.entries(metrics)) out[name] = await query(expr);
  return out;
}

const a = await snapshot();
await new Promise((r) => setTimeout(r, seconds * 1000));
const b = await snapshot();
const d = Object.fromEntries(Object.keys(a).map((k) => [k, b[k] - a[k]]));
const rate = (v) => (v / seconds).toFixed(0).padStart(6);
console.log(`over ${seconds} s, spans per second:`);
console.log(`  accepted by the collector   ${rate(d.accepted)}`);
console.log(`  refused at the receiver     ${rate(d.refused)}`);
console.log(`  sent to Jaeger              ${rate(d.jaeger)}`);
console.log(`  sent to Autopsy             ${rate(d.autopsy)}`);
console.log(`  dropped, queue full         ${rate(d.dropped)}`);
console.log(`  send failed (will retry)    ${rate(d.failed)}`);
const offered = d.autopsy + d.dropped;
if (offered > 0) console.log(`Autopsy lost ${((100 * d.dropped) / offered).toFixed(1)}% of what was offered to it.`);
