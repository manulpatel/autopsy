import { useEffect, useId, useRef, useState, type ReactNode } from 'react';
import { clock, percent, seriesOf } from '../graph';
import type { BundleJson, Report } from '../types';
import { beatPath, beats, peakIndex, summary } from '../vitals';

interface Props {
  bundle: BundleJson;
  report: Report;
  service: string | null;
  /** Index of the selected 10-second bucket (the playhead). */
  index: number;
  /** Onset drawn on the line (unix seconds), or null for none. */
  onset: number | null;
  /** Width before the first measurement (and in tests); the line then draws at its real width. */
  width?: number;
  height?: number;
  /** `specimen`: decorative on the landing page (its caption carries the text). */
  variant?: 'case' | 'specimen';
  /** Extra marks in the same coordinates (the time machine's change ticks): gets the x scale. */
  children?: (x: (secs: number) => number, width: number, height: number) => ReactNode;
}

/** Where the onset line and the playhead start, below the two label rows. */
const LINES_TOP = 32;
/** IBM Plex Mono at 10 px is 6 px per character. */
const CHAR_W = 6;

/**
 * A label beside a vertical line at `at`: to its right if it fits, else to its left, else
 * the next shorter text. Never drawn outside the box.
 */
function Label({ at, y, width, className, texts }: { at: number; y: number; width: number; className: string; texts: string[] }) {
  for (const t of texts) {
    const w = t.length * CHAR_W;
    if (at + 4 + w <= width) return <text x={at + 4} y={y} className={className}>{t}</text>;
    if (at - 4 - w >= 0) return <text x={at - 4} y={y} textAnchor="end" className={className}>{t}</text>;
  }
  return null;
}

/**
 * The heartbeat line: one beat per bucket, spike height from the service's real error
 * rate, red and ragged where the service map would colour the node red.
 */
export function VitalSigns({ bundle, report, service, index, onset, width: initial = 760, height = 110, variant = 'case', children }: Props) {
  // Ids for clip paths and filters must be unique per instance and valid in url(#...).
  const uid = useId().replace(/[^a-zA-Z0-9_-]/g, '');
  // Draw in real pixels: a scaled viewBox would make the 10 px labels 15 px on a wide
  // screen and 4 px on a phone.
  const box = useRef<HTMLDivElement | null>(null);
  const [width, setWidth] = useState(initial);
  useEffect(() => {
    const el = box.current;
    if (!el || typeof ResizeObserver === 'undefined') return;
    const ro = new ResizeObserver((entries) => {
      const w = Math.round(entries[0]?.contentRect.width ?? 0);
      if (w > 0) setWidth(w);
    });
    ro.observe(el);
    return () => ro.disconnect();
  }, []);
  const start = bundle.window.start;
  const span = Math.max(1, bundle.window.end - start);
  const x = (secs: number) => ((secs - start) / span) * width;
  const head = x(start + index * 10 + 5);
  const normal = service ? (report.services.find((s) => s.service === service)?.before.error_per_mille ?? null) : null;
  const all = service ? beats(seriesOf(bundle, service), normal) : [];
  const text = service ? summary(service, all, normal, onset) : 'No service selected.';
  const label = !service
    ? 'VITAL SIGNS'
    : width >= 460
      ? `VITAL SIGNS · ${service} error rate · one beat = 10 s`
      : `VITAL SIGNS · ${service}`;

  const main = beatPath(all, width, height, (b) => b.rate !== null);
  const bad = beatPath(all, width, height, (b) => b.health === 'bad');
  const none = beatPath(all, width, height, (b) => b.rate === null);
  const p = peakIndex(all);
  const peak = p === null ? undefined : all[p];
  const beatW = width / Math.max(1, all.length);

  // Labels of long no-data runs (at least 40 px), so a gap reads as "no data", not "healthy".
  const gaps: { at: number }[] = [];
  let runStart: number | null = null;
  all.forEach((b, i) => {
    if (b.rate === null && runStart === null) runStart = i;
    const ends = b.rate !== null || i === all.length - 1;
    if (ends && runStart !== null) {
      const last = b.rate !== null ? i : i + 1;
      if ((last - runStart) * beatW >= 40) gaps.push({ at: ((runStart + last) / 2) * beatW });
      runStart = null;
    }
  });

  const lines = (
    <>
      {none && <path d={none} className="beat-none" />}
      {main && <path d={main} className="beat" />}
      {bad && <path d={bad} className="beat-bad" />}
    </>
  );

  return (
    <div ref={box} className="vitals-box">
    <svg
      viewBox={`0 0 ${width} ${height}`}
      width={width}
      height={height}
      className={`vitals ${variant}`}
      {...(variant === 'specimen' ? { 'aria-hidden': true } : { role: 'img', 'aria-label': text })}
    >
      <defs>
        <clipPath id={`past-${uid}`}>
          <rect x={0} y={0} width={Math.max(0, head)} height={height} />
        </clipPath>
        <filter id={`phosphor-${uid}`} x="-5%" y="-20%" width="110%" height="140%">
          <feGaussianBlur stdDeviation="2" result="blur" />
          <feMerge>
            <feMergeNode in="blur" />
            <feMergeNode in="SourceGraphic" />
          </feMerge>
        </filter>
      </defs>
      {[0.25, 0.5, 0.75].map((f) => (
        <line key={f} x1={0} x2={width} y1={height * f} y2={height * f} className="vitals-grid" />
      ))}
      {/* The pen: what is still to come is dim, what has been drawn glows. */}
      <g className="vitals-future">{lines}</g>
      <g clipPath={`url(#past-${uid})`} filter={`url(#phosphor-${uid})`}>
        {lines}
      </g>
      {gaps.map((g) => (
        <text key={g.at} x={g.at} y={height / 2 - 6} textAnchor="middle" className="vitals-label">
          no data
        </text>
      ))}
      <text x={6} y={13} className="vitals-label">
        {label}
      </text>
      {!service && (
        <text x={width / 2} y={height / 2 - 6} textAnchor="middle" className="vitals-label">
          click a service to take its pulse
        </text>
      )}
      {onset !== null && x(onset) >= 0 && x(onset) <= width && (
        <g>
          <line x1={x(onset)} x2={x(onset)} y1={LINES_TOP} y2={height} className="onset-line" />
          <Label at={x(onset)} y={27} width={width} className="onset-text" texts={[`onset (time of death) ${clock(onset)} UTC`, `onset ${clock(onset)}`]} />
        </g>
      )}
      {peak && peak.rate !== null && peak.health === 'bad' && p !== null && (
        <Label at={(p + 0.5) * beatW} y={41} width={width} className="vitals-peak" texts={[`peak ${percent(peak.rate)}`]} />
      )}
      {children?.(x, width, height)}
      <line x1={head} x2={head} y1={LINES_TOP} y2={height} className="playhead" />
      <Label at={head} y={height - 4} width={width} className="vitals-label" texts={[`T+${index * 10}s`]} />
    </svg>
    </div>
  );
}
