import { clock, groupedSites, revertText } from '../graph';
import type { Report, UnrankedReason } from '../types';

interface Props {
  report: Report;
  excluded: string[];
  onToggle: (change: string) => void;
}

const REASONS: Record<UnrankedReason, string> = {
  excluded: 'excluded by you',
  no_matching_service: 'touches no broken service',
  after_onset: 'happened after the service broke',
};

/** Ranked suspect changes, with a switch to rule one out and re-rank. */
export function Suspects({ report, excluded, onToggle }: Props) {
  const sites = groupedSites(report);
  return (
    <section className="card">
      <p className="panel-label">EXHIBIT 02 · SUSPECTS</p>
      <h2>Suspects</h2>
      {report.ranking.length === 0 && !sites && (
        <p className="muted">No change qualifies as a suspect in this bundle.</p>
      )}
      {sites && (
        <p className="hint">
          {sites.length} services broke on their own, so each gets its own list. A change that
          touches several of them can appear in more than one.
        </p>
      )}
      {sites &&
        sites.map((site) => (
          <div key={site.service} className="site-group">
            <h3>
              {site.service} <span className="muted">broke at {clock(site.onset)} UTC</span>
            </h3>
            {site.suspects.length === 0 && <p className="muted">No change qualifies for this service.</p>}
            <ol className="suspects">
              {site.suspects.map((r, i) => {
                const revert = revertText(r.evidence);
                return (
                  <li key={r.change} className={i === 0 ? 'top' : ''}>
                    <div className="suspect-row">
                      <span className="rank">#{i + 1}</span>
                      <div className="suspect-main">
                        <div>
                          <code>{r.change}</code> · {r.description}
                        </div>
                        <div className="muted">
                          {clock(r.at_unix_secs)} UTC · {r.seconds_before_onset}s before {site.service} broke
                        </div>
                        {revert && (
                          <div className={`revert ${r.evidence.status}`}>{revert}</div>
                        )}
                        <div className="score-track" title={`score ${r.score} of 1000`}>
                          <div className="score-fill" style={{ width: `${r.score / 10}%` }} />
                        </div>
                      </div>
                      <button className="ghost" onClick={() => onToggle(r.change)}>
                        Rule out
                      </button>
                    </div>
                  </li>
                );
              })}
            </ol>
          </div>
        ))}
      <ol className="suspects">
        {(sites ? [] : report.ranking).map((r, i) => (
          <li key={r.change} className={i === 0 ? 'top' : ''}>
            <div className="suspect-row">
              <span className="rank">#{i + 1}</span>
              <div className="suspect-main">
                <div>
                  <code>{r.change}</code> on <strong>{r.service}</strong>
                </div>
                <div className="muted">{r.description}</div>
                <div className="muted">
                  {clock(r.at_unix_secs)} UTC · {r.seconds_before_onset}s before {r.service} broke
                </div>
                {revertText(r.evidence) && (
                  <div className={`revert ${r.evidence.status}`}>{revertText(r.evidence)}</div>
                )}
                <div className="score-track" title={`score ${r.score} of 1000`}>
                  <div className="score-fill" style={{ width: `${r.score / 10}%` }} />
                </div>
              </div>
              <button className="ghost" onClick={() => onToggle(r.change)}>
                Rule out
              </button>
            </div>
          </li>
        ))}
      </ol>
      {report.unranked.length > 0 && (
        <details>
          <summary>Not suspects ({report.unranked.length})</summary>
          <ul className="unranked">
            {report.unranked.map((u) => (
              <li key={u.change}>
                <code>{u.change}</code> · {REASONS[u.reason]}
                {u.reason === 'excluded' && (
                  <button className="ghost small" onClick={() => onToggle(u.change)}>
                    Bring back
                  </button>
                )}
              </li>
            ))}
          </ul>
        </details>
      )}
      {excluded.length > 0 && (
        <p className="hint">
          Ruling a change out only re-ranks the others. It does not simulate what would have
          happened without it.
        </p>
      )}
    </section>
  );
}
