import { useEffect, useRef, useState, type ReactNode } from 'react';
import { barRects, bars, peakIndex, summary } from '../chart';
import { clock, percent, seriesOf } from '../graph';
import type { BundleJson, Report } from '../types';

interface Props {
  bundle: BundleJson;
  report: Report;
  service: string | null;
  /** Index of the selected 10-second bucket (the playhead). */
  index: number;
  /** Onset drawn on the chart (unix seconds), or null for none. */
  onset: number | null;
  /** Width before the first measurement (and in tests); the chart then draws at its real width. */
  width?: number;
  height?: number;
  /** `specimen`: decorative on the landing page (its caption carries the text). */
  variant?: 'case' | 'specimen';
  /** Extra marks in the same coordinates (change ticks): gets the x scale and the plot box. */
  children?: (x: (secs: number) => number, width: number, height: number) => ReactNode;
}

/** Room above the bars for the labels, and below them for change ticks. */
const TOP = 22;
const BOTTOM_PAD = 14;
/** IBM Plex Mono at 11 px is about 6.6 px per character. */
const CHAR_W = 6.6;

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

function titleFor(service: string | null, room: number): string {
  const options = service ? [`${service} · error rate per 10 s · 100%`, `${service} · error rate`, service] : ['error rate'];
  return options.find((t) => 4 + t.length * CHAR_W + 12 <= room) ?? '';
}

/**
 * Error rate of one service, one bar per 10-second bucket, on a fixed 0 to 100% scale.
 * A bar is red where the service map would colour the node red.
 */
export function ErrorChart({ bundle, report, service, index, onset, width: initial = 760, height = 120, variant = 'case', children }: Props) {
  // Draw in real pixels: a scaled viewBox would make the labels 16 px on a wide screen
  // and 5 px on a phone.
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
  const bottom = height - BOTTOM_PAD;
  const normal = service ? (report.services.find((s) => s.service === service)?.before.error_per_mille ?? null) : null;
  const all = service ? bars(seriesOf(bundle, service), normal) : [];
  const text = service ? summary(service, all, normal, onset) : 'No service selected.';
  const rects = barRects(all, width, TOP, bottom);
  const p = peakIndex(all);
  const peak = p === null ? undefined : all[p];
  const peakRect = p === null ? undefined : rects[p];

  return (
    <div ref={box} className="chart-box">
      <svg
        viewBox={`0 0 ${width} ${height}`}
        width={width}
        height={height}
        className={`chart chart-${variant}`}
        {...(variant === 'specimen' ? { 'aria-hidden': true } : { role: 'img', 'aria-label': text })}
      >
        <line x1={0} x2={width} y1={TOP} y2={TOP} className="chart-grid" />
        <line x1={0} x2={width} y1={(TOP + bottom) / 2} y2={(TOP + bottom) / 2} className="chart-grid" />
        <line x1={0} x2={width} y1={bottom} y2={bottom} className="chart-axis" />
        {/* The title gives way to the onset label: the longest text that ends before it. */}
        <text x={4} y={TOP - 6} className="chart-label">
          {titleFor(service, onset === null ? width : x(onset))}
        </text>
        {!service && (
          <text x={width / 2} y={(TOP + bottom) / 2} textAnchor="middle" className="chart-label">
            click a service to chart it
          </text>
        )}
        {rects.map((r, i) =>
          r.empty ? (
            <rect key={i} x={r.x} y={bottom - 2} width={r.w} height={2} className="bar-empty" />
          ) : r.h > 0 ? (
            <rect key={i} x={r.x} y={r.y} width={r.w} height={r.h} className={`bar ${r.health}${i > index ? ' future' : ''}`} />
          ) : null,
        )}
        {peak && peak.rate !== null && peak.health === 'bad' && peakRect && (
          <Label at={peakRect.x + peakRect.w / 2} y={Math.max(TOP + 12, peakRect.y - 4)} width={width} className="chart-peak" texts={[`peak ${percent(peak.rate)}`]} />
        )}
        {onset !== null && x(onset) >= 0 && x(onset) <= width && (
          <g>
            <line x1={x(onset)} x2={x(onset)} y1={TOP} y2={bottom} className="onset-line" />
            <Label at={x(onset)} y={TOP - 6} width={width} className="onset-text" texts={[`onset ${clock(onset)} UTC`, `onset ${clock(onset)}`]} />
          </g>
        )}
        {children?.(x, width, height)}
        <line x1={head} x2={head} y1={TOP} y2={bottom} className="playhead" />
      </svg>
    </div>
  );
}
