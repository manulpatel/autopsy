// Pure maths for the error-rate chart (case view and landing-page replay).
// No React and no WebAssembly here, so everything is unit-tested in chart.test.ts.
import { clock, healthOf, percent, readable, type Health } from './graph';
import type { Report } from './types';

/** One 10-second bucket of one service. */
export interface Bar {
  bucket: number;
  /** Errors per 1000 requests, or null when the bucket has no requests. */
  rate: number | null;
  health: Health;
}

/**
 * Turn an error-rate series (from `seriesOf`) into bars.
 *
 * `normal` is the service's error rate before the incident (per mille), used by
 * `healthOf` exactly as the service map uses it, so a red bar and a red node agree.
 */
export function bars(points: { bucket: number; rate: number | null }[], normal: number | null): Bar[] {
  return points.map((p) => ({ bucket: p.bucket, rate: p.rate, health: healthOf(p.rate, normal) }));
}

/** One drawn rectangle. `h` is 0 for a 0% bucket: nothing is drawn that the data does not hold. */
export interface Rect {
  x: number;
  y: number;
  w: number;
  h: number;
  health: Health;
  /** True when the bucket has no requests (drawn as a gap, not as 0%). */
  empty: boolean;
}

const r1 = (v: number) => Math.round(v * 10) / 10;

/**
 * Bars on a fixed 0 to 100% scale between `top` and `bottom`.
 *
 * Fixed, not scaled to the peak, so two services can be compared by eye and a 2% wobble
 * never looks like an outage. Each bar is the bucket's width minus a 1 px gap (when there
 * is room for one).
 */
export function barRects(all: Bar[], width: number, top: number, bottom: number): Rect[] {
  const n = Math.max(1, all.length);
  const slot = width / n;
  const gap = slot >= 3 ? 1 : 0;
  const plot = Math.max(0, bottom - top);
  return all.map((b, i) => {
    const h = b.rate === null ? 0 : (Math.min(1000, b.rate) / 1000) * plot;
    return {
      x: r1(i * slot),
      y: r1(bottom - h),
      w: r1(Math.max(0, slot - gap)),
      h: r1(h),
      health: b.health,
      empty: b.rate === null,
    };
  });
}

/** Index of the bar with the highest rate (the first one on a tie), or null if none has data. */
export function peakIndex(all: Bar[]): number | null {
  let best: number | null = null;
  all.forEach((b, i) => {
    if (b.rate === null) return;
    const top = best === null ? null : all[best]?.rate ?? null;
    if (top === null || b.rate > top) best = i;
  });
  return best;
}

/** The text alternative of the chart, built from the same numbers it draws. */
export function summary(service: string, all: Bar[], normal: number | null, onset: number | null): string {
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

/** What the landing-page replay centres on. */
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
 * Why not simply the first site: a site whose spans stopped (a telemetry dropout) can
 * come first in time, while the engine's cause belongs to a later site.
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

/** One sentence that says what the drawing shows, built from the report. */
export function heroCaption(report: Report): string {
  const f = focusOf(report);
  if (!f || report.incident_onset === null) return 'No incident detected in this recording.';
  const when = f.onset === null ? '' : ` at ${clock(f.onset)} UTC`;
  const cause = f.suspect ? ` Most likely cause: ${f.suspect.change}, ${readable(f.suspect.description)}.` : ' No change qualifies as the cause.';
  const others =
    f.others > 0 ? ` The engine also flagged ${f.others} more service${f.others === 1 ? '' : 's'}.` : '';
  return `${f.service} broke${when}.${cause}${others}`;
}
