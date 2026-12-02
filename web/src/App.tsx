import { useCallback, useEffect, useMemo, useState } from 'react';
import { Claims } from './components/Claims';
import { Evidence } from './components/Evidence';
import { ExportMarkdown } from './components/ExportMarkdown';
import { ServiceGraph } from './components/ServiceGraph';
import { Suspects } from './components/Suspects';
import { Timeline } from './components/Timeline';
import { analyze, checkClaims, inspect, loadEngine, version } from './engine';
import { clock } from './graph';
import { loadTemplate, saveTemplate } from './traceLinks';
import type { BundleJson, ClaimResult, Report, SampleIndexEntry } from './types';

const SAMPLES = `${import.meta.env.BASE_URL}samples/`;

function message(e: unknown): string {
  return e instanceof Error ? e.message : String(e);
}

export function App() {
  const [engineReady, setEngineReady] = useState(false);
  const [engineText, setEngineText] = useState('');
  const [samples, setSamples] = useState<SampleIndexEntry[]>([]);
  const [fileName, setFileName] = useState<string | null>(null);

  const [bytes, setBytes] = useState<Uint8Array | null>(null);
  const [bundle, setBundle] = useState<BundleJson | null>(null);
  const [excluded, setExcluded] = useState<string[]>([]);
  const [report, setReport] = useState<Report | null>(null);
  const [selected, setSelected] = useState<string | null>(null);
  const [index, setIndex] = useState(0);

  const [pmText, setPmText] = useState('');
  const [traceTemplate, setTraceTemplate] = useState(loadTemplate);
  const changeTraceTemplate = (template: string) => {
    setTraceTemplate(template);
    saveTemplate(template);
  };
  const [results, setResults] = useState<ClaimResult[] | null>(null);
  const [pmError, setPmError] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [dragging, setDragging] = useState(false);

  // Start the Rust engine (WebAssembly) and fetch the sample list.
  useEffect(() => {
    loadEngine()
      .then(() => {
        setEngineReady(true);
        setEngineText(version());
      })
      .catch((e: unknown) => setError(`Could not start the engine: ${message(e)}`));
    fetch(`${SAMPLES}index.json`)
      .then((r) => (r.ok ? (r.json() as Promise<SampleIndexEntry[]>) : []))
      .then(setSamples)
      .catch(() => setSamples([]));
  }, []);

  // A new bundle: read it, analyze it, jump to the incident, chart the culprit.
  useEffect(() => {
    if (!engineReady || !bytes) return;
    try {
      const b = inspect(bytes);
      const r = analyze(bytes, []);
      setBundle(b);
      // A postmortem stored inside the bundle opens by itself. A postmortem file the
      // visitor dropped alongside it wins (we only fill an empty box).
      if (b.postmortem) {
        const stored = JSON.stringify(b.postmortem, null, 2);
        setPmText((cur) => (cur.trim() === '' ? stored : cur));
      }
      setReport(r);
      setExcluded([]);
      setError(null);
      const first = r.incident_onset ?? b.window.start;
      setIndex(Math.max(0, Math.round((first - b.window.start) / 10) + 3));
      setSelected(r.root_candidates[0] ?? r.services[0]?.service ?? null);
    } catch (e) {
      setBundle(null);
      setReport(null);
      setError(message(e));
    }
  }, [engineReady, bytes]);

  // Ruling a change out re-runs the analysis.
  useEffect(() => {
    if (!engineReady || !bytes || !bundle) return;
    try {
      setReport(analyze(bytes, excluded));
    } catch (e) {
      setError(message(e));
    }
  }, [engineReady, bytes, bundle, excluded]);

  // Any change to the bundle, the exclusions or the postmortem re-checks every claim.
  useEffect(() => {
    if (!engineReady || !bytes || !bundle) return;
    if (pmText.trim() === '') {
      setResults(null);
      setPmError(null);
      return;
    }
    try {
      setResults(checkClaims(bytes, pmText, excluded));
      setPmError(null);
    } catch (e) {
      setResults(null);
      setPmError(message(e));
    }
  }, [engineReady, bytes, bundle, excluded, pmText]);

  const loadFiles = useCallback(async (files: FileList | File[]) => {
    for (const file of Array.from(files)) {
      if (file.name.endsWith('.autopsy')) {
        setFileName(file.name);
        setPmText('');
        setBytes(new Uint8Array(await file.arrayBuffer()));
      } else if (file.name.endsWith('.json')) {
        setPmText(await file.text());
      } else {
        setError(`${file.name}: expected a .autopsy bundle or a postmortem .json file.`);
      }
    }
  }, []);

  const loadSample = async (entry: SampleIndexEntry, postmortem?: string) => {
    try {
      const res = await fetch(`${SAMPLES}${entry.bundle}`);
      if (!res.ok) throw new Error(`could not load ${entry.bundle}`);
      setFileName(entry.bundle);
      setBytes(new Uint8Array(await res.arrayBuffer()));
      if (postmortem) {
        const pm = await fetch(`${SAMPLES}${postmortem}`);
        setPmText(pm.ok ? await pm.text() : '');
      } else {
        setPmText('');
      }
    } catch (e) {
      setError(message(e));
    }
  };

  const toggleExcluded = (change: string) =>
    setExcluded((cur) => (cur.includes(change) ? cur.filter((c) => c !== change) : [...cur, change]));

  const bucket = bundle ? bundle.window.start + index * 10 : 0;
  const headline = useMemo(() => {
    if (!report) return null;
    const top = report.ranking[0];
    if (!report.incident_onset) return 'No incident detected in this bundle.';
    if (report.sites.length >= 2) {
      const names = report.sites.map((x) => x.service).join(' and ');
      return `${report.sites.length} services broke on their own: ${names}. Each has its own suspects below.`;
    }
    if (!top) {
      return `${report.root_candidates.join(', ')} broke at ${clock(report.incident_onset)} UTC. No change qualifies as the cause.`;
    }
    return `${top.service} broke at ${clock(report.incident_onset)} UTC. Most likely cause: ${top.change} (${top.description}).`;
  }, [report]);

  return (
    <div
      className={`page${dragging ? ' dragging' : ''}`}
      onDragOver={(e) => {
        e.preventDefault();
        setDragging(true);
      }}
      onDragLeave={() => setDragging(false)}
      onDrop={(e) => {
        e.preventDefault();
        setDragging(false);
        void loadFiles(e.dataTransfer.files);
      }}
    >
      <header className="masthead">
        <div>
          <h1>
            <span className="logo">⚰</span> AUTOPSY
          </h1>
          <p>A flight recorder for microservice incidents. AI postmortems where every claim is checked against the evidence.</p>
        </div>
        <div className="engine">{engineReady ? `engine ready · ${engineText}` : 'starting engine…'}</div>
      </header>

      {error && (
        <div className="error" role="alert">
          {error}
        </div>
      )}

      {!bundle && (
        <section className="card drop">
          <h2>Open a case file</h2>
          <p>
            Drop a <code>.autopsy</code> bundle here (and optionally a postmortem <code>.json</code>), or
            try a sample. Everything runs in your browser. Nothing is uploaded.
          </p>
          <label className="button">
            Choose files
            <input
              type="file"
              accept=".autopsy,.json"
              multiple
              hidden
              onChange={(e) => e.target.files && void loadFiles(e.target.files)}
            />
          </label>
          <div className="samples">
            {samples.map((s) => (
              <div key={s.bundle} className="sample">
                <strong>{s.name}</strong>
                <div className="sample-buttons">
                  <button onClick={() => void loadSample(s)}>Open bundle only</button>
                  {s.postmortems.map((p) => (
                    <button key={p.file} onClick={() => void loadSample(s, p.file)}>
                      {p.label}
                    </button>
                  ))}
                </div>
              </div>
            ))}
          </div>
          <p className="hint">
            The first sample is a real recording of the OpenTelemetry Demo with a payment fault switched on
            by a feature flag (the engine's answer is shown as it is, false sites included). The others are
            synthetic incidents with a known cause. The sample postmortems are templated, not AI-written.
            AI-written ones come from Kiro through Autopsy's MCP server.
          </p>
        </section>
      )}

      {bundle && report && (
        <>
          <section className="verdict card">
            <div className="verdict-label">CAUSE OF FAILURE</div>
            <div className="verdict-text">{headline}</div>
            {report.judgement && (
              <div className="verdict-sub" data-testid="trust">
                <span className={`pill ${report.judgement.confidence === 'high' ? 'ok' : report.judgement.confidence === 'none' ? 'bad' : 'warn'}`}>
                  {report.judgement.confidence} confidence
                </span>{' '}
                normal = {report.judgement.baseline_buckets * 10} s measured
                {report.judgement.warmup_skipped > 0 && `, after skipping ${report.judgement.warmup_skipped * 10} s of sparse start`}
              </div>
            )}
            <div className="verdict-sub">
              Case file: {fileName} ·{' '}
              <button className="link" onClick={() => { setBytes(null); setBundle(null); setReport(null); setResults(null); setPmText(''); }}>
                open another
              </button>
            </div>
            {bytes && <ExportMarkdown bytes={bytes} postmortemText={pmText} excluded={excluded} fileName={fileName} />}
          </section>

          <div className="grid">
            <section className="card wide">
              <h2>Service map</h2>
              <p className="muted">Arrows point from caller to callee. Color shows each service's error rate at the time you pick below.</p>
              <ServiceGraph bundle={bundle} report={report} bucket={bucket} selected={selected} onSelect={setSelected} />
              <Timeline bundle={bundle} report={report} service={selected} index={index} onIndex={setIndex} />
            </section>
            <Suspects report={report} excluded={excluded} onToggle={toggleExcluded} />
            <Evidence report={report} service={selected} traceTemplate={traceTemplate} onTraceTemplate={changeTraceTemplate} />
          </div>

          <Claims text={pmText} onText={setPmText} results={results} error={pmError} />

          {report.notes.length > 0 && (
            <section className="card">
              <h2>Notes on this analysis</h2>
              <ul>
                {report.notes.map((n) => (
                  <li key={n}>{n}</li>
                ))}
              </ul>
            </section>
          )}
        </>
      )}

      <footer>
        Autopsy · Kiroween 2026 · the analysis engine is Rust compiled to WebAssembly · the ranking is
        deterministic, AI text is never trusted without a check.
      </footer>
    </div>
  );
}
