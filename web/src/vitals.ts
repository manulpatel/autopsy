// Pure maths for the vital-signs (heartbeat) line and for the landing-page specimen.
// No React and no WebAssembly here, so everything is unit-tested in vitals.test.ts.
import { clock, healthOf, percent, type Health } from './graph';
import type { Report } from './types';

/** One heartbeat: one 10-second bucket of one service. */
export interface Beat {
  bucket: number;
  /** Errors per 1000 requests, or null when the bucket has no requests. */
  rate: number | null;
  health: Health;
  /** Spike height from 0 to 1. 0 means no data (a flat line). */
  amp: number;
  /** -1..1, only for bad beats: makes them ragged. Computed from the index, never random. */
  jitter: number;
}

/** A small spike for 0% so a healthy service still visibly beats. */
const AMP_FLOOR = 0.12;

/**
 * Turn an error-rate series (from `seriesOf`) into beats.
 *
 * `normal` is the service's error rate before the incident (per mille), used by
 * `healthOf` exactly as the service map uses it, so a red beat and a red node agree.
 */
export function beats(points: { bucket: number; rate: number | null }[], normal: number | null): Beat[] {
  // At least 10% as the scale top, so a 1% wobble does not fill the whole height.
  let peak = 100;
  for (const p of points) peak = Math.max(peak, p.rate ?? 0);
  return points.map((p, i) => {
    const health = healthOf(p.rate, normal);
    const amp = p.rate === null ? 0 : AMP_FLOOR + (1 - AMP_FLOOR) * Math.min(1, p.rate / peak);
    // (i * 37) % 11 walks 0..10 in a scrambled order; minus 5, over 5, gives -1..1.
    const jitter = health === 'bad' ? (((i * 37) % 11) - 5) / 5 : 0;
    return { bucket: p.bucket, rate: p.rate, health, amp, jitter };
  });
}

const r1 = (v: number) => Math.round(v * 10) / 10;

/**
 * SVG path of the beats for which `keep` is true, each beat `width / n` wide.
 *
 * A run of kept beats is one continuous sub-path; a gap starts a new `M`. Beats with
 * no data are drawn flat (the caller draws those dashed, with `keep = b.rate === null`).
 */
export function beatPath(all: Beat[], width: number, height: number, keep: (b: Beat) => boolean): string {
  const n = Math.max(1, all.length);
  const w = width / n;
  const mid = height / 2;
  const parts: string[] = [];
  let open = false;
  all.forEach((b, i) => {
    if (!keep(b)) {
      open = false;
      return;
    }
    const x = i * w;
    const pt = (fx: number, y: number) => `${r1(x + fx * w)},${r1(y)}`;
    parts.push(`${open ? 'L' : 'M'}${pt(0, mid)}`);
    open = true;
    if (b.rate === null) {
      parts.push(`L${pt(1, mid)}`);
      return;
    }
    const r = mid - b.amp * 0.42 * height + b.jitter * 0.06 * height;
    const s = mid + b.amp * 0.24 * height;
    parts.push(
      `L${pt(0.3, mid)}`,
      `L${pt(0.38, mid - 0.06 * height)}`, // P wave
      `L${pt(0.44, mid)}`,
      `L${pt(0.47, mid + 0.04 * height)}`, // Q
      `L${pt(0.5, r)}`, // R spike: the error rate
      `L${pt(0.54, s)}`, // S
      `L${pt(0.6, mid)}`,
      `L${pt(0.75, mid - 0.08 * height)}`, // T wave
      `L${pt(0.85, mid)}`,
      `L${pt(1, mid)}`,
    );
  });
  return parts.join(' ');
}

/** Index of the beat with the highest rate (the first one on a tie), or null if none has data. */
export function peakIndex(all: Beat[]): number | null {
  let best: number | null = null;
  all.forEach((b, i) => {
    if (b.rate === null) return;
    const top = best === null ? null : all[best]?.rate ?? null;
    if (top === null || b.rate > top) best = i;
  });
  return best;
}

/** The text alternative of the line, built from the same numbers it draws. */
export function summary(service: string, all: Beat[], normal: number | null, onset: number | null): string {
  const p = peakIndex(all);
  const peak = p === null ? undefined : all[p];
  if (!peak || peak.rate === null) return `${service}: no requests recorded.`;
  const parts = [
    `${service} error rate: normal ${percent(normal ?? 0)}`,
    `peak ${percent(peak.rate)} at ${clock(peak.bucket)} UTC`,
  ];
  if (onset !== null) parts.push(`onset ${clock(onset)} UTC`);
  return `${parts.join(', ')}.`;
}

/** What the landing-page specimen centres on. */
export interface Focus {
  service: string;
  onset: number | null;
  suspect: { change: string; description: string } | null;
  /** Other services the engine also flagged as breaking on their own. */
  others: number;
}

/**
 * The fault site the engine found a cause for: the site whose top suspect scores
 * highest (ties: earlier onset, then name). Without any suspect, the first site; without
 * sites, the first root candidate with the overall top-ranked change.
 *
 * Why not simply the first site: on the real recording the first site is a service
 * whose spans stopped (a telemetry dropout the older bundle cannot tell apart), while
 * the engine's cause, the payment flag, belongs to a later site.
 */
export function focusOf(report: Report): Focus | null {
  const sites = [...report.sites].sort((a, b) => {
    const sa = a.suspects[0]?.score ?? -1;
    const sb = b.suspects[0]?.score ?? -1;
    return sb - sa || a.onset - b.onset || a.service.localeCompare(b.service);
  });
  const site = sites[0];
  if (site) {
    const top = site.suspects[0];
    return {
      service: site.service,
      onset: site.onset,
      suspect: top ? { change: top.change, description: top.description } : null,
      others: report.sites.length - 1,
    };
  }
  const service = report.root_candidates[0] ?? report.services[0]?.service;
  if (!service) return null;
  const top = report.ranking[0];
  return {
    service,
    onset: report.incident_onset,
    suspect: top ? { change: top.change, description: top.description } : null,
    others: Math.max(0, report.root_candidates.length - 1),
  };
}
