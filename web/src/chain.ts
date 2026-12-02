// The story of one incident as four steps: change, first failure, spread, recovery.
// Pure functions (no React, no WebAssembly), unit-tested in chain.test.ts.
import { focusOf } from './chart';
import { uniqueEdges } from './graph';
import type { BundleJson, RankedChange, Report, RevertEvidence, SiteSuspect } from './types';

export interface Chain {
  /** The change the engine ranks first for the failing service, if any. */
  change: { id: string; description: string; at: number; secondsBefore: number } | null;
  /** The service that broke first. */
  root: { service: string; onset: number | null; errorPerMille: number | null };
  /** Services that call the root (directly or through other broken services) and broke too. */
  spread: { names: string[]; more: number };
  /** Services that stayed within their normal range. */
  healthy: number;
  /** What happened when the change was undone, if it was. */
  recovery: { by: string; status: RevertEvidence['status']; recoveryPerMille: number | null } | null;
}

/** How many spread names are shown before "and N more". */
export const SPREAD_SHOWN = 4;

/**
 * Callers of `root` that broke as well, nearest first, then by name.
 *
 * A broken caller of a broken service is a victim, not a second fault: the failure travels
 * from callee to caller, so the walk goes up the call graph and stops at healthy services.
 * Breadth-first with a visited set, so a call cycle cannot loop.
 */
export function spreadFrom(root: string, bundle: BundleJson, report: Report): string[] {
  const broken = new Set(report.services.filter((s) => s.status === 'anomalous').map((s) => s.service));
  const callersOf = new Map<string, string[]>();
  for (const e of uniqueEdges(bundle)) callersOf.set(e.to, [...(callersOf.get(e.to) ?? []), e.from]);
  const seen = new Set<string>([root]);
  const order: string[] = [];
  let layer = [root];
  while (layer.length > 0) {
    const next: string[] = [];
    for (const name of layer) {
      for (const caller of callersOf.get(name) ?? []) {
        if (seen.has(caller) || !broken.has(caller)) continue;
        seen.add(caller);
        next.push(caller);
      }
    }
    next.sort((a, b) => a.localeCompare(b));
    order.push(...next);
    layer = next;
  }
  return order;
}

/** The story of the incident, or null when the report holds no incident. */
export function failureChain(bundle: BundleJson, report: Report): Chain | null {
  const focus = focusOf(report);
  if (!focus || report.incident_onset === null) return null;
  const site = report.sites.find((s) => s.service === focus.service);
  const top: SiteSuspect | RankedChange | undefined =
    site?.suspects[0] ?? report.ranking.find((r) => r.service === focus.service) ?? report.ranking[0];
  const info = report.services.find((s) => s.service === focus.service);
  const spread = spreadFrom(focus.service, bundle, report);
  const revert = top?.evidence;
  return {
    change: top
      ? { id: top.change, description: top.description, at: top.at_unix_secs, secondsBefore: top.seconds_before_onset }
      : null,
    root: { service: focus.service, onset: focus.onset, errorPerMille: info?.after.error_per_mille ?? null },
    spread: { names: spread.slice(0, SPREAD_SHOWN), more: Math.max(0, spread.length - SPREAD_SHOWN) },
    healthy: report.services.filter((s) => s.status === 'healthy').length,
    recovery:
      revert && revert.status !== 'no_revert' && revert.reverted_by
        ? { by: revert.reverted_by, status: revert.status, recoveryPerMille: revert.recovery_per_mille }
        : null,
  };
}
