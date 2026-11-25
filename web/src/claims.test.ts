import { describe, expect, it } from 'vitest';
import { tally } from './claims';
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
