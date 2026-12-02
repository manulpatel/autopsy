import type { SampleIndexEntry } from '../types';

interface Props {
  samples: SampleIndexEntry[];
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

/** The first screen: say what this is in one breath, then open the best example in one click. */
export function Landing({ samples, onOpen, onFiles }: Props) {
  const real = samples.find((s) => s.bundle === REAL_BUNDLE);
  const kiro = real?.postmortems[0];
  const draft = real?.postmortems.find((p) => p.file.endsWith('.from-memory.json'));
  return (
    <>
      <section className="card hero" aria-labelledby="hero-title">
        <p className="eyebrow">Kiroween 2026 · Frankenstein</p>
        <h2 id="hero-title">An AI wrote your postmortem. Is it true?</h2>
        <p className="lead">
          Autopsy turns an incident into one file. The creature (an AI agent) writes the postmortem, and the
          coroner (a Rust engine running in your browser) checks every claim against the evidence.
        </p>
        <div className="cta-row">
          <button
            className="cta"
            disabled={!real}
            onClick={() => real && void onOpen(real, kiro?.file)}
          >
            Open the real incident
          </button>
          <button
            className="cta alt"
            disabled={!real || !draft}
            onClick={() => real && draft && void onOpen(real, draft.file)}
          >
            Watch a wrong claim get caught
          </button>
        </div>
        <p className="hint">
          A real recording of the OpenTelemetry Demo with a payment fault switched on. About a minute.
          Everything runs in your browser; nothing is uploaded.
        </p>
      </section>

      <section className="card" aria-labelledby="how-title">
        <h2 id="how-title">How it works</h2>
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

      <section className="card" aria-labelledby="parts-title">
        <h2 id="parts-title">Stitched from six parts</h2>
        <ul className="parts">
          {PARTS.map((p) => (
            <li key={p.name}>
              <strong>{p.name}</strong>
              <span>{p.role}</span>
            </li>
          ))}
        </ul>
      </section>

      <section className="card drop" aria-labelledby="open-title">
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
          {samples.map((s) => (
            <div key={s.bundle} className="sample">
              <strong>{s.name}</strong>{' '}
              <span className={`tag${s.bundle.startsWith('real-') ? ' real' : ''}`}>
                {s.bundle.startsWith('real-') ? 'REAL RECORDING' : 'SYNTHETIC'}
              </span>
              <div className="sample-buttons">
                <button onClick={() => void onOpen(s)}>Open bundle only</button>
                {s.postmortems.map((p) => (
                  <button key={p.file} onClick={() => void onOpen(s, p.file)}>
                    {p.label}
                  </button>
                ))}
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
