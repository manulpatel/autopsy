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

/** One structured assertion, ready to show: its type and `name: value` pairs, in a stable order. */
export interface Assertion {
  type: string;
  fields: [string, string][];
}

/**
 * Read the structured `check` of a claim as written in the postmortem JSON.
 * The assertion, not the sentence, is what the engine checks, so the viewer shows it.
 * Returns null for anything that is not a claim with a `check` object (the engine reports
 * those itself).
 */
export function assertionOf(claim: unknown): Assertion | null {
  if (typeof claim !== 'object' || claim === null) return null;
  const check = (claim as { check?: unknown }).check;
  if (typeof check !== 'object' || check === null || Array.isArray(check)) return null;
  const record = check as Record<string, unknown>;
  const type = typeof record.type === 'string' ? record.type : 'unknown';
  const fields: [string, string][] = Object.entries(record)
    .filter(([key]) => key !== 'type')
    .sort(([a], [b]) => a.localeCompare(b))
    .map(([key, value]) => [key, typeof value === 'string' ? value : JSON.stringify(value)]);
  return { type, fields };
}

/** The claims array of a postmortem text, or an empty list when the text is not valid JSON. */
export function claimsOf(postmortemText: string): unknown[] {
  try {
    const parsed: unknown = JSON.parse(postmortemText);
    const claims = (parsed as { claims?: unknown } | null)?.claims;
    return Array.isArray(claims) ? claims : [];
  } catch {
    return [];
  }
}
