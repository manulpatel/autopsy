import { useCallback, useEffect, useMemo, useState } from 'react';
import { Claims } from './components/Claims';
import { Evidence } from './components/Evidence';
import { FailureChain } from './components/FailureChain';
import { ExportMarkdown } from './components/ExportMarkdown';
import { Landing } from './components/Landing';
import { ServiceGraph } from './components/ServiceGraph';
import { Spectrum } from './components/Spectrum';
import { Logo, Scalpel, TraceLoader, useSeen } from './components/art';
import { CaseNav, ClaimScore } from './components/CaseNav';
import { Suspects } from './components/Suspects';
import { Timeline } from './components/Timeline';
import { analyze, checkClaims, inspect, loadEngine, version } from './engine';
import { clock, readable } from './graph';
import type { BundleJson, ClaimResult, Report, SampleIndexEntry, HeroData } from './types';

const SAMPLES = `${import.meta.env.BASE_URL}samples/`;
/** The real recording the landing page replays. */
const HERO_BUNDLE = 'real-payment-failure.autopsy';
/** Where "Dissect the code" points. Set at build time (`VITE_SOURCE_URL=... npm run build`);
 *  without it the link is not shown, so a deploy never names an account by accident. */
const SOURCE_URL: string | undefined = import.meta.env.VITE_SOURCE_URL || undefined;

function message(e: unknown): string {
  return e instanceof Error ? e.message : String(e);
}

export function App() {
  const [engineReady, setEngineReady] = useState(false);
  const [engineText, setEngineText] = useState('');
  const [samples, setSamples] = useState<SampleIndexEntry[]>([]);
  const [fileName, setFileName] = useState<string | null>(null);
  /** The shipped case that is open, if any: its other postmortems are offered when none is loaded. */
  const [current, setCurrent] = useState<SampleIndexEntry | null>(null);

  const [bytes, setBytes] = useState<Uint8Array | null>(null);
  const [bundle, setBundle] = useState<BundleJson | null>(null);
  const [excluded, setExcluded] = useState<string[]>([]);
  const [report, setReport] = useState<Report | null>(null);
  const [selected, setSelected] = useState<string | null>(null);
  const [index, setIndex] = useState(0);

  const [pmText, setPmText] = useState('');
  /** The shipped postmortem file now in the box. Cleared when the text is edited by hand. */
  const [activePm, setActivePm] = useState<string | null>(null);
  const editPm = (text: string) => {
    setPmText(text);
    setActivePm(null);
  };
  const [results, setResults] = useState<ClaimResult[] | null>(null);
  const [pmError, setPmError] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [dragging, setDragging] = useState(false);
  const [hero, setHero] = useState<HeroData>('loading');
  /** Every shipped case, analysed once for its cover on the landing page. */
  const [covers, setCovers] = useState<Record<string, { bundle: BundleJson; report: Report }>>({});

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

  // The landing page's replay: the real recording, read and analysed by the engine. A
  // failure only hides the drawing; the copy and buttons do not depend on it.
  useEffect(() => {
    if (!engineReady) return;
    let live = true;
    fetch(`${SAMPLES}${HERO_BUNDLE}`)
      .then((r) => (r.ok ? r.arrayBuffer() : Promise.reject(new Error(`HTTP ${r.status}`))))
      .then((buf) => {
        const b = new Uint8Array(buf);
        const data = { bundle: inspect(b), report: analyze(b, []) };
        if (live) setHero(data);
      })
      .catch(() => {
        if (live) setHero(null);
      });
    return () => {
      live = false;
    };
  }, [engineReady]);

  // Covers for the case list: each shipped recording analysed by the same engine. A failure
  // only leaves that cover empty.
  useEffect(() => {
    if (!engineReady || samples.length === 0) return;
    let live = true;
    for (const s of samples) {
      fetch(`${SAMPLES}${s.bundle}`)
        .then((r) => (r.ok ? r.arrayBuffer() : Promise.reject(new Error(`HTTP ${r.status}`))))
        .then((buf) => {
          const b = new Uint8Array(buf);
          const c = { bundle: inspect(b), report: analyze(b, []) };
          if (live) setCovers((cur) => ({ ...cur, [s.bundle]: c }));
        })
        .catch(() => {});
    }
    return () => {
      live = false;
    };
  }, [engineReady, samples]);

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
      window.scrollTo(0, 0);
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

  // Any change to the bundle, the exclusions or the postmortem checks every claim again.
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
        setCurrent(null);
        setPmText('');
        setActivePm(null);
        setBytes(new Uint8Array(await file.arrayBuffer()));
      } else if (file.name.endsWith('.json')) {
        setPmText(await file.text());
        setActivePm(null);
      } else {
        setError(`${file.name}: expected a .autopsy bundle or a postmortem .json file.`);
      }
    }
  }, []);

  const loadPostmortem = async (file: string | null) => {
    if (file === null) {
      setPmText('');
      setActivePm(null);
      return;
    }
    const pm = await fetch(`${SAMPLES}${file}`);
    setPmText(pm.ok ? await pm.text() : '');
    setActivePm(pm.ok ? file : null);
  };

  const loadSample = async (entry: SampleIndexEntry, postmortem?: string) => {
    try {
      const res = await fetch(`${SAMPLES}${entry.bundle}`);
      if (!res.ok) throw new Error(`could not load ${entry.bundle}`);
      setFileName(entry.bundle);
      setCurrent(entry);
      setBytes(new Uint8Array(await res.arrayBuffer()));
      await loadPostmortem(postmortem ?? null);
    } catch (e) {
      setError(message(e));
    }
  };

  const close = () => {
    setBytes(null);
    setBundle(null);
    setReport(null);
    setResults(null);
    setPmText('');
    setActivePm(null);
    setCurrent(null);
  };

  const toggleExcluded = (change: string) =>
    setExcluded((cur) => (cur.includes(change) ? cur.filter((c) => c !== change) : [...cur, change]));

  const bucket = bundle ? bundle.window.start + index * 10 : 0;
  /** The engine's answer as a title and one line under it. */
  const headline = useMemo((): { title: string; cause: string | null } | null => {
    if (!report) return null;
    const top = report.ranking[0];
    if (!report.incident_onset) return { title: 'No incident detected in this recording.', cause: null };
    if (report.sites.length >= 2) {
      const names = report.sites.map((x) => x.service).join(' and ');
      return { title: `${report.sites.length} services broke on their own: ${names}`, cause: 'Each has its own suspects.' };
    }
    const who = top?.service ?? report.root_candidates.join(', ');
    return {
      title: `${who} broke at ${clock(report.incident_onset)} UTC`,
      cause: top ? `Most likely cause: ${top.change}, ${readable(top.description)}` : 'No change qualifies as the cause.',
    };
  }, [report]);

  const open = bundle && report;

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
      {open && <div className="scene scene-case" aria-hidden="true" />}
      <a className="skip" href="#main">
        Skip to content
      </a>
      <header className="topbar">
        <h1 className="brand">
          {open ? (
            <button className="brand-button" onClick={close} aria-label="Autopsy: back to all cases">
              <Logo /> Autopsy
            </button>
          ) : (
            <>
              <Logo /> Autopsy
            </>
          )}
        </h1>
        {open && fileName && <span className="file-name mono">{fileName}</span>}
        <div className="topbar-right">
          {/* Shown while the engine starts; once ready it stays for tools and screen readers only. */}
          <span className={`engine${engineReady ? ' ready' : ''}`} role="status" title={engineText}>
            {engineReady ? 'engine ready' : <><TraceLoader label="Starting the engine" width={56} /> Starting the engine…</>}
          </span>
          {SOURCE_URL && (
            <a className="dissect" href={SOURCE_URL} target="_blank" rel="noopener noreferrer">
              <Scalpel /> <span className="dissect-text">Dissect the code</span>
            </a>
          )}
        </div>
      </header>

      <main id="main">
        {error && (
          <div className="error" role="alert">
            {error}
          </div>
        )}

        {!open && (
          <Landing samples={samples} hero={hero} covers={covers} onOpen={(e, pm) => void loadSample(e, pm)} onFiles={(f) => void loadFiles(f)} />
        )}

        {open && (
          <>
            <CaseNav right={bytes ? <ExportMarkdown bytes={bytes} postmortemText={pmText} excluded={excluded} fileName={fileName} /> : null} />
            <section className="case-head verdict" id="what-broke">
              <div className="case-head-main">
                <button className="text back" onClick={close}>
                  ← All cases
                </button>
                <h2 className="verdict-text">{headline?.title}</h2>
                {headline?.cause && <p className="verdict-cause">{headline.cause}</p>}
                <p className="verdict-meta" data-testid="trust">
                  {report.judgement && (
                    <span className={`pill ${report.judgement.confidence === 'high' ? 'ok' : report.judgement.confidence === 'none' ? 'bad' : 'warn'}`}>
                      {report.judgement.confidence} confidence
                    </span>
                  )}
                  {report.incident_onset !== null && (
                    <span className="onset-row">
                      Onset <span className="mono">{clock(report.incident_onset)} UTC</span>
                    </span>
                  )}
                  {report.judgement && (
                    <span>
                      Normal period: first {report.judgement.baseline_buckets * 10} s
                      {report.judgement.warmup_skipped > 0 && ` (after ${report.judgement.warmup_skipped * 10} s of sparse start)`}
                    </span>
                  )}
                </p>
              </div>
              <ClaimScore results={results} hasText={pmText.trim() !== ''} />
            </section>

            <FailureChain bundle={bundle} report={report} onSelect={setSelected} />

            <section className="panel spectrum-panel" aria-labelledby="spectrum-title">
              <header className="panel-head">
                <h2 id="spectrum-title">Every service, every 10 seconds</h2>
                <p className="panel-sub">Brighter is more errors, red is failing. Click a cell to jump the map and numbers to that service and time.</p>
              </header>
              <div className="scroll-x">
                <Spectrum
                  bundle={bundle}
                  report={report}
                  playhead={index}
                  onPick={(service, i) => {
                    setSelected(service);
                    setIndex(i);
                  }}
                />
              </div>
            </section>

            <div className="case-row" id="claims">
              <Claims
                text={pmText}
                onText={editPm}
                results={results}
                error={pmError}
                available={current?.postmortems ?? []}
                active={activePm}
                onLoad={(f) => void loadPostmortem(f)}
              />
              <div className="side">
                <Suspects report={report} excluded={excluded} onToggle={toggleExcluded} />
                {report.notes.length > 0 && (
                  <section className="panel" aria-labelledby="notes-title">
                    <header className="panel-head">
                      <h2 id="notes-title">Notes</h2>
                      <p className="panel-sub">What the engine could not judge</p>
                    </header>
                    <ul className="notes">
                      {report.notes.map((n) => (
                        <li key={n}>{readable(n)}</li>
                      ))}
                    </ul>
                  </section>
                )}
              </div>
            </div>

            <div className="case-row" id="evidence">
              <section className="panel" aria-labelledby="map-title">
                <header className="panel-head">
                  <h2 id="map-title">Service map</h2>
                  <p className="panel-sub">Red: failing at the selected time. ROOT: broke first. Click a service; drag the slider to replay.</p>
                </header>
                <div className="scroll-x">
                  <ServiceGraph bundle={bundle} report={report} bucket={bucket} selected={selected} onSelect={setSelected} />
                </div>
                <Timeline bundle={bundle} report={report} service={selected} index={index} onIndex={setIndex} />
              </section>
              <div className="side">
                <Evidence report={report} service={selected} />
              </div>
            </div>
          </>
        )}
      </main>

      <SignOff />
    </div>
  );
}

/** The footer: the mark drawn large when it comes into view, then the small print and credits. */
function SignOff() {
  const { ref, seen } = useSeen<HTMLElement>();
  return (
    <footer ref={ref} className={`signoff${seen ? ' seen' : ''}`}>
      <div className="signoff-mark">
        <Logo size={64} className="big" />
        <span className="signoff-name">Autopsy</span>
      </div>
      <p>
        Runs in your browser. Nothing is uploaded. MIT licensed.
        <br />
        Photos: "Street Light in Fog" by josbert.lonnee (public domain) and "a foggy night in the woods" by maphler (CC0), both on Flickr, found via Openverse.
      </p>
    </footer>
  );
}
