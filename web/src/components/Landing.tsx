import { useEffect, useRef, useState } from 'react';
import { focusOf, heroCaption } from '../chart';
import { clock } from '../graph';
import { factsOf } from '../spectrum';
import type { BundleJson, Report, SampleIndexEntry, SpecimenData } from '../types';
import { useReducedMotion, usePlayback } from '../usePlayback';
import { TraceLoader } from './art';
import { HowItWorks } from './HowItWorks';
import { Spectrum } from './Spectrum';

interface Props {
  samples: SampleIndexEntry[];
  specimen: SpecimenData;
  /** Each case's recording, analysed, for its cover. Missing while loading or on error. */
  covers: Record<string, { bundle: BundleJson; report: Report }>;
  onOpen: (entry: SampleIndexEntry, postmortem?: string) => void;
  onFiles: (files: FileList) => void;
}

/** The recording of the real demo; the two main buttons open this one. */
const REAL_BUNDLE = 'real-payment-failure.autopsy';

/** The first screen: the question, the one-sentence answer, and the real recording sweeping in. */
export function Landing({ samples, specimen, covers, onOpen, onFiles }: Props) {
  const real = samples.find((s) => s.bundle === REAL_BUNDLE);
  const kiro = real?.postmortems[0];
  const draft = real?.postmortems.find((p) => p.file.endsWith('.from-memory.json'));
  const openReal = () => {
    if (real) onOpen(real, kiro?.file);
  };
  const data = specimen !== 'loading' && specimen !== null ? specimen : null;
  // The question flickers once, when the sweep first reaches the failure.
  const [flicker, setFlicker] = useState(false);

  return (
    <>
      {/* The scene: a streetlight in fog above the instrument. It dims when the failure is reached. */}
      <div className={`scene scene-landing${flicker ? ' flicker' : ''}`} aria-hidden="true" />
      <section className="hero" aria-labelledby="hero-title">
        <div className="hero-copy">
          <h2 id="hero-title" className="display">
            <span className="hero-line">An AI wrote</span> <span className="hero-line">your postmortem.</span>{' '}
            <span className={`hero-q${flicker ? ' flicker' : ''}`}>Is it true?</span>
          </h2>
          <div className="hero-side">
            <p className="lead">
              Autopsy records a microservice incident into one file. An AI writes the postmortem as claims, and an
              engine running in your browser checks every claim against the recording.
            </p>
            <div className="cta-row">
              <button className="cta" disabled={!real} onClick={openReal}>
                Open the real incident
              </button>
              <button className="cta alt" disabled={!real || !draft} onClick={() => real && draft && onOpen(real, draft.file)}>
                Watch a wrong claim get caught
              </button>
            </div>
          </div>
        </div>
        {specimen === 'loading' && (
          <div className="hero-scope loading" aria-hidden="true">
            <TraceLoader label="Reading the recording" />
          </div>
        )}
        {data && <HeroScope bundle={data.bundle} report={data.report} onOpen={openReal} onOnset={() => setFlicker(true)} />}
      </section>

      <section className="how" aria-labelledby="how-title">
        <h2 id="how-title" className="section-title display">
          How it works
        </h2>
        <HowItWorks />
      </section>

      <section className="cases" aria-labelledby="cases-title">
        <div className="cases-stage">
          <div className="section-head">
            <div>
              <h2 id="cases-title" className="section-title display">
                Cases
              </h2>
              <p className="panel-sub">One real recording, and synthetic incidents whose cause is known</p>
            </div>
            <label className="button">
              Open your own file
              <input type="file" accept=".autopsy,.json" multiple hidden onChange={(e) => e.target.files && onFiles(e.target.files)} />
            </label>
          </div>
          <ul className="case-grid">
            {samples.map((s) => {
              const c = covers[s.bundle];
              const f = c ? focusOf(c.report) : null;
              const facts = c ? factsOf(c.bundle, c.report) : null;
              const feature = s.bundle === REAL_BUNDLE;
              return (
                <li key={s.bundle} className={`case-card${feature ? ' feature' : ''}`}>
                  <button className="case-open" onClick={() => onOpen(s, s.postmortems[0]?.file)} aria-label={`Open ${s.name}`}>
                    <span className="case-bar mono">
                      <span className="case-file">{s.bundle}</span>
                      <span className={`tag${s.bundle.startsWith('real-') ? ' real' : ''}`}>
                        {s.bundle.startsWith('real-') ? 'Real recording' : 'Synthetic'}
                      </span>
                    </span>
                    <span className="case-cover" aria-hidden="true">
                      {c ? (
                        <Spectrum bundle={c.bundle} report={c.report} variant={feature ? 'feature' : 'thumb'} maxRows={feature ? 12 : 8} />
                      ) : null}
                    </span>
                    <span className="case-body">
                      <strong className="case-name">{s.name}</strong>
                      <span className="case-sub">
                        {f && f.onset !== null ? `${f.service} broke at ${clock(f.onset)} UTC` : c ? 'No incident detected' : '\u00a0'}
                      </span>
                      {facts && (
                        <span className="case-facts mono">
                          {facts.services} services · {facts.duration} · {facts.changes} {facts.changes === 1 ? 'change' : 'changes'}
                        </span>
                      )}
                      <span className="case-go">Open case</span>
                    </span>
                  </button>
                </li>
              );
            })}
          </ul>
          <p className="hint">You can also drop a .autopsy file, and optionally a postmortem .json, anywhere on this page.</p>
        </div>
      </section>
    </>
  );
}

/**
 * The hero: the real recording sweeping in like a spectrum analyser, one 10-second bucket
 * per step. Pauses on hover, off-screen and with the pause button; one still, complete frame
 * under reduced motion.
 */
function HeroScope({ bundle, report, onOpen, onOnset }: { bundle: BundleJson; report: Report; onOpen: () => void; onOnset: () => void }) {
  const still = useReducedMotion();
  const count = Math.max(1, Math.round((bundle.window.end - bundle.window.start) / 10));
  // The sweep waits for the headline and buttons to land (330 ms + 500 ms) so the eye has one lead at a time.
  const [armed, setArmed] = useState(false);
  const [userPaused, setUserPaused] = useState(false);
  useEffect(() => {
    const t = window.setTimeout(() => setArmed(true), 800);
    return () => window.clearTimeout(t);
  }, []);
  const { index, ref, setHover } = usePlayback(count, {
    stepMs: 90,
    endPauseMs: 3200,
    startAt: still ? count - 1 : 0,
    still,
    frozen: !armed || userPaused,
  });
  const onset = report.incident_onset === null ? null : Math.round((report.incident_onset - bundle.window.start) / 10);
  const fired = useRef(false);
  useEffect(() => {
    if (!still && armed && !fired.current && onset !== null && index === onset) {
      fired.current = true;
      onOnset();
    }
  }, [index, onset, still, armed, onOnset]);

  return (
    <figure className="hero-scope-figure">
      <div ref={ref} className="hero-scope" onMouseEnter={() => setHover(true)} onMouseLeave={() => setHover(false)}>
        <Spectrum
          bundle={bundle}
          report={report}
          reveal={still ? undefined : index}
          variant="hero"
          maxRows={12}
        />
        {!still && (
          <button className="scope-pause" onClick={() => setUserPaused((v) => !v)} aria-pressed={userPaused}>
            {userPaused ? 'Play sweep' : 'Pause sweep'}
          </button>
        )}
      </div>
      <figcaption className="specimen-caption">
        <span className="tag real">Real recording</span> {heroCaption(report)}{' '}
        <button className="text inline" onClick={onOpen}>
          Open it
        </button>
      </figcaption>
    </figure>
  );
}
