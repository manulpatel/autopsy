import type { SampleIndexEntry, SpecimenData } from '../types';
import { Specimen } from './Specimen';

interface Props {
  samples: SampleIndexEntry[];
  specimen: SpecimenData;
  onOpen: (entry: SampleIndexEntry, postmortem?: string) => void;
  onFiles: (files: FileList) => void;
}

/** The recording of the real demo; the two call-to-action buttons open this one. */
const REAL_BUNDLE = 'real-payment-failure.autopsy';

/**
 * The parts Autopsy is stitched from (the Frankenstein category). Each line says what the
 * part does here, in plain words, so the theme never replaces the information.
 */
const PARTS: { name: string; role: string }[] = [
  { name: 'OpenTelemetry', role: 'the evidence: traces and change events from a real system' },
  { name: 'Rust', role: 'the recorder and the deterministic analysis engine' },
  { name: 'WebAssembly', role: 'the same engine, running in your browser' },
  { name: 'React', role: 'this case-file viewer' },
  { name: 'MCP', role: 'how an AI agent reads the engine, read-only' },
  { name: 'Kiro', role: 'writes the postmortem, and built the project' },
];

const STEPS: { title: string; text: string }[] = [
  {
    title: 'Record',
    text: 'Traces from the real system, plus the flag flips and deploys around them, become one small .autopsy file.',
  },
  {
    title: 'Write',
    text: 'An AI agent (Kiro, through MCP) investigates and writes the postmortem as structured claims, not free text.',
  },
  {
    title: 'Check',
    text: 'A deterministic Rust engine, in your browser, checks every claim against the file. A wrong number is caught, not believed.',
  },
];

const two = (n: number) => String(n).padStart(2, '0');

/** The first screen: say what this is in one breath, then open the best example in one click. */
export function Landing({ samples, specimen, onOpen, onFiles }: Props) {
  const real = samples.find((s) => s.bundle === REAL_BUNDLE);
  const kiro = real?.postmortems[0];
  const draft = real?.postmortems.find((p) => p.file.endsWith('.from-memory.json'));
  const openReal = () => {
    if (real) onOpen(real, kiro?.file);
  };
  const data = specimen !== 'loading' && specimen !== null ? specimen : null;
  // Facts are counted from the file, never typed in.
  const services = data ? new Set(data.bundle.series.map((s) => s.service)).size : 0;
  const changes = data ? data.bundle.changes.length : 0;

  return (
    <>
      <section className={`hero${specimen === null ? ' no-specimen' : ''}`} aria-labelledby="hero-title">
        <div className="hero-copy">
          <p className="eyebrow">KIROWEEN 2026 · FRANKENSTEIN · SPECIMEN 001</p>
          <h2 id="hero-title">
            An AI wrote your postmortem. <span className="hero-q">Is it true?</span>
          </h2>
          <p className="lead">
            Autopsy turns an incident into one file. The creature (an AI agent) writes the postmortem, and the
            coroner (a Rust engine running in your browser) checks every claim against the evidence.
          </p>
          <div className="cta-row">
            <button className="cta" disabled={!real} onClick={openReal}>
              Open the real incident
            </button>
            <button
              className="cta alt"
              disabled={!real || !draft}
              onClick={() => real && draft && onOpen(real, draft.file)}
            >
              Watch a wrong claim get caught
            </button>
          </div>
          <p className="hint">
            A real recording of the OpenTelemetry Demo with a payment fault switched on. About a minute.
            Everything runs in your browser; nothing is uploaded.
          </p>
          {data && (
            <dl className="facts">
              <div>
                <dt>{services} services</dt>
                <dd>traced</dd>
              </div>
              <div>
                <dt>{changes} changes</dt>
                <dd>recorded</dd>
              </div>
              <div>
                <dt>0 servers</dt>
                <dd>runs in your browser</dd>
              </div>
            </dl>
          )}
        </div>
        {specimen === 'loading' && (
          <div className="stage loading" aria-hidden="true">
            <span className="stage-label">PREPARING SPECIMEN…</span>
            <span className="scanbar" />
          </div>
        )}
        {data && <Specimen bundle={data.bundle} report={data.report} onOpen={openReal} />}
      </section>

      <section className="card" aria-labelledby="how-title">
        <p className="panel-label">PROCEDURE</p>
        <h2 id="how-title">How it works</h2>
        <ol className="steps-row">
          {STEPS.map((s, i) => (
            <li key={s.title} className="step">
              <span className="step-no" aria-hidden="true">
                {two(i + 1)}
              </span>
              <div>
                <strong>{s.title}</strong>
                <p>{s.text}</p>
              </div>
            </li>
          ))}
        </ol>
      </section>

      <section className="card" aria-labelledby="parts-title">
        <p className="panel-label">ANATOMY</p>
        <h2 id="parts-title">Stitched from six parts</h2>
        <ul className="parts">
          {PARTS.map((p, i) => (
            <li key={p.name}>
              <span className="part-no" aria-hidden="true">
                PART {two(i + 1)}
              </span>
              <strong>{p.name}</strong>
              <span>{p.role}</span>
            </li>
          ))}
        </ul>
      </section>

      <section className="card drop" aria-labelledby="open-title">
        <p className="panel-label">EVIDENCE LOCKER</p>
        <h2 id="open-title">Case files</h2>
        <p>
          Pick one, or drop your own <code>.autopsy</code> bundle (and optionally a postmortem{' '}
          <code>.json</code>) anywhere on this page.
        </p>
        <label className="button">
          Choose files
          <input
            type="file"
            accept=".autopsy,.json"
            multiple
            hidden
            onChange={(e) => e.target.files && onFiles(e.target.files)}
          />
        </label>
        <div className="samples">
          {samples.map((s, i) => (
            <div key={s.bundle} className="sample">
              <span className="case-no" aria-hidden="true">
                CASE {two(i + 1)}
              </span>
              <div className="sample-body">
                <strong>{s.name}</strong>{' '}
                <span className={`tag${s.bundle.startsWith('real-') ? ' real' : ''}`}>
                  {s.bundle.startsWith('real-') ? 'REAL RECORDING' : 'SYNTHETIC'}
                </span>
                <div className="sample-buttons">
                  <button onClick={() => onOpen(s)}>Open bundle only</button>
                  {s.postmortems.map((p) => (
                    <button key={p.file} onClick={() => onOpen(s, p.file)}>
                      {p.label}
                    </button>
                  ))}
                </div>
              </div>
            </div>
          ))}
        </div>
        <p className="hint">
          The real recording is shown as the engine answers it, false sites included. The synthetic cases have
          a known cause. The postmortems on the real one were written by Kiro through MCP; the synthetic ones
          are templated.
        </p>
      </section>
    </>
  );
}
