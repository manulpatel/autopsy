/// <reference types="node" />

import { readFileSync } from 'node:fs';
import { gunzipSync } from 'node:zlib';
import { describe, expect, it } from 'vitest';
import { seriesOf } from './graph';
import type { BundleJson, FaultSite, Report } from './types';
import { beatPath, beats, focusOf, peakIndex, summary } from './vitals';

const pts = (rates: (number | null)[]) => rates.map((rate, i) => ({ bucket: 1000 + i * 10, rate }));

describe('beats', () => {
  it('gives a 0% bucket the floor height, not a flat line', () => {
    const [b] = beats(pts([0]), 0);
    expect(b?.amp).toBeCloseTo(0.12);
    expect(b?.health).toBe('ok');
  });

  it('gives the peak bucket full height', () => {
    const all = beats(pts([0, 400, 800]), 0);
    expect(all[2]?.amp).toBeCloseTo(1);
    expect(all[1]?.amp).toBeCloseTo(0.12 + 0.88 * 0.5);
  });

  it('scales against at least 10%, so a small wobble stays small', () => {
    const all = beats(pts([0, 20]), 0);
    expect(all[1]?.amp).toBeCloseTo(0.12 + 0.88 * 0.2);
  });

  it('draws a bucket without requests as no data', () => {
    const [b] = beats(pts([null]), 0);
    expect(b).toMatchObject({ amp: 0, health: 'unknown', jitter: 0 });
  });

  it('makes only bad beats ragged, and the same way every time', () => {
    const rates = [0, 0, 500, 500, 500, 30];
    const one = beats(pts(rates), 0);
    const two = beats(pts(rates), 0);
    expect(one).toEqual(two);
    expect(one.filter((b) => b.health !== 'bad').every((b) => b.jitter === 0)).toBe(true);
    for (const b of one) expect(Math.abs(b.jitter)).toBeLessThanOrEqual(1);
    expect(new Set(one.filter((b) => b.health === 'bad').map((b) => b.jitter)).size).toBeGreaterThan(1);
  });
});

describe('beatPath', () => {
  it('starts a new sub-path after every gap', () => {
    const all = beats(pts([0, 500, 0, 500, 500]), 0);
    const bad = beatPath(all, 500, 100, (b) => b.health === 'bad');
    expect(bad.match(/M/g)?.length).toBe(2);
    expect(bad.startsWith('M100,50')).toBe(true);
  });

  it('stays inside the box', () => {
    const all = beats(pts([0, 1000, 999, 1000, null, 0]), 0);
    const d = beatPath(all, 600, 110, () => true);
    for (const m of d.matchAll(/(-?[\d.]+),(-?[\d.]+)/g)) {
      expect(Number(m[1])).toBeGreaterThanOrEqual(0);
      expect(Number(m[1])).toBeLessThanOrEqual(600);
      expect(Number(m[2])).toBeGreaterThanOrEqual(0);
      expect(Number(m[2])).toBeLessThanOrEqual(110);
    }
  });

  it('draws a no-data bucket as one flat segment', () => {
    const all = beats(pts([null]), 0);
    expect(beatPath(all, 100, 100, () => true)).toBe('M0,50 L100,50');
  });
});

describe('summary', () => {
  it('names the peak and the onset', () => {
    const all = beats(pts([0, 300, 700, 700]), 0);
    expect(peakIndex(all)).toBe(2);
    expect(summary('payment', all, 0, 1010)).toBe(
      'payment error rate: normal 0.0%, peak 70.0% at 00:17:00 UTC, onset 00:16:50 UTC.',
    );
  });

  it('says so when there is no data at all', () => {
    expect(summary('quote', beats(pts([null, null]), 0), 0, null)).toBe('quote: no requests recorded.');
  });

  it('describes the real recording of the payment fault', () => {
    const file = new URL('../public/samples/real-payment-failure.autopsy', import.meta.url);
    const bundle = JSON.parse(gunzipSync(readFileSync(file)).toString()) as BundleJson;
    const all = beats(seriesOf(bundle, 'payment'), 0);
    expect(summary('payment', all, 0, 1796195960)).toBe(
      'payment error rate: normal 0.0%, peak 77.7% at 07:19:30 UTC, onset 07:19:20 UTC.',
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
});
