import { describe, expect, it } from 'vitest';
import { assertionOf, claimsOf, tally } from './claims';
import type { ClaimResult, ClaimStatus, WordingStatus } from './types';

const result = (status: ClaimStatus, wording: WordingStatus): ClaimResult => ({
  text: 'x',
  status,
  detail: 'd',
  wording: { status: wording, detail: 'w' },
});

describe('tally', () => {
  it('counts verdicts and wording mismatches independently', () => {
    const t = tally([
      result('supported', 'matches'),
      result('supported', 'mismatch'), // right check, wrong sentence
      result('contradicted', 'mismatch'),
      result('unverifiable', 'not_checked'),
    ]);
    expect(t).toEqual({ supported: 2, contradicted: 1, unverifiable: 1, wordingMismatches: 2 });
  });

  it('is all zeros for no claims', () => {
    expect(tally([])).toEqual({ supported: 0, contradicted: 0, unverifiable: 0, wordingMismatches: 0 });
  });

  it('does not count not_checked as a mismatch', () => {
    expect(tally([result('supported', 'not_checked')]).wordingMismatches).toBe(0);
  });
});

describe('assertionOf', () => {
  it('lists the check fields sorted, without the type', () => {
    const a = assertionOf({
      text: 'payment failed',
      check: { type: 'error_rate', service: 'payment', phase: 'after', percent: 50 },
    });
    expect(a).toEqual({
      type: 'error_rate',
      fields: [
        ['percent', '50'],
        ['phase', 'after'],
        ['service', 'payment'],
      ],
    });
  });
  it('returns null when there is no check object', () => {
    expect(assertionOf(null)).toBeNull();
    expect(assertionOf('text')).toBeNull();
    expect(assertionOf({ text: 'x' })).toBeNull();
    expect(assertionOf({ text: 'x', check: [1] })).toBeNull();
  });
});

describe('claimsOf', () => {
  it('reads the claims of a postmortem text', () => {
    expect(claimsOf('{"title":"t","claims":[{"text":"a"},{"text":"b"}]}')).toHaveLength(2);
  });
  it('gives an empty list for bad JSON or a missing array', () => {
    expect(claimsOf('{not json')).toEqual([]);
    expect(claimsOf('{"claims":5}')).toEqual([]);
    expect(claimsOf('null')).toEqual([]);
  });
});
