import { EmptyEvidence } from './art';
import { useState } from 'react';
import { assertionOf, claimsOf, tally } from '../claims';
import { readable } from '../graph';
import type { ClaimResult, ClaimStatus } from '../types';

interface Props {
  text: string;
  onText: (text: string) => void;
  results: ClaimResult[] | null;
  error: string | null;
  /** Postmortems shipped next to this case: a switch above the claims. */
  available: { label: string; file: string }[];
  /** The shipped postmortem now in the box, or null (none, or edited by hand). */
  active: string | null;
  /** Load a shipped postmortem; null clears the box. */
  onLoad: (file: string | null) => void;
}

/** What each verdict means, for a reader who has not seen this page before (hover or focus). */
const MEANING: Record<ClaimStatus, string> = {
  supported: 'The engine checked this claim against the recording and the recording agrees.',
  contradicted: 'The engine checked this claim against the recording and the recording disagrees.',
  unverifiable: 'The recording does not hold what is needed to check this claim, so it counts for nothing.',
};

const LABEL: Record<ClaimStatus, string> = {
  supported: 'Supported',
  contradicted: 'Contradicted',
  unverifiable: 'Unverifiable',
};

/** The postmortem under examination: edit the JSON and every claim is checked again. */
export function Claims({ text, onText, results, error, available, active, onLoad }: Props) {
  const counts = results ? tally(results) : null;
  const [editing, setEditing] = useState(false);
  // The results come back in the order of the claims in the text, so the same index finds
  // the structured assertion each sentence is checked by.
  const claims = claimsOf(text);
  const empty = !results && !error && text.trim() === '';
  return (
    <section className="panel claims" aria-labelledby="claims-title">
      <header className="panel-head">
        <h2 id="claims-title">Postmortem claims</h2>
        <p className="panel-sub">Each claim checked against the recording. Click one to see how.</p>
      </header>
      {available.length > 0 && (
        <div className="switch" role="group" aria-label="Postmortem to check">
          {available.map((p) => (
            <button key={p.file} className={active === p.file ? 'on' : ''} aria-pressed={active === p.file} onClick={() => onLoad(p.file)}>
              {p.label}
            </button>
          ))}
          <button className={text.trim() === '' ? 'on' : ''} aria-pressed={text.trim() === ''} onClick={() => onLoad(null)}>
            None
          </button>
        </div>
      )}
      {error && (
        <div className="error" role="alert">
          {error}
        </div>
      )}
      {results && counts && (
        <>
          {/* Only the counts that are not zero; the full tally is in data-tally for tools. */}
          <div
            className="tally"
            aria-label="Verdicts"
            data-tally={[counts.supported, counts.contradicted, counts.unverifiable, counts.wordingMismatches].join(',')}
          >
            <span className="tally-total">{results.length} claims</span>
            {counts.supported > 0 && <span className="pill ok">{counts.supported} supported</span>}
            {counts.contradicted > 0 && <span className="pill bad">{counts.contradicted} contradicted</span>}
            {counts.unverifiable > 0 && <span className="pill maybe">{counts.unverifiable} unverifiable</span>}
            {counts.wordingMismatches > 0 && (
              <span className="pill maybe">
                {counts.wordingMismatches} wording mismatch{counts.wordingMismatches === 1 ? '' : 'es'}
              </span>
            )}
          </div>
          <VerdictBar supported={counts.supported} contradicted={counts.contradicted} unverifiable={counts.unverifiable} />
          <ul className="claim-list">
            {results.map((r, i) => (
              <li key={i} className={`claim ${r.status}${r.wording.status === 'mismatch' ? ' misworded' : ''}`}>
                <div className="badges">
                  <span className={`badge ${r.status}`} title={MEANING[r.status]}>
                    {LABEL[r.status]}
                  </span>
                  {r.wording.status === 'mismatch' && (
                    <span className="badge wording" title="The sentence does not say what its own check says.">
                      Wording
                    </span>
                  )}
                </div>
                {/* A supported claim shows what it says and what was checked; the engine's
                    reasoning is one click away. Anything else shows the reasoning at once,
                    because that is where the problem is. */}
                {r.status === 'supported' && r.wording.status !== 'mismatch' ? (
                  <details className="claim-body">
                    <summary>
                      <span className="claim-text">{r.text}</span>
                    </summary>
                    <Assertion claim={claims[i]} />
                    <div className="claim-detail">{readable(r.detail)}</div>
                  </details>
                ) : (
                  <div className="claim-body">
                    <div className="claim-text">{r.text}</div>
                    <Assertion claim={claims[i]} />
                    <div className="claim-detail">{readable(r.detail)}</div>
                    {r.wording.status === 'mismatch' && (
                      <div className="wording-mismatch" role="note">
                        {readable(r.wording.detail)}
                      </div>
                    )}
                  </div>
                )}
              </li>
            ))}
          </ul>
        </>
      )}
      {empty && (
        <div className="empty" role="status">
          <EmptyEvidence />
          <p>
            No postmortem is loaded.{available.length > 0 ? ' Choose one above, or ' : ' '}
            <button className="text inline" onClick={() => setEditing(true)}>
              paste your own
            </button>
            .
          </p>
        </div>
      )}
      <details className="more" open={editing} onToggle={(e) => setEditing((e.currentTarget as HTMLDetailsElement).open)}>
        <summary>Edit the postmortem JSON</summary>
        <p className="hint">Change a number in a sentence: the wording check flags it. Change a number in a check: the verdict changes.</p>
        <textarea value={text} onChange={(ev) => onText(ev.target.value)} spellCheck={false} rows={14} aria-label="Postmortem JSON" />
      </details>
    </section>
  );
}

/** One bar split by verdict: how much of the postmortem held up, at a glance. */
function VerdictBar({ supported, contradicted, unverifiable }: { supported: number; contradicted: number; unverifiable: number }) {
  const total = supported + contradicted + unverifiable;
  if (total === 0) return null;
  const part = (n: number) => `${(n / total) * 100}%`;
  return (
    <div
      className="verdict-bar"
      role="img"
      aria-label={`${supported} of ${total} claims supported, ${contradicted} contradicted, ${unverifiable} unverifiable`}
    >
      {supported > 0 && <span className="seg ok" style={{ width: part(supported) }} />}
      {contradicted > 0 && <span className="seg bad" style={{ width: part(contradicted) }} />}
      {unverifiable > 0 && <span className="seg maybe" style={{ width: part(unverifiable) }} />}
    </div>
  );
}

/** The structured check behind a sentence: the part the engine actually verifies. */
function Assertion({ claim }: { claim: unknown }) {
  const a = assertionOf(claim);
  if (!a) return null;
  return (
    <div className="assertion" aria-label="Structured assertion">
      <span className="assertion-type">{a.type}</span>
      {a.fields.map(([name, value]) => (
        <span key={name} className="assertion-field">
          <span className="assertion-name">{name}</span> {value}
        </span>
      ))}
    </div>
  );
}
