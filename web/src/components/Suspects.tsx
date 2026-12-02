import { clock, groupedSites, readable, revertText } from '../graph';
import type { RankedChange, Report, SiteSuspect, UnrankedReason } from '../types';

interface Props {
  report: Report;
  excluded: string[];
  onToggle: (change: string) => void;
}

const REASONS: Record<UnrankedReason, string> = {
  excluded: 'ruled out by you',
  no_matching_service: 'touches no broken service',
  after_onset: 'happened after the service broke',
};

/** Ranked suspect changes, with a switch to rule one out and re-rank. */
export function Suspects({ report, excluded, onToggle }: Props) {
  const sites = groupedSites(report);
  return (
    <section className="panel" aria-labelledby="suspects-title">
      <header className="panel-head">
        <h2 id="suspects-title">Suspect changes</h2>
        <p className="panel-sub">Changes made before the failure, closest first.</p>
      </header>
      {report.ranking.length === 0 && !sites && <p className="muted">No change qualifies as a suspect.</p>}
      {sites ? (
        sites.map((site) => (
          <div key={site.service} className="site-group">
            <h3>
              {site.service} <span className="muted">broke at {clock(site.onset)} UTC</span>
            </h3>
            {site.suspects.length === 0 && <p className="muted">No change qualifies for this service.</p>}
            <ol className="suspects">
              {site.suspects.map((r, i) => (
                <Row key={r.change} rank={i + 1} r={r} service={site.service} onToggle={onToggle} />
              ))}
            </ol>
          </div>
        ))
      ) : (
        <ol className="suspects">
          {report.ranking.map((r, i) => (
            <Row key={r.change} rank={i + 1} r={r} service={r.service} onToggle={onToggle} />
          ))}
        </ol>
      )}
      {report.unranked.length > 0 && (
        <details className="more">
          <summary>Not suspects ({report.unranked.length})</summary>
          <ul className="unranked">
            {report.unranked.map((u) => (
              <li key={u.change}>
                <code>{u.change}</code> {REASONS[u.reason]}
                {u.reason === 'excluded' && (
                  <button className="text small" onClick={() => onToggle(u.change)}>
                    Bring back
                  </button>
                )}
              </li>
            ))}
          </ul>
        </details>
      )}
      {excluded.length > 0 && (
        <p className="hint">Ruling a change out re-ranks the others. It does not simulate what would have happened without it.</p>
      )}
    </section>
  );
}

function Row({ rank, r, service, onToggle }: { rank: number; r: RankedChange | SiteSuspect; service: string; onToggle: (c: string) => void }) {
  const revert = revertText(r.evidence);
  return (
    <li className={rank === 1 ? 'top' : ''}>
      <span className="rank">{rank}</span>
      <div className="suspect-main">
        <div className="suspect-title">
          <code>{r.change}</code> {readable(r.description)}
        </div>
        <div className="muted small-text">
          {clock(r.at_unix_secs)} UTC · {r.seconds_before_onset} s before {service} broke · score {r.score}
        </div>
        {revert && <div className={`revert ${r.evidence.status}`}>{revert}</div>}
        <div className="score" title={`score ${r.score} of 1000`} aria-hidden="true">
          <i style={{ width: `${r.score / 10}%` }} />
        </div>
      </div>
      <button className="text" onClick={() => onToggle(r.change)} aria-label={`Rule out ${r.change}`}>
        Rule out
      </button>
    </li>
  );
}
