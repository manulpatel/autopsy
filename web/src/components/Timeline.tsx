import { clock } from '../graph';
import type { BundleJson, Report } from '../types';
import { VitalSigns } from './VitalSigns';

interface Props {
  bundle: BundleJson;
  report: Report;
  service: string | null;
  /** Index of the selected 10-second bucket. */
  index: number;
  onIndex: (index: number) => void;
}

const H = 110;

/** A time scrubber: the heartbeat of one service, change markers, a slider. */
export function Timeline({ bundle, report, service, index, onIndex }: Props) {
  const start = bundle.window.start;
  const end = bundle.window.end;
  const span = Math.max(1, end - start);
  const bucketCount = Math.max(1, Math.round(span / 10));
  const selectedSecs = start + index * 10;
  const rankedIds = new Set(report.ranking.map((r) => r.change));
  // The selected service's own onset when it broke; otherwise the incident's.
  const own = service ? report.services.find((s) => s.service === service)?.onset : null;
  const onset = own ?? report.incident_onset;

  return (
    <div className="timeline">
      <div className="timeline-head">
        <strong>Time machine</strong>
        <span>
          {clock(selectedSecs)} UTC (T+{index * 10}s)
          {service ? ` · chart: ${service}` : ' · click a service to chart it'}
        </span>
      </div>
      <VitalSigns bundle={bundle} report={report} service={service} index={index} onset={onset} height={H}>
        {(x, w, h) => bundle.changes.map((c) => {
          const cx = x(c.at_unix_secs);
          if (cx < 0 || cx > w) return null;
          return (
            <g key={c.id}>
              <title>{`${c.id} · ${clock(c.at_unix_secs)} · ${c.description}`}</title>
              <line
                x1={cx}
                x2={cx}
                y1={h - 20}
                y2={h - 2}
                className={rankedIds.has(c.id) ? 'change-tick suspect' : 'change-tick'}
              />
            </g>
          );
        })}
      </VitalSigns>
      <input
        type="range"
        min={0}
        max={bucketCount - 1}
        value={index}
        onChange={(ev) => onIndex(Number(ev.target.value))}
        aria-label="Move through time"
      />
      <p className="hint">
        Brass ticks are changes that could be the cause. Grey ticks are changes that could not.
        Hover a tick for details.
      </p>
    </div>
  );
}
