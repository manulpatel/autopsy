import { micros, percent } from '../graph';
import type { Report } from '../types';

interface Props {
  report: Report;
  service: string | null;
}

/** The numbers behind the verdict for one service. */
export function Evidence({ report, service }: Props) {
  const info = report.services.find((s) => s.service === service);
  if (!info) {
    return (
      <section className="card">
        <h2>Evidence</h2>
        <p className="muted">Click a service in the graph to see its numbers.</p>
      </section>
    );
  }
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
      {info.example_traces.length > 0 && (
        <>
          <h3>Example failed traces</h3>
          <ul className="traces">
            {info.example_traces.map((t) => (
              <li key={t}>
                <code>{t}</code>
              </li>
            ))}
          </ul>
        </>
      )}
    </section>
  );
}
