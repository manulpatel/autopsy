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
      <section className="card">
        <p className="panel-label">EXHIBIT 03 · EVIDENCE</p>
        <h2>Evidence</h2>
        <p className="muted">Click a service in the graph to see its numbers.</p>
      </section>
    );
  }
  const site = report.sites.find((x) => x.service === service);
  const verdict =
    info.status === 'anomalous'
      ? info.is_root_candidate
        ? 'Broke first: none of the services it calls are broken.'
        : 'Broke too, but a service it calls broke as well. Likely a victim.'
      : info.status === 'healthy'
        ? 'Stayed within its normal range.'
        : 'Not enough normal traffic to judge.';

  return (
    <section className="card">
      <p className="panel-label">EXHIBIT 03 · EVIDENCE</p>
      <h2>
        Evidence: {info.service}
        {info.is_root_candidate && <span className="pill bad">ROOT</span>}
      </h2>
      <p>{verdict}</p>
      <table className="numbers">
        <thead>
          <tr>
            <th />
            <th>Before</th>
            <th>After</th>
          </tr>
        </thead>
        <tbody>
          <tr>
            <td>Requests</td>
            <td>{info.before.requests}</td>
            <td>{info.after.requests}</td>
          </tr>
          <tr>
            <td>Error rate</td>
            <td>{percent(info.before.error_per_mille)}</td>
            <td>{percent(info.after.error_per_mille)}</td>
          </tr>
          <tr>
            <td>Median latency</td>
            <td>{micros(info.before.p50_us)}</td>
            <td>{micros(info.after.p50_us)}</td>
          </tr>
          <tr>
            <td>Slow (p95) latency</td>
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
                {clock(st.at)} UTC: {percent(st.from_per_mille)} → {percent(st.to_per_mille)} (
                {st.rise_per_mille >= 0 ? '+' : '-'}
                {percent(Math.abs(st.rise_per_mille))})
                {st.explained_by.length > 0 && (
                  <span className="muted"> · after {st.explained_by.join(', ')}</span>
                )}
              </li>
            ))}
          </ul>
        </>
      )}
      {info.example_traces.length > 0 && (
        <>
          <h3>Example failed traces</h3>
          <ul className="traces">
            {info.example_traces.map((t) => {
              const href = traceUrl(traceTemplate, t);
              return (
                <li key={t}>
                  <code>{t}</code>
                  {href && (
                    <>
                      {' '}
                      <a href={href} target="_blank" rel="noopener noreferrer">open trace</a>
                    </>
                  )}
                </li>
              );
            })}
          </ul>
          <label className="trace-template">
            <span className="muted">Trace link template (needs access to your tracing UI; stays in this browser):</span>
            <input
              type="text"
              value={traceTemplate}
              onChange={(ev) => onTraceTemplate(ev.target.value)}
              spellCheck={false}
              aria-label="Trace link template"
            />
          </label>
        </>
      )}
    </section>
  );
}
