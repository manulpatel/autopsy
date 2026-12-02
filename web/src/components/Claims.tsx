import { useEffect, useRef, useState } from 'react';
import { assertionOf, claimsOf, tally } from '../claims';
import type { ClaimResult, ClaimStatus } from '../types';

interface Props {
  text: string;
  onText: (text: string) => void;
  results: ClaimResult[] | null;
  error: string | null;
}

/** What each verdict means, for a reader who has not seen this page before (hover or focus). */
const MEANING: Record<ClaimStatus, string> = {
  supported: 'The engine checked this claim against the bundle and the bundle agrees.',
  contradicted: 'The engine checked this claim against the bundle and the bundle disagrees. The real numbers are below.',
  unverifiable: 'The bundle does not hold what is needed to check this claim, so it counts for nothing.',
};
const LABEL: Record<ClaimStatus, string> = {
  supported: 'SUPPORTED',
  contradicted: 'CONTRADICTED',
  unverifiable: 'UNVERIFIABLE',
};

/** The postmortem under examination: edit the JSON and every claim is re-checked. */
export function Claims({ text, onText, results, error }: Props) {
  const counts = results ? tally(results) : null;
  // Stamps land once per distinct set of verdicts; the sweep crosses the list once each
  // time the claims are checked again (an edit), but not when the list first appears.
  const stampKey = results ? results.map((r) => r.status).join('|') : '';
  const [sweeps, setSweeps] = useState(0);
  const hadResults = useRef(false);
  useEffect(() => {
    if (!results) {
      hadResults.current = false;
      return;
    }
    if (hadResults.current) setSweeps((n) => n + 1);
    hadResults.current = true;
  }, [results]);
  // The results come back in the order of the claims in the text, so the same index finds
  // the structured assertion each sentence is checked by.
  const claims = claimsOf(text);
  return (
    <section className="card claims">
      <p className="panel-label">EXHIBIT 04 · CLAIMS</p>
      <h2>Claims under examination</h2>
      <p className="tagline">The creature writes. The coroner checks.</p>
      <p className="muted">
        An AI wrote this postmortem. Every claim has a sentence and a structured assertion. The Rust
        engine, running right here in your browser, checks the assertion against the bundle (the
        verdict) and checks that the sentence says the same thing (the wording).
      </p>

      {error && <div className="error" role="alert">{error}</div>}

      {results && counts && (
        <>
          <div className="tally">
            <span className="pill ok">{counts.supported} supported</span>
            <span className="pill bad">{counts.contradicted} contradicted</span>
            <span className="pill warn">{counts.unverifiable} unverifiable</span>
            <span className={`pill ${counts.wordingMismatches > 0 ? 'stitch' : 'quiet'}`}>
              {counts.wordingMismatches} wording mismatch{counts.wordingMismatches === 1 ? '' : 'es'}
            </span>
          </div>
          <div className="claim-wrap">
          {sweeps > 0 && <span key={sweeps} className="recheck-sweep" aria-hidden="true" />}
          <ul key={stampKey} className="claim-list stamp-in">
            {results.map((r, i) => (
              <li key={i} className={`claim ${r.status}${r.wording.status === 'mismatch' ? ' misworded' : ''}`} style={{ ['--i' as string]: i }}>
                <span className={`badge ${r.status}`} title={MEANING[r.status]}>
                  {LABEL[r.status]}
                </span>
                <div>
                  <div className="claim-text">{r.text}</div>
                  <Assertion claim={claims[i]} />
                  <div className="claim-detail">{r.detail}</div>
                  {r.wording.status === 'mismatch' && (
                    <div className="wording-mismatch" role="note">
                      <span className="badge wording">WORDING MISMATCH</span> {r.wording.detail}
                    </div>
                  )}
                </div>
              </li>
            ))}
          </ul>
          </div>
        </>
      )}

      {!results && !error && text.trim() === '' && (
        <div className="empty" role="status">
          <strong>No postmortem is loaded for this case file.</strong> Paste one in the box below, or go back and
          open one of the postmortems next to this case file (for example the one Kiro wrote through MCP).
        </div>
      )}
      <details open={!results}>
        <summary>Postmortem JSON (edit it: change a number in a sentence and watch the wording flip)</summary>
        <textarea
          value={text}
          onChange={(ev) => onText(ev.target.value)}
          spellCheck={false}
          rows={14}
          aria-label="Postmortem JSON"
        />
      </details>
    </section>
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
