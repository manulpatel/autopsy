import { describe, expect, it } from 'vitest';
import {
  clock,
  depths,
  errorRateAt,
  healthOf,
  layout,
  micros,
  revertText,
  percent,
  readable,
  seriesOf,
  uniqueEdges,
} from './graph';
import type { BundleJson } from './types';

const stats = (count: number, errors: number) => ({ count, errors });

function bundle(): BundleJson {
  return {
    version: 1,
    window: { start: 1000, end: 1040 },
    series: [
      { service: 'gateway', bucket: 1000, stats: stats(10, 0) },
      { service: 'cart', bucket: 1000, stats: stats(10, 0) },
      { service: 'cart', bucket: 1010, stats: stats(20, 5) },
      { service: 'payment', bucket: 1000, stats: stats(10, 1) },
    ],
    edges: [
      { edge: { caller: 'gateway', callee: 'cart' }, bucket: 1000, stats: stats(10, 0) },
      { edge: { caller: 'gateway', callee: 'cart' }, bucket: 1010, stats: stats(10, 0) },
      { edge: { caller: 'cart', callee: 'payment' }, bucket: 1000, stats: stats(10, 0) },
    ],
    changes: [],
  };
}

describe('graph layout', () => {
  it('removes duplicate edges and sorts them', () => {
    expect(uniqueEdges(bundle())).toEqual([
      { from: 'cart', to: 'payment' },
      { from: 'gateway', to: 'cart' },
    ]);
  });

  it('puts each service in the column of its longest call chain', () => {
    const d = depths(['gateway', 'cart', 'payment'], uniqueEdges(bundle()));
    expect(d.get('gateway')).toBe(0);
    expect(d.get('cart')).toBe(1);
    expect(d.get('payment')).toBe(2);
  });

  it('uses the longest path when a service has two callers', () => {
    const d = depths(
      ['a', 'b', 'c'],
      [
        { from: 'a', to: 'b' },
        { from: 'b', to: 'c' },
        { from: 'a', to: 'c' },
      ],
    );
    expect(d.get('c')).toBe(2);
  });

  it('terminates on call cycles', () => {
    const d = depths(
      ['a', 'b'],
      [
        { from: 'a', to: 'b' },
        { from: 'b', to: 'a' },
      ],
    );
    expect(d.size).toBe(2);
  });

  it('gives every service a position inside the canvas', () => {
    const l = layout(bundle());
    expect(l.nodes).toHaveLength(3);
    for (const n of l.nodes) {
      expect(n.x).toBeGreaterThanOrEqual(0);
      expect(n.y).toBeGreaterThanOrEqual(0);
      expect(n.x).toBeLessThan(l.width);
      expect(n.y).toBeLessThan(l.height);
    }
  });
});

describe('numbers', () => {
  it('reads error rates per bucket', () => {
    expect(errorRateAt(bundle(), 'cart', 1010)).toBe(250);
    expect(errorRateAt(bundle(), 'cart', 1000)).toBe(0);
    expect(errorRateAt(bundle(), 'cart', 1020)).toBeNull();
    expect(errorRateAt(bundle(), 'nobody', 1000)).toBeNull();
  });

  it('judges health against the normal rate', () => {
    expect(healthOf(null, 10)).toBe('unknown');
    expect(healthOf(12, 10)).toBe('ok');
    expect(healthOf(80, 10)).toBe('warn');
    expect(healthOf(400, 10)).toBe('bad');
    expect(healthOf(150, null)).toBe('bad');
  });

  it('builds a series with a slot for every bucket', () => {
    const s = seriesOf(bundle(), 'cart');
    expect(s.map((p) => p.bucket)).toEqual([1000, 1010, 1020, 1030]);
    expect(s.map((p) => p.rate)).toEqual([0, 250, null, null]);
  });

  it('formats values', () => {
    expect(percent(310)).toBe('31.0%');
    expect(percent(7)).toBe('0.7%');
    expect(percent(null)).toBe('-');
    expect(micros(950)).toBe('950 µs');
    expect(micros(12_500)).toBe('12.5 ms');
    expect(clock(1_700_000_600)).toBe('22:23:20');
  });
});

describe('revertText', () => {
  const base = { reverted_by: 'chg-2', recovery_per_mille: 997, before_per_mille: 415, after_per_mille: 8 };
  it('says nothing when the change was never undone', () => {
    expect(revertText({ status: 'no_revert', reverted_by: null, recovery_per_mille: null, before_per_mille: null, after_per_mille: null })).toBeNull();
  });
  it('shows the numbers and warns it can be a coincidence', () => {
    const text = revertText({ status: 'confirmed', ...base });
    expect(text).toContain('41.5% → 0.8%');
    expect(text).toContain('recovered');
    expect(text).toContain('coincidence');
  });
  it('admits when there is too little data', () => {
    expect(revertText({ status: 'no_data', ...base })).toContain('too little data');
  });
});

describe('readable', () => {
  it('adds the clock time to a unix timestamp and keeps the number', () => {
    expect(readable('started failing in the bucket beginning at unix 1796231430; claimed 1796231430')).toBe(
      'started failing in the bucket beginning at 17:10:30 UTC (unix 1796231430); claimed 1796231430',
    );
  });
  it('turns ASCII arrows into real ones and leaves other text alone', () => {
    expect(readable('paymentFailure: off -> 50%')).toBe('paymentFailure: off → 50%');
    expect(readable('a->b, 42 ms')).toBe('a->b, 42 ms');
  });
});
