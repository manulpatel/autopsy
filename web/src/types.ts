// Types that mirror the JSON written by the Rust engine.
// Source of truth: crates/autopsy-core/src/{analysis,claims,bundle}.rs.
// If a Rust struct changes, change it here too (a hook can remind you).

export interface Summary {
  requests: number;
  errors: number;
  /** Errors per 1000 requests: 310 means 31.0%. */
  error_per_mille: number | null;
  p50_us: number | null;
  p95_us: number | null;
}

/** Which kind of "worse" flagged a service. `traffic_drop`: it went quiet. */
export type Signal = 'errors' | 'latency' | 'both' | 'traffic_drop';
export type ServiceStatus = 'no_baseline' | 'healthy' | 'anomalous';

export interface ServiceReport {
  service: string;
  status: ServiceStatus;
  signal: Signal | null;
  onset: number | null;
  is_root_candidate: boolean;
  before: Summary;
  after: Summary;
  example_traces: string[];
}

/** Did undoing a change make the service recover? Revert evidence can be a coincidence. */
export type RevertStatus = 'confirmed' | 'partial' | 'none' | 'no_data' | 'no_revert';
export interface RevertEvidence {
  status: RevertStatus;
  reverted_by: string | null;
  /** Share of the fault that went away, per mille. Only when measured. */
  recovery_per_mille: number | null;
  before_per_mille: number | null;
  after_per_mille: number | null;
}
/** A lasting jump (or drop) in a fault site's error rate. */
export interface Step {
  /** Unix seconds of the first bucket of the step. */
  at: number;
  from_per_mille: number;
  to_per_mille: number;
  /** Negative for a drop. */
  rise_per_mille: number;
  explained_by: string[];
}
/** A change that could have caused one fault site. */
export interface SiteSuspect {
  change: string;
  description: string;
  at_unix_secs: number;
  seconds_before_onset: number;
  score: number;
  evidence: RevertEvidence;
}
/** A service that broke on its own, with its own onset, steps and suspects. */
export interface FaultSite {
  service: string;
  onset: number;
  signal: Signal;
  steps: Step[];
  suspects: SiteSuspect[];
}
export interface RankedChange {
  change: string;
  service: string;
  kind: string;
  description: string;
  at_unix_secs: number;
  seconds_before_onset: number;
  score: number;
  touches: string[];
  explains: string[];
  evidence: RevertEvidence;
}

export type UnrankedReason = 'excluded' | 'no_matching_service' | 'after_onset';

export interface UnrankedChange {
  change: string;
  reason: UnrankedReason;
}

/** How much to trust the verdicts: what "normal" was measured on. */
export type Confidence = 'high' | 'medium' | 'low' | 'none';
export interface Judgement {
  baseline_start: number;
  baseline_buckets: number;
  /** Sparse buckets skipped at the start (a recorder that had just started). */
  warmup_skipped: number;
  confidence: Confidence;
}
export interface Report {
  window: { start: number; end: number };
  incident_onset: number | null;
  services: ServiceReport[];
  root_candidates: string[];
  sites: FaultSite[];
  ranking: RankedChange[];
  unranked: UnrankedChange[];
  /** Optional: reports written before spec 09 do not have it. */
  judgement?: Judgement;
  notes: string[];
}

export type ClaimStatus = 'supported' | 'contradicted' | 'unverifiable';

/** Does the claim's sentence say what its own check says? Separate from the verdict. */
export type WordingStatus = 'matches' | 'mismatch' | 'not_checked';

export interface Wording {
  status: WordingStatus;
  detail: string;
}

export interface ClaimResult {
  text: string;
  status: ClaimStatus;
  detail: string;
  wording: Wording;
}

export interface BundleStats {
  count: number;
  errors: number;
}

/** AI-written claims stored inside a bundle. Not evidence: the engine checks them. */
export interface StoredPostmortem {
  title: string;
  claims: unknown[];
}

export interface BundleJson {
  /** Present only when a postmortem was attached (`autopsy-recorder attach`). */
  postmortem?: StoredPostmortem;
  version: number;
  window: { start: number; end: number };
  series: { service: string; bucket: number; stats: BundleStats }[];
  edges: { edge: { caller: string; callee: string }; bucket: number; stats: BundleStats }[];
  /** Calls as their callers saw them (spec 13). Absent in older bundles. */
  client_calls?: { edge: { caller: string; callee: string }; bucket: number; stats: BundleStats }[];
  changes: {
    id: string;
    at_unix_secs: number;
    services: string[];
    kind: string;
    description: string;
    /** The earlier change this one undoes. Absent when it undoes nothing. */
    reverts?: string;
    /** Where the change came from. Absent: unknown (older bundles). */
    source?: 'manual' | 'flag_watcher' | 'trace_version';
  }[];
}

export interface SampleIndexEntry {
  name: string;
  bundle: string;
  postmortems: { label: string; file: string }[];
}

/** The landing page's hero recording. `loading` until the engine has read it; null if it could not. */
export type HeroData = { bundle: BundleJson; report: Report } | null | 'loading';
