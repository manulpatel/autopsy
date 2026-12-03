import { describe, expect, it } from 'vitest';
import { durationText, factsOf, levelOf, spectrumOf } from './spectrum';
import type { BundleJson, Report } from './types';

const stats = (count: number, errors: number) => ({ count, errors }) as unknown as BundleJson['series'][number]['stats'];

const bundle = {
  version: 1,
  window: { start: 1000, end: 1040 },
  series: [
    { service: 'checkout', bucket: 1000, stats: stats(10, 0) },
    { service: 'payment', bucket: 1000, stats: stats(10, 0) },
    { service: 'payment', bucket: 1010, stats: stats(10, 8) },
    { service: 'payment', bucket: 1020, stats: stats(0, 0) },
    { service: 'payment', bucket: 9999, stats: stats(10, 10) },
  ],
  edges: [],
  changes: [
    { id: 'flag-on', at_unix_secs: 1005, services: ['payment'], kind: 'flag', description: '' },
    { id: 'flag-off', at_unix_secs: 1031, services: ['payment'], kind: 'flag', description: '', reverts: 'flag-on' },
    { id: 'before', at_unix_secs: 900, services: [], kind: 'deploy', description: '' },
  ],
} as unknown as BundleJson;

const report = {
  window: { start: 1000, end: 1040 },
  incident_onset: 1010,
  services: [
    { service: 'checkout', status: 'healthy' },
    { service: 'payment', status: 'anomalous' },
  ],
  root_candidates: ['payment'],
  sites: [],
  ranking: [{ change: 'flag-on' }],
  unranked: [],
  notes: [],
} as unknown as Report;

describe('levelOf', () => {
  it('uses a fixed scale and keeps no-data apart from zero', () => {
    expect(levelOf(null)).toBe(null);
    expect(levelOf(0)).toBe(0);
    expect(levelOf(1)).toBe(1);
    expect(levelOf(149)).toBe(2);
    expect(levelOf(150)).toBe(3);
    expect(levelOf(599)).toBe(4);
    expect(levelOf(1000)).toBe(5);
  });
});

describe('spectrumOf', () => {
  const s = spectrumOf(bundle, report);
  it('puts the root first and keeps every bucket of the window', () => {
    expect(s.buckets).toBe(4);
    expect(s.rows.map((r) => r.service)).toEqual(['payment', 'checkout']);
    expect(s.rows[0]?.root).toBe(true);
  });
  it('computes rates from counts and leaves empty buckets null', () => {
    expect(s.rows[0]?.rates).toEqual([0, 800, null, null]);
    expect(s.rows[1]?.rates).toEqual([0, null, null, null]);
  });
  it('marks changes inside the window only, with the top suspect and undo', () => {
    expect(s.changes).toEqual([
      { id: 'flag-on', index: 0, suspect: true, undo: false },
      { id: 'flag-off', index: 3, suspect: false, undo: true },
    ]);
    expect(s.onsetIndex).toBe(1);
  });
});

describe('factsOf', () => {
  it('counts services, window length and changes from the recording', () => {
    expect(factsOf(bundle, report)).toEqual({ services: 2, duration: '40 s', changes: 3 });
  });
  it('writes durations the way a person says them', () => {
    expect(durationText(340)).toBe('5 min 40 s');
    expect(durationText(120)).toBe('2 min');
    expect(durationText(50)).toBe('50 s');
  });
});
