import type { BundleJson, Report } from './types';

/**
 * The incident as a spectrogram: one row per service, one column per 10-second bucket,
 * each cell's level computed from that service's error rate in that bucket. Fixed scale:
 * the same rate always gets the same level, in every recording. Nothing is smoothed or
 * interpolated; a bucket without requests is `null` and is drawn as a gap.
 */
export type Level = 0 | 1 | 2 | 3 | 4 | 5;

/** Upper bounds (per mille, exclusive) of levels 0..4; level 5 is everything from 600. */
export const LEVEL_BOUNDS = [1, 50, 150, 300, 600] as const;

export function levelOf(perMille: number | null): Level | null {
  if (perMille === null) return null;
  const i = LEVEL_BOUNDS.findIndex((bound) => perMille < bound);
  if (i >= 0) return i as Level;
  return 5;
}

export interface SpectrumRow {
  service: string;
  root: boolean;
  anomalous: boolean;
  /** Error rate per mille per bucket, `null` when the bucket had no requests. */
  rates: (number | null)[];
}

export interface Spectrum {
  start: number;
  buckets: number;
  rows: SpectrumRow[];
  /** Change events inside the window, as bucket indexes. */
  changes: { id: string; index: number; suspect: boolean; undo: boolean }[];
  onsetIndex: number | null;
}

/** Rows: root candidates first, then other anomalous services, then the rest; ties by name. */
export function spectrumOf(bundle: BundleJson, report: Report): Spectrum {
  const start = bundle.window.start;
  const buckets = Math.max(1, Math.round((bundle.window.end - start) / 10));
  const names = new Set<string>(bundle.series.map((s) => s.service));
  for (const s of report.services) names.add(s.service);
  const status = new Map(report.services.map((s) => [s.service, s]));
  const roots = new Set(report.root_candidates);

  const cells = new Map<string, (number | null)[]>();
  for (const n of names) cells.set(n, new Array<number | null>(buckets).fill(null));
  for (const s of bundle.series) {
    const i = Math.round((s.bucket - start) / 10);
    const row = cells.get(s.service);
    if (!row || i < 0 || i >= buckets || s.stats.count === 0) continue;
    row[i] = Math.floor((s.stats.errors * 1000) / s.stats.count);
  }

  const rank = (n: string) => (roots.has(n) ? 0 : status.get(n)?.status === 'anomalous' ? 1 : 2);
  const rows = [...names]
    .sort((a, b) => rank(a) - rank(b) || a.localeCompare(b))
    .map((service) => ({
      service,
      root: roots.has(service),
      anomalous: status.get(service)?.status === 'anomalous',
      rates: cells.get(service) ?? [],
    }));

  const suspect = report.ranking[0]?.change ?? null;
  const changes = bundle.changes
    .map((c) => ({ id: c.id, index: Math.floor((c.at_unix_secs - start) / 10), suspect: c.id === suspect, undo: c.reverts !== undefined }))
    .filter((c) => c.index >= 0 && c.index < buckets)
    .sort((a, b) => a.index - b.index || a.id.localeCompare(b.id));

  const onsetIndex = report.incident_onset === null ? null : Math.round((report.incident_onset - start) / 10);
  return { start, buckets, rows, changes, onsetIndex };
}

/** "5 min 40 s", "2 min", "50 s". */
export function durationText(secs: number): string {
  const m = Math.floor(secs / 60);
  const s = Math.round(secs % 60);
  if (m === 0) return `${s} s`;
  return s === 0 ? `${m} min` : `${m} min ${s} s`;
}

/** The facts on a case card, all counted from the recording itself. */
export function factsOf(bundle: BundleJson, report: Report): { services: number; duration: string; changes: number } {
  const names = new Set<string>(bundle.series.map((x) => x.service));
  for (const x of report.services) names.add(x.service);
  return { services: names.size, duration: durationText(bundle.window.end - bundle.window.start), changes: bundle.changes.length };
}
