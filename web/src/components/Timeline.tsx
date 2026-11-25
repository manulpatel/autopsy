import { clock, seriesOf } from '../graph';
import type { BundleJson, Report } from '../types';

interface Props {
  bundle: BundleJson;
  report: Report;
  service: string | null;
  /** Index of the selected 10-second bucket. */
  index: number;
  onIndex: (index: number) => void;
}

const W = 760;
const H = 84;

/** A time scrubber: error-rate chart of one service, change markers, a slider. */
export function Timeline({ bundle, report, service, index, onIndex }: Props) {
  const start = bundle.window.start;
  const end = bundle.window.end;
  const span = Math.max(1, end - start);
  const points = service ? seriesOf(bundle, service) : [];
  const peak = Math.max(100, ...points.map((p) => p.rate ?? 0));
  const x = (secs: number) => ((secs - start) / span) * W;
  const y = (rate: number) => H - 6 - (rate / peak) * (H - 16);

  const path = points
    .filter((p) => p.rate !== null)
    .map((p, i) => `${i === 0 ? 'M' : 'L'}${x(p.bucket + 5).toFixed(1)},${y(p.rate ?? 0).toFixed(1)}`)
    .join(' ');

  const bucketCount = Math.max(1, Math.round(span / 10));
  const selectedSecs = start + index * 10;
  const rankedIds = new Set(report.ranking.map((r) => r.change));

  return (
    <div className="timeline">
      <div className="timeline-head">
        <strong>Time machine</strong>
        <span>
          {clock(selectedSecs)} UTC (T+{index * 10}s)
          {service ? ` · chart: ${service}` : ' · click a service to chart it'}
        </span>
      </div>
      <svg viewBox={`0 0 ${W} ${H}`} className="chart" role="img" aria-label="Error rate over time">
        <line x1={0} x2={W} y1={H - 6} y2={H - 6} className="axis" />
        {report.incident_onset !== null && (
          <g>
            <line x1={x(report.incident_onset)} x2={x(report.incident_onset)} y1={0} y2={H} className="onset-line" />
            <text x={x(report.incident_onset) + 4} y={11} className="onset-text">
              onset
            </text>
          </g>
        )}
        {path && <path d={path} className="rate-line" />}
        {bundle.changes.map((c) => {
          const cx = x(c.at_unix_secs);
          if (cx < 0 || cx > W) return null;
          return (
            <g key={c.id}>
              <title>{`${c.id} · ${clock(c.at_unix_secs)} · ${c.description}`}</title>
              <line
                x1={cx}
                x2={cx}
                y1={H - 20}
                y2={H - 2}
                className={rankedIds.has(c.id) ? 'change-tick suspect' : 'change-tick'}
              />
            </g>
          );
        })}
        <line x1={x(selectedSecs + 5)} x2={x(selectedSecs + 5)} y1={0} y2={H} className="playhead" />
      </svg>
      <input
        type="range"
        min={0}
        max={bucketCount - 1}
        value={index}
        onChange={(ev) => onIndex(Number(ev.target.value))}
        aria-label="Move through time"
      />
      <p className="hint">
        Green ticks are changes that could be the cause. Grey ticks are changes that could not.
        Hover a tick for details.
      </p>
    </div>
  );
}
