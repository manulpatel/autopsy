import type { SampleIndexEntry, SpecimenData } from '../types';
import { Specimen } from './Specimen';

interface Props {
  samples: SampleIndexEntry[];
  specimen: SpecimenData;
  onOpen: (entry: SampleIndexEntry, postmortem?: string) => void;
  onFiles: (files: FileList) => void;
}

/** The recording of the real demo; the two main buttons open this one. */
const REAL_BUNDLE = 'real-payment-failure.autopsy';

const STEPS: { title: string; text: string }[] = [
  { title: 'Record', text: 'Traces and the changes around them, such as flag flips and deploys, go into one small file.' },
  { title: 'Write', text: 'An AI agent (here Kiro, over MCP) reads the file and writes the postmortem as claims.' },
  { title: 'Check', text: 'The engine checks every claim against the file: supported, contradicted or unverifiable.' },
];

/** The first screen: what this is in one sentence, then the best example in one click. */
export function Landing({ samples, specimen, onOpen, onFiles }: Props) {
  const real = samples.find((s) => s.bundle === REAL_BUNDLE);
  const kiro = real?.postmortems[0];
  const draft = real?.postmortems.find((p) => p.file.endsWith('.from-memory.json'));
  const openReal = () => {
    if (real) onOpen(real, kiro?.file);
  };
  const data = specimen !== 'loading' && specimen !== null ? specimen : null;

  return (
    <>
      <section className={`hero${specimen === null ? ' no-specimen' : ''}`} aria-labelledby="hero-title">
        <div className="hero-copy">
          <h2 id="hero-title">
            An AI wrote your postmortem. <span className="hero-q">Is it true?</span>
          </h2>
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
          <p className="hint">A recording of the OpenTelemetry Demo with its payment service failing. Nothing is uploaded.</p>
        </div>
        {specimen === 'loading' && <div className="specimen loading" aria-hidden="true" />}
        {data && <Specimen bundle={data.bundle} report={data.report} onOpen={openReal} />}
      </section>

      <section className="how" aria-labelledby="how-title">
        <h2 id="how-title" className="section-title">
          How it works
        </h2>
        <ol className="steps-row">
          {STEPS.map((s, i) => (
            <li key={s.title} className="step">
              <span className="step-no" aria-hidden="true">
                {i + 1}
              </span>
              <div>
                <strong>{s.title}</strong>
                <p>{s.text}</p>
              </div>
            </li>
          ))}
        </ol>
      </section>

      <section className="cases" aria-labelledby="cases-title">
        <div className="section-head">
          <div>
            <h2 id="cases-title" className="section-title">
              Cases
            </h2>
            <p className="panel-sub">One real recording, and synthetic incidents whose cause is known.</p>
          </div>
          <label className="button">
            Open your own file
            <input type="file" accept=".autopsy,.json" multiple hidden onChange={(e) => e.target.files && onFiles(e.target.files)} />
          </label>
        </div>
        <ul className="sample-list">
          {samples.map((s) => (
            <li key={s.bundle} className="sample">
              <div className="sample-name">
                <strong>{s.name}</strong>
                <span className={`tag${s.bundle.startsWith('real-') ? ' real' : ''}`}>
                  {s.bundle.startsWith('real-') ? 'REAL RECORDING' : 'SYNTHETIC'}
                </span>
              </div>
              <button onClick={() => onOpen(s, s.postmortems[0]?.file)} aria-label={`Open ${s.name}`}>
                Open
              </button>
            </li>
          ))}
        </ul>
        <p className="hint">You can also drop a .autopsy file, and optionally a postmortem .json, anywhere on this page.</p>
      </section>
    </>
  );
}
