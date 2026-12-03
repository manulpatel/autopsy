/// <reference types="node" />
import { readFileSync } from 'node:fs';
import { gunzipSync } from 'node:zlib';
import { describe, expect, it } from 'vitest';
import { seriesOf } from './graph';
import type { BundleJson, FaultSite, Report } from './types';
import { barRects, bars, focusOf, heroCaption, peakIndex, summary } from './chart';

const pts = (rates: (number | null)[]) => rates.map((rate, i) => ({ bucket: 1000 + i * 10, rate }));

describe('bars', () => {
  it('judges each bucket like the service map does', () => {
    const all = bars(pts([0, 100, 200, null]), 0);
    expect(all.map((b) => b.health)).toEqual(['ok', 'warn', 'bad', 'unknown']);
  });
});

describe('barRects', () => {
  it('draws nothing for 0%: no invented height', () => {
    const [r] = barRects(bars(pts([0]), 0), 100, 0, 100);
    expect(r?.h).toBe(0);
    expect(r?.empty).toBe(false);
  });
  it('uses a fixed 0 to 100% scale, not the peak', () => {
    const rs = barRects(bars(pts([20, 500, 1000]), 0), 300, 10, 110);
    expect(rs.map((r) => r.h)).toEqual([2, 50, 100]);
    expect(rs[2]?.y).toBe(10);
  });
  it('marks a bucket without requests as empty', () => {
    const [r] = barRects(bars(pts([null]), 0), 100, 0, 100);
    expect(r).toMatchObject({ h: 0, empty: true, health: 'unknown' });
  });
  it('stays inside the box and leaves a gap between bars', () => {
    const rs = barRects(bars(pts([0, 1000, 999, 1000, null, 0]), 0), 600, 20, 110);
    for (const r of rs) {
      expect(r.x).toBeGreaterThanOrEqual(0);
      expect(r.x + r.w).toBeLessThanOrEqual(600);
      expect(r.y).toBeGreaterThanOrEqual(20);
      expect(r.y + r.h).toBeLessThanOrEqual(110);
      expect(r.w).toBe(99);
    }
  });
});

describe('summary', () => {
  it('names the peak and the onset', () => {
    const all = bars(pts([0, 300, 700, 700]), 0);
    expect(peakIndex(all)).toBe(2);
    expect(summary('payment', all, 0, 1010)).toBe(
      'payment error rate: normal 0.0%, peak 70.0% at 00:17:00 UTC, onset 00:16:50 UTC.',
    );
  });
  it('says so when there is no data at all', () => {
    expect(summary('quote', bars(pts([null, null]), 0), 0, null)).toBe('quote: no requests recorded.');
  });
  it('describes the real recording of the payment fault', () => {
    const file = new URL('../public/samples/real-payment-failure.autopsy', import.meta.url);
    const bundle = JSON.parse(gunzipSync(readFileSync(file)).toString()) as BundleJson;
    const all = bars(seriesOf(bundle, 'payment'), 0);
    expect(summary('payment', all, 0, 1796231430)).toBe(
      'payment error rate: normal 0.0%, peak 70.0% at 17:12:10 UTC, onset 17:10:30 UTC.',
    );
    expect(all.some((b) => b.health === 'bad')).toBe(true);
  });
});

describe('focusOf', () => {
  const site = (service: string, onset: number, score?: number): FaultSite => ({
    service,
    onset,
    signal: 'errors',
    steps: [],
    suspects:
      score === undefined
        ? []
        : [{ change: `chg-${service}`, description: `${service} flag`, at_unix_secs: onset - 5, seconds_before_onset: 5, score, evidence: { status: 'no_revert', reverted_by: null, recovery_per_mille: null, before_per_mille: null, after_per_mille: null } }],
  });
  const report = (sites: FaultSite[]): Report => ({
    window: { start: 0, end: 100 },
    incident_onset: 10,
    services: [],
    root_candidates: sites.map((s) => s.service),
    sites,
    ranking: [],
    unranked: [],
    notes: [],
  });
  it('picks the site the engine found a cause for, not simply the first one', () => {
    const f = focusOf(report([site('quote', 10), site('payment', 50, 900), site('email', 60)]));
    expect(f).toEqual({ service: 'payment', onset: 50, suspect: { change: 'chg-payment', description: 'payment flag' }, others: 2 });
  });
  it('falls back to the earliest site when no site has a suspect', () => {
    expect(focusOf(report([site('b', 20), site('a', 10)]))?.service).toBe('a');
  });
  it('returns null for an empty report', () => {
    expect(focusOf(report([]))).toBeNull();
  });
  it('writes the hero caption from the same focus', () => {
    expect(heroCaption(report([site('payment', 50, 900), site('email', 60)]))).toBe(
      'payment broke at 00:00:50 UTC. Most likely cause: chg-payment, payment flag. The engine also flagged 1 more service.',
    );
    expect(heroCaption(report([]))).toBe('No incident detected in this recording.');
  });
});
