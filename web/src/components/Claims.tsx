import type { ClaimResult, ClaimStatus } from '../types';

interface Props {
  text: string;
  onText: (text: string) => void;
  results: ClaimResult[] | null;
  error: string | null;
}

const LABEL: Record<ClaimStatus, string> = {
  supported: 'SUPPORTED',
  contradicted: 'CONTRADICTED',
  unverifiable: 'UNVERIFIABLE',
};

/** The postmortem under examination: edit the JSON and every claim is re-checked. */
export function Claims({ text, onText, results, error }: Props) {
  const count = (s: ClaimStatus) => results?.filter((r) => r.status === s).length ?? 0;
  return (
    <section className="card claims">
      <h2>Claims under examination</h2>
      <p className="muted">
        An AI wrote this postmortem. Every claim comes with a structured assertion, and the Rust
        engine, running right here in your browser, checks it against the bundle.
      </p>

      {error && <div className="error" role="alert">{error}</div>}

      {results && (
        <>
          <div className="tally">
            <span className="pill ok">{count('supported')} supported</span>
            <span className="pill bad">{count('contradicted')} contradicted</span>
            <span className="pill warn">{count('unverifiable')} unverifiable</span>
          </div>
          <ul className="claim-list">
            {results.map((r, i) => (
              <li key={i} className={`claim ${r.status}`}>
                <span className={`badge ${r.status}`}>{LABEL[r.status]}</span>
                <div>
                  <div className="claim-text">{r.text}</div>
                  <div className="claim-detail">{r.detail}</div>
                </div>
              </li>
            ))}
          </ul>
        </>
      )}

      <details open={!results}>
        <summary>Postmortem JSON (edit it: change a number and watch the verdict flip)</summary>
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
