import type { ClaimResult } from './types';

export interface Tally {
  supported: number;
  contradicted: number;
  unverifiable: number;
  /** Claims whose sentence disagrees with their own check (a separate question from the verdict). */
  wordingMismatches: number;
}

/** Count verdicts and wording mismatches. The two are counted independently. */
export function tally(results: ClaimResult[]): Tally {
  const t: Tally = { supported: 0, contradicted: 0, unverifiable: 0, wordingMismatches: 0 };
  for (const r of results) {
    t[r.status] += 1;
    if (r.wording.status === 'mismatch') t.wordingMismatches += 1;
  }
  return t;
}
