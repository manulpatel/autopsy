// Pure helpers for drawing the service graph and the timeline.
// No React and no WebAssembly in here, so they are easy to unit-test.
import type { BundleJson, FaultSite, Report, RevertEvidence } from './types';

export interface NodePos {
  name: string;
  x: number;
  y: number;
}

export interface Layout {
  nodes: NodePos[];
  edges: { from: string; to: string }[];
  width: number;
  height: number;
}

export const NODE_W = 140;
export const NODE_H = 40;
// Gaps chosen so the 17-service demo fits about 1000 x 560 units: drawn 900 px wide, the
// 12-unit node text stays about 11 px.
const COL_GAP = 196;
const ROW_GAP = 56;
const PAD = 16;

/** Unique, sorted caller -> callee pairs. */
export function uniqueEdges(bundle: BundleJson): { from: string; to: string }[] {
  const seen = new Set<string>();
  const out: { from: string; to: string }[] = [];
  for (const e of bundle.edges) {
    const key = `${e.edge.caller}\u0000${e.edge.callee}`;
    if (!seen.has(key)) {
      seen.add(key);
      out.push({ from: e.edge.caller, to: e.edge.callee });
    }
  }
  return out.sort((a, b) => a.from.localeCompare(b.from) || a.to.localeCompare(b.to));
}

/** Column of each service: the longest call chain leading to it.
 *  Runs at most one round per service, so call cycles cannot loop forever. */
export function depths(
  services: string[],
  edges: { from: string; to: string }[],
): Map<string, number> {
  const depth = new Map<string, number>(services.map((s) => [s, 0]));
  for (let round = 0; round < services.length; round++) {
    let changed = false;
    for (const e of edges) {
      const next = (depth.get(e.from) ?? 0) + 1;
      if (next < services.length && next > (depth.get(e.to) ?? 0)) {
        depth.set(e.to, next);
        changed = true;
      }
    }
    if (!changed) break;
  }
  return depth;
}

export function layout(bundle: BundleJson): Layout {
  const services = [...new Set(bundle.series.map((s) => s.service))].sort();
  const edges = uniqueEdges(bundle).filter(
    (e) => services.includes(e.from) && services.includes(e.to),
  );
  const depth = depths(services, edges);

  const columns = new Map<number, string[]>();
  for (const s of services) {
    const d = depth.get(s) ?? 0;
    columns.set(d, [...(columns.get(d) ?? []), s]);
  }
  const tallest = Math.max(1, ...[...columns.values()].map((c) => c.length));
  const height = PAD * 2 + (tallest - 1) * ROW_GAP + NODE_H;
  const maxDepth = Math.max(0, ...columns.keys());

  const nodes: NodePos[] = [];
  for (const [d, names] of columns) {
    const colHeight = (names.length - 1) * ROW_GAP + NODE_H;
    const top = (height - colHeight) / 2;
    names.forEach((name, i) => {
      nodes.push({ name, x: PAD + d * COL_GAP, y: top + i * ROW_GAP });
    });
  }
  return { nodes, edges, width: PAD * 2 + maxDepth * COL_GAP + NODE_W, height };
}

export type Health = 'unknown' | 'ok' | 'warn' | 'bad';

/** Error rate (per mille) of one service in one bucket, or null if no data. */
export function errorRateAt(bundle: BundleJson, service: string, bucket: number): number | null {
  const entry = bundle.series.find((s) => s.service === service && s.bucket === bucket);
  if (!entry || entry.stats.count === 0) return null;
  return Math.floor((entry.stats.errors * 1000) / entry.stats.count);
}

/** Compare a bucket's error rate with the service's normal rate. */
export function healthOf(rate: number | null, normal: number | null): Health {
  if (rate === null) return 'unknown';
  const base = normal ?? 0;
  if (rate >= base + 150) return 'bad';
  if (rate >= base + 60) return 'warn';
  return 'ok';
}

/** Error rate for every bucket of the window, for the sparkline. */
export function seriesOf(
  bundle: BundleJson,
  service: string,
): { bucket: number; rate: number | null }[] {
  const byBucket = new Map<number, number>();
  for (const s of bundle.series) {
    if (s.service === service && s.stats.count > 0) {
      byBucket.set(s.bucket, Math.floor((s.stats.errors * 1000) / s.stats.count));
    }
  }
  const out: { bucket: number; rate: number | null }[] = [];
  for (let b = bundle.window.start; b < bundle.window.end; b += 10) {
    out.push({ bucket: b, rate: byBucket.get(b) ?? null });
  }
  return out;
}

export function percent(perMille: number | null): string {
  return perMille === null ? '-' : `${Math.floor(perMille / 10)}.${perMille % 10}%`;
}

/** HH:MM:SS in UTC. */
export function clock(unixSecs: number): string {
  return new Date(unixSecs * 1000).toISOString().slice(11, 19);
}

export function micros(us: number | null): string {
  if (us === null) return '-';
  return us >= 1000 ? `${(us / 1000).toFixed(1)} ms` : `${us} µs`;
}

/** "Recovered 99.7%": the revert evidence as a short sentence, or null if there is none to show. */
export function revertText(e: RevertEvidence): string | null {
  if (e.status === 'no_revert') return null;
  const by = e.reverted_by ?? 'a later change';
  if (e.status === 'no_data') return `Undone by ${by}, but there is too little data around it to tell.`;
  const from = percent(e.before_per_mille);
  const to = percent(e.after_per_mille);
  const share = e.recovery_per_mille === null ? '' : ` (${percent(e.recovery_per_mille)} of the fault went away)`;
  const verdict =
    e.status === 'confirmed' ? 'recovered' : e.status === 'partial' ? 'partly recovered' : 'did not recover';
  return `Undone by ${by}: error rate ${from} → ${to}, ${verdict}${share}. This can be a coincidence.`;
}

/** The sites in the order the viewer groups them, only when there are at least two. */
export function groupedSites(report: Report): FaultSite[] | null {
  return report.sites.length >= 2 ? report.sites : null;
}

/**
 * Engine and bundle text, made easier to read: `unix 1796231430` gains its clock time
 * (`17:10:30 UTC (unix 1796231430)`), and ` -> ` becomes ` → `.
 *
 * Only for text the engine or the bundle wrote. Never apply it to an AI sentence: the
 * wording check compares that sentence as written.
 */
export function readable(text: string): string {
  return text
    .replace(/\bunix (?:time )?(\d{9,11})\b/g, (_, secs: string) => `${clock(Number(secs))} UTC (unix ${secs})`)
    .replace(/ -> /g, ' → ');
}
