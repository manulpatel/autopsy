import { clock, micros, percent } from '../graph';
import type { Report } from '../types';
import { traceUrl } from '../traceLinks';

interface Props {
  report: Report;
  service: string | null;
  /** Where a trace can be opened, for example the reader's Jaeger. Kept in this browser only. */
  traceTemplate: string;
  onTraceTemplate: (template: string) => void;
}

/** The numbers behind the verdict for one service. */
export function Evidence({ report, service, traceTemplate, onTraceTemplate }: Props) {
  const info = report.services.find((s) => s.service === service);
  if (!info) {
    return (
      <section className="panel" aria-labelledby="evidence-title">
        <header className="panel-head">
          <h2 id="evidence-title">Evidence</h2>
          <p className="panel-sub">Click a service on the map to see its numbers.</p>
        </header>
      </section>
    );
  }
  const site = report.sites.find((x) => x.service === service);
  const verdict =
    info.status === 'anomalous'
      ? info.is_root_candidate
        ? 'Broke first: none of the services it calls broke.'
        : 'Broke too, but a service it calls broke as well. Likely a victim.'
      : info.status === 'healthy'
        ? 'Stayed within its normal range.'
        : 'Too little normal traffic to judge.';
  return (
    <section className="panel" aria-labelledby="evidence-title">
      <header className="panel-head">
        <h2 id="evidence-title">
          Evidence: {info.service}
          {info.is_root_candidate && <span className="tag bad">ROOT</span>}
        </h2>
        <p className="panel-sub">{verdict}</p>
      </header>
      <table className="numbers">
        <thead>
          <tr>
            <th scope="col" />
            <th scope="col">Before</th>
            <th scope="col">After</th>
          </tr>
        </thead>
        <tbody>
          <tr>
            <th scope="row">Requests</th>
            <td>{info.before.requests}</td>
            <td>{info.after.requests}</td>
          </tr>
          <tr>
            <th scope="row">Error rate</th>
            <td>{percent(info.before.error_per_mille)}</td>
            <td>{percent(info.after.error_per_mille)}</td>
          </tr>
          <tr>
            <th scope="row">Median latency</th>
            <td>{micros(info.before.p50_us)}</td>
            <td>{micros(info.after.p50_us)}</td>
          </tr>
          <tr>
            <th scope="row">p95 latency</th>
            <td>{micros(info.before.p95_us)}</td>
            <td>{micros(info.after.p95_us)}</td>
          </tr>
        </tbody>
      </table>
      {site && site.steps.length > 0 && (
        <>
          <h3>Steps in the error rate</h3>
          <ul className="steps">
            {site.steps.map((st) => (
              <li key={st.at}>
                <span className="mono">{clock(st.at)}</span> {percent(st.from_per_mille)} → {percent(st.to_per_mille)}
                {st.explained_by.length > 0 && <span className="muted"> after {st.explained_by.join(', ')}</span>}
              </li>
            ))}
          </ul>
        </>
      )}
      {info.example_traces.length > 0 && (
        <details className="more">
          <summary>Example failed traces ({info.example_traces.length})</summary>
          <ul className="traces">
            {info.example_traces.map((t) => {
              const href = traceUrl(traceTemplate, t);
              return (
                <li key={t}>
                  <code>{t}</code>
                  {href && (
                    <a href={href} target="_blank" rel="noopener noreferrer">
                      open
                    </a>
                  )}
                </li>
              );
            })}
          </ul>
          <label className="trace-template">
            <span className="muted small-text">Link template for your tracing UI (kept in this browser)</span>
            <input
              type="text"
              value={traceTemplate}
              onChange={(ev) => onTraceTemplate(ev.target.value)}
              spellCheck={false}
              aria-label="Trace link template"
            />
          </label>
        </details>
      )}
    </section>
  );
}
