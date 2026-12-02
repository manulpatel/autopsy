import { clock } from '../graph';
import type { BundleJson, Report } from '../types';
import { ErrorChart } from './ErrorChart';

interface Props {
  bundle: BundleJson;
  report: Report;
  service: string | null;
  /** Index of the selected 10-second bucket. */
  index: number;
  onIndex: (index: number) => void;
}

/** A time scrubber: the selected service's error rate, change ticks, a slider. */
export function Timeline({ bundle, report, service, index, onIndex }: Props) {
  const start = bundle.window.start;
  const span = Math.max(1, bundle.window.end - start);
  const bucketCount = Math.max(1, Math.round(span / 10));
  const selectedSecs = start + index * 10;
  const rankedIds = new Set(report.ranking.map((r) => r.change));
  // The selected service's own onset when it broke; otherwise the incident's.
  const own = service ? report.services.find((s) => s.service === service)?.onset : null;
  const onset = own ?? report.incident_onset;
  return (
    <div className="timeline">
      <ErrorChart bundle={bundle} report={report} service={service} index={index} onset={onset}>
        {(x, w, h) =>
          bundle.changes.map((c) => {
            const cx = x(c.at_unix_secs);
            if (cx < 0 || cx > w) return null;
            return (
              <g key={c.id}>
                <title>{`${c.id} · ${clock(c.at_unix_secs)} UTC · ${c.description}`}</title>
                <line x1={cx} x2={cx} y1={h - 12} y2={h} className={rankedIds.has(c.id) ? 'change-tick suspect' : 'change-tick'} />
              </g>
            );
          })
        }
      </ErrorChart>
      <input
        type="range"
        min={0}
        max={bucketCount - 1}
        value={index}
        onChange={(ev) => onIndex(Number(ev.target.value))}
        aria-label="Move through time"
      />
      <div className="timeline-foot">
        <span>
          <span className="key suspect" aria-hidden="true" /> suspect change{' '}
          <span className="key" aria-hidden="true" /> other change
        </span>
        <span className="mono">
          {clock(selectedSecs)} UTC · T+{index * 10}s
        </span>
      </div>
    </div>
  );
}
