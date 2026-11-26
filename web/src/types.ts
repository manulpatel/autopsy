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

export type ServiceStatus = 'no_baseline' | 'healthy' | 'anomalous';

export interface ServiceReport {
  service: string;
  status: ServiceStatus;
  signal: 'errors' | 'latency' | 'both' | null;
  onset: number | null;
  is_root_candidate: boolean;
  before: Summary;
  after: Summary;
  example_traces: string[];
}

export interface RankedChange {
  change: string;
  service: string;
  kind: string;
  description: string;
  at_unix_secs: number;
  seconds_before_onset: number;
  score: number;
}

export type UnrankedReason = 'excluded' | 'no_matching_service' | 'after_onset';

export interface UnrankedChange {
  change: string;
  reason: UnrankedReason;
}

export interface Report {
  window: { start: number; end: number };
  incident_onset: number | null;
  services: ServiceReport[];
  root_candidates: string[];
  ranking: RankedChange[];
  unranked: UnrankedChange[];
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

export interface BundleJson {
  version: number;
  window: { start: number; end: number };
  series: { service: string; bucket: number; stats: BundleStats }[];
  edges: { edge: { caller: string; callee: string }; bucket: number; stats: BundleStats }[];
  changes: {
    id: string;
    at_unix_secs: number;
    services: string[];
    kind: string;
    description: string;
    /** The earlier change this one undoes. Absent when it undoes nothing. */
    reverts?: string;
  }[];
}

export interface SampleIndexEntry {
  name: string;
  bundle: string;
  postmortems: { label: string; file: string }[];
}
