import { failureChain } from '../chain';
import { clock, percent, readable } from '../graph';
import type { BundleJson, Report } from '../types';

interface Props {
  bundle: BundleJson;
  report: Report;
  /** Select a service on the map below. */
  onSelect: (service: string) => void;
}

const RECOVERY: Record<string, string> = {
  confirmed: 'recovered',
  partial: 'partly recovered',
  none: 'did not recover',
  no_data: 'too little data to tell',
};

/**
 * What happened, as a flow: the change, the first failure, who else broke, and (if the
 * change was undone) the recovery. Every box is computed from the report.
 */
export function FailureChain({ bundle, report, onSelect }: Props) {
  const c = failureChain(bundle, report);
  if (!c) return null;
  return (
    <section className="panel chain" aria-labelledby="chain-title">
      <h2 id="chain-title" className="sr-only">
        What happened
      </h2>
      <ol className="chain-flow">
        <li className="chain-step change">
          <span className="chain-kind">
            <Diamond /> Change
          </span>
          {c.change ? (
            <>
              <strong className="chain-main">
                <code>{c.change.id}</code> {readable(c.change.description)}
              </strong>
              <span className="chain-sub mono">
                {clock(c.change.at)} UTC · {c.change.secondsBefore} s before
              </span>
            </>
          ) : (
            <strong className="chain-main muted">No change qualifies</strong>
          )}
        </li>
        <Arrow />
        <li className="chain-step root">
          <span className="chain-kind">
            <Dot /> Broke first
          </span>
          <button className="chain-main chain-link" onClick={() => onSelect(c.root.service)}>
            {c.root.service}
          </button>
          <span className="chain-sub mono">
            {c.root.errorPerMille !== null ? `${percent(c.root.errorPerMille)} errors` : ''}
            {c.root.onset !== null ? ` · from ${clock(c.root.onset)} UTC` : ''}
          </span>
        </li>
        <Arrow />
        <li className="chain-step spread">
          <span className="chain-kind">
            <Dot /> Spread to
          </span>
          {c.spread.names.length > 0 ? (
            <>
              <span className="chain-main">
                {c.spread.names.map((n, i) => (
                  <span key={n}>
                    {i > 0 && ', '}
                    <button className="chain-link" onClick={() => onSelect(n)}>
                      {n}
                    </button>
                  </span>
                ))}
                {c.spread.more > 0 && ` and ${c.spread.more} more`}
              </span>
              <span className="chain-sub">its callers also failed</span>
            </>
          ) : (
            <strong className="chain-main muted">Nothing else</strong>
          )}
          <span className="chain-sub">{c.healthy} services stayed healthy</span>
        </li>
        {c.recovery && (
          <>
            <Arrow />
            <li className={`chain-step recovery ${c.recovery.status}`}>
              <span className="chain-kind">
                <Check /> Undone
              </span>
              <strong className="chain-main">
                <code>{c.recovery.by}</code> {RECOVERY[c.recovery.status] ?? ''}
              </strong>
              {c.recovery.recoveryPerMille !== null && (
                <span className="chain-sub mono">{percent(c.recovery.recoveryPerMille)} of the fault went away</span>
              )}
            </li>
          </>
        )}
      </ol>
    </section>
  );
}

function Arrow() {
  return (
    <li className="chain-arrow" aria-hidden="true">
      <svg viewBox="0 0 28 16" width="28" height="16">
        <path d="M1 8h22M17 2l7 6-7 6" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" />
      </svg>
    </li>
  );
}
const Diamond = () => (
  <svg viewBox="0 0 12 12" width="11" height="11" aria-hidden="true">
    <path d="M6 0l6 6-6 6-6-6z" fill="currentColor" />
  </svg>
);
const Dot = () => (
  <svg viewBox="0 0 12 12" width="11" height="11" aria-hidden="true">
    <circle cx="6" cy="6" r="5" fill="currentColor" />
  </svg>
);
const Check = () => (
  <svg viewBox="0 0 12 12" width="11" height="11" aria-hidden="true">
    <path d="M1.5 6.5l3 3 6-7" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" />
  </svg>
);
