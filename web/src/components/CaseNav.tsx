import { useEffect, useState, type ReactNode } from 'react';
import type { ClaimResult } from '../types';
import { VerdictMark } from './art';

/** The three things a first-time reader needs, in the order they read them. */
export const CASE_STEPS = [
  { id: 'what-broke', label: 'What broke' },
  { id: 'claims', label: 'Is the postmortem true' },
  { id: 'evidence', label: 'The evidence' },
] as const;

/**
 * A sticky bar for the case view: the three steps as anchors (the one on screen is marked) and,
 * on the right, the export buttons. Plain links, so it works with the keyboard and without JS motion.
 */
export function CaseNav({ right }: { right?: ReactNode }) {
  const [active, setActive] = useState<string>(CASE_STEPS[0].id);
  useEffect(() => {
    if (typeof IntersectionObserver === 'undefined') return;
    const io = new IntersectionObserver(
      (entries) => {
        const hit = entries.filter((e) => e.isIntersecting).sort((a, b) => a.boundingClientRect.top - b.boundingClientRect.top)[0];
        if (hit) setActive(hit.target.id);
      },
      { rootMargin: '-20% 0px -60% 0px' },
    );
    for (const s of CASE_STEPS) {
      const el = document.getElementById(s.id);
      if (el) io.observe(el);
    }
    return () => io.disconnect();
  }, []);
  return (
    <nav className="case-nav" aria-label="Sections of this case">
      <ol className="case-steps">
        {CASE_STEPS.map((s, i) => (
          <li key={s.id}>
            <a href={`#${s.id}`} className={active === s.id ? 'on' : undefined} aria-current={active === s.id ? 'true' : undefined}>
              <span className="step-n mono">{i + 1}</span>
              {s.label}
            </a>
          </li>
        ))}
      </ol>
      {right && <div className="case-nav-right">{right}</div>}
    </nav>
  );
}

/** The answer to "is it true?": how many claims held up, counted from the engine's results. */
export function ClaimScore({ results, hasText }: { results: ClaimResult[] | null; hasText: boolean }) {
  if (!results || results.length === 0) {
    return (
      <a className="claim-score" href="#claims">
        <span className="claim-score-n display">{hasText ? '–' : '0'}</span>
        <span className="claim-score-label">{hasText ? 'Checking the postmortem' : 'No postmortem loaded. Choose one below'}</span>
      </a>
    );
  }
  const n = results.length;
  const ok = results.filter((r) => r.status === 'supported').length;
  const bad = results.filter((r) => r.status === 'contradicted').length;
  const maybe = n - ok - bad;
  const tone = bad > 0 ? 'bad' : maybe > 0 ? 'maybe' : 'ok';
  return (
    <a className={`claim-score ${tone}`} href="#claims" aria-label={`${ok} of ${n} claims supported, ${bad} contradicted, ${maybe} unverifiable. Go to the claims`}>
      <span className="claim-score-n display">
        {ok}
        <small>/{n}</small>
      </span>
      <span className="claim-score-label">claims supported by the recording</span>
      <span className="claim-score-rest">
        {bad > 0 && (
          <span className="bad">
            <VerdictMark kind="bad" /> {bad} contradicted
          </span>
        )}
        {maybe > 0 && (
          <span className="maybe">
            <VerdictMark kind="maybe" /> {maybe} unverifiable
          </span>
        )}
        {bad === 0 && maybe === 0 && (
          <span className="ok">
            <VerdictMark kind="ok" /> nothing contradicted
          </span>
        )}
      </span>
    </a>
  );
}
