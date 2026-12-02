import { describe, expect, it } from 'vitest';
import { failureChain, spreadFrom } from './chain';
import type { BundleJson, Report, ServiceReport, ServiceStatus } from './types';

const summary = { requests: 100, errors: 0, error_per_mille: 0, p50_us: 1, p95_us: 2 };
const svc = (service: string, status: ServiceStatus, root = false): ServiceReport => ({
  service,
  status,
  signal: status === 'anomalous' ? 'errors' : null,
  onset: status === 'anomalous' ? 100 : null,
  is_root_candidate: root,
  before: summary,
  after: { ...summary, error_per_mille: status === 'anomalous' ? 500 : 0 },
  example_traces: [],
});
const bundleOf = (edges: [string, string][]): BundleJson =>
  ({ edges: edges.map(([caller, callee]) => ({ edge: { caller, callee }, bucket: 0, stats: { count: 1, errors: 0 } })) }) as unknown as BundleJson;
const evidence = { status: 'no_revert', reverted_by: null, recovery_per_mille: null, before_per_mille: null, after_per_mille: null } as const;
const report = (services: ServiceReport[], extra: Partial<Report> = {}): Report => ({
  window: { start: 0, end: 1000 },
  incident_onset: 100,
  services,
  root_candidates: services.filter((s) => s.is_root_candidate).map((s) => s.service),
  sites: [],
  ranking: [
    { change: 'chg-1', service: 'payment', kind: 'flag', description: 'paymentFailure: off -> 50%', at_unix_secs: 91, seconds_before_onset: 9, score: 869, touches: [], explains: [], evidence },
  ],
  unranked: [],
  notes: [],
  ...extra,
});

describe('spreadFrom', () => {
  // frontend -> checkout -> payment; recommendation -> checkout; cart -> payment (cart healthy)
  const bundle = bundleOf([
    ['frontend', 'checkout'],
    ['checkout', 'payment'],
    ['recommendation', 'checkout'],
    ['cart', 'payment'],
  ]);
  const services = [
    svc('payment', 'anomalous', true),
    svc('checkout', 'anomalous'),
    svc('frontend', 'anomalous'),
    svc('recommendation', 'healthy'),
    svc('cart', 'healthy'),
  ];
  it('walks up through broken callers, nearest first', () => {
    expect(spreadFrom('payment', bundle, report(services))).toEqual(['checkout', 'frontend']);
  });
  it('stops at a healthy caller and does not go past it', () => {
    const only = report([svc('payment', 'anomalous', true), svc('checkout', 'healthy'), svc('frontend', 'anomalous')]);
    expect(spreadFrom('payment', bundle, only)).toEqual([]);
  });
  it('terminates on a call cycle', () => {
    const cycle = bundleOf([['a', 'b'], ['b', 'a']]);
    expect(spreadFrom('a', cycle, report([svc('a', 'anomalous', true), svc('b', 'anomalous')]))).toEqual(['b']);
  });
});

describe('failureChain', () => {
  const bundle = bundleOf([['checkout', 'payment']]);
  it('tells the story: change, first failure, spread, healthy count', () => {
    const r = report([svc('payment', 'anomalous', true), svc('checkout', 'anomalous'), svc('cart', 'healthy')]);
    const c = failureChain(bundle, r);
    expect(c?.change).toEqual({ id: 'chg-1', description: 'paymentFailure: off -> 50%', at: 91, secondsBefore: 9 });
    expect(c?.root).toEqual({ service: 'payment', onset: 100, errorPerMille: 500 });
    expect(c?.spread).toEqual({ names: ['checkout'], more: 0 });
    expect(c?.healthy).toBe(1);
    expect(c?.recovery).toBeNull();
  });
  it('adds the recovery when the change was undone', () => {
    const undone = { ...evidence, status: 'confirmed', reverted_by: 'chg-2', recovery_per_mille: 1000 } as const;
    const r = report([svc('payment', 'anomalous', true)]);
    const first = r.ranking[0];
    if (first) first.evidence = undone;
    expect(failureChain(bundle, r)?.recovery).toEqual({ by: 'chg-2', status: 'confirmed', recoveryPerMille: 1000 });
  });
  it('caps the spread list and counts the rest', () => {
    const many = ['a', 'b', 'c', 'd', 'e', 'f'];
    const b = bundleOf(many.map((n): [string, string] => [n, 'payment']));
    const r = report([svc('payment', 'anomalous', true), ...many.map((n) => svc(n, 'anomalous'))]);
    expect(failureChain(b, r)?.spread).toEqual({ names: ['a', 'b', 'c', 'd'], more: 2 });
  });
  it('is null when there is no incident', () => {
    expect(failureChain(bundle, { ...report([svc('payment', 'healthy')]), incident_onset: null })).toBeNull();
  });
});
