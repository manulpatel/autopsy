import { useLayoutEffect, useMemo, useRef, useState } from 'react';
import { clock, percent } from '../graph';
import { levelOf, spectrumOf } from '../spectrum';
import type { BundleJson, Report } from '../types';

type Variant = 'hero' | 'panel' | 'feature' | 'thumb';

interface Props {
  bundle: BundleJson;
  report: Report;
  /** Landing sweep: columns after this index are covered by a veil that moves by transform. */
  reveal?: number;
  /** Case view: a fixed playhead instead of the sweep. */
  playhead?: number;
  variant?: Variant;
  onPick?: (service: string, index: number) => void;
  /** Rows to draw at most. Fixed-size variants keep this height even with fewer services. */
  maxRows?: number;
}

/** Pixel sizes. The SVG's viewBox is the measured width, so 1 unit is 1 px and text never shrinks. */
const SIZES: Record<Variant, { row: number; gap: number; label: number; top: number; labels: boolean }> = {
  hero: { row: 24, gap: 3, label: 156, top: 32, labels: true },
  panel: { row: 18, gap: 2, label: 140, top: 32, labels: true },
  feature: { row: 18, gap: 2, label: 0, top: 0, labels: false },
  thumb: { row: 12, gap: 2, label: 0, top: 0, labels: false },
};

/** Width of the box the chart sits in, kept up to date while it resizes. */
function useWidth() {
  const ref = useRef<HTMLDivElement | null>(null);
  const [width, setWidth] = useState(0);
  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    const read = () => setWidth(Math.round(el.getBoundingClientRect().width));
    read();
    const ro = new ResizeObserver(read);
    ro.observe(el);
    return () => ro.disconnect();
  }, []);
  return { ref, width: width || 640 };
}

const LEGEND: { cls: string; text: string }[] = [
  { cls: 'lv-0', text: '0%' },
  { cls: 'lv-1', text: 'under 5%' },
  { cls: 'lv-2', text: '5 to 15%' },
  { cls: 'lv-3', text: '15 to 30%' },
  { cls: 'lv-4', text: '30 to 60%' },
  { cls: 'lv-5', text: '60%+' },
];

/**
 * The incident as a spectrogram. Every cell is one service in one 10-second bucket and its
 * brightness is that bucket's error rate on a fixed scale (spectrum.ts). Gaps are buckets
 * without requests. Only the two highest levels are red: red means failing, as everywhere.
 */
export function Spectrum({ bundle, report, reveal, playhead, variant = 'panel', onPick, maxRows }: Props) {
  const s = useMemo(() => spectrumOf(bundle, report), [bundle, report]);
  const { ref, width } = useWidth();
  const [all, setAll] = useState(false);
  const [hover, setHover] = useState<{ row: number; col: number } | null>(null);

  const sz = SIZES[variant];
  const fixed = variant === 'thumb' || variant === 'feature';
  const narrow = width < 520;
  const labelW = sz.labels ? (narrow ? 96 : sz.label) : 0;
  const cellW = (width - labelW) / s.buckets;
  const step = sz.row + sz.gap;

  // The case view shows every unusual service plus a few quiet ones; the rest open on request.
  const loud = s.rows.filter((r) => r.root || r.anomalous).length;
  const collapsible = variant === 'panel' && s.rows.length > loud + 5;
  const rows = maxRows ? s.rows.slice(0, maxRows) : collapsible && !all ? s.rows.slice(0, loud + 4) : s.rows;
  const slots = fixed && maxRows ? maxRows : rows.length;
  const height = sz.top + slots * step + (sz.labels ? 6 : 0);
  const head = playhead ?? reveal ?? null;

  const pointAt = (e: React.PointerEvent<SVGSVGElement>) => {
    const box = e.currentTarget.getBoundingClientRect();
    const x = ((e.clientX - box.left) / box.width) * width - labelW;
    const y = ((e.clientY - box.top) / box.height) * height - sz.top;
    const col = Math.floor(x / cellW);
    const row = Math.floor(y / step);
    if (col < 0 || col >= s.buckets || row < 0 || row >= rows.length) return null;
    return { row, col };
  };

  // The cells never change while the sweep runs, so they are built once per size; a sweep step
  // only re-renders the two transformed layers below.
  const cells = useMemo(
    () =>
      rows.map((r, ri) => {
        const y = sz.top + ri * step;
        const w = Math.max(1, cellW - 1);
        return (
          <g key={r.service} className={`spec-row${r.root ? ' root' : ''}`}>
            {sz.labels && (
              <text className="spec-name" x={labelW - 12} y={y + sz.row / 2 + 4.5} textAnchor="end">
                {r.service}
              </text>
            )}
            {r.rates.map((rate, ci) => {
              const lv = levelOf(rate);
              const x = labelW + ci * cellW;
              return lv === null ? (
                <rect key={ci} className="lv-gap" x={x} y={y + sz.row / 2 - 0.5} width={w} height={1} />
              ) : (
                <rect key={ci} className={`lv lv-${lv}`} x={x} y={y} width={w} height={sz.row} />
              );
            })}
          </g>
        );
      }),
    [rows, sz, step, labelW, cellW],
  );

  const hovered = hover ? rows[hover.row] : null;
  const hoverRate = hover && hovered ? (hovered.rates[hover.col] ?? null) : null;
  const interactive = sz.labels;

  return (
    <div ref={ref} className={`spectrum spectrum-${variant}${narrow ? ' narrow' : ''}`}>
      <svg
        viewBox={`0 0 ${width} ${height}`}
        className="spectrum-svg"
        role={interactive ? 'img' : undefined}
        aria-hidden={interactive ? undefined : true}
        aria-label={interactive ? 'Error rate of every service over time. Brighter is more errors; red is failing.' : undefined}
        onPointerMove={interactive ? (e) => setHover(pointAt(e)) : undefined}
        onPointerLeave={interactive ? () => setHover(null) : undefined}
        onClick={
          onPick
            ? (e) => {
                const p = pointAt(e as unknown as React.PointerEvent<SVGSVGElement>);
                const row = p ? rows[p.row] : undefined;
                if (p && row) onPick(row.service, p.col);
              }
            : undefined
        }
      >
        {cells}

        {s.onsetIndex !== null && s.onsetIndex >= 0 && s.onsetIndex < s.buckets && (
          <g className="spec-onset">
            <line x1={labelW + s.onsetIndex * cellW} x2={labelW + s.onsetIndex * cellW} y1={sz.labels ? 18 : 0} y2={height} />
            {sz.labels && (
              <text x={labelW + s.onsetIndex * cellW + 6} y={13}>
                onset {clock(s.start + s.onsetIndex * 10)}
              </text>
            )}
          </g>
        )}

        {sz.labels &&
          s.changes.map((c) => {
            const x = labelW + c.index * cellW + cellW / 2;
            return (
              <g key={c.id} className={`spec-change${c.suspect ? ' suspect' : ''}${c.undo ? ' undo' : ''}`}>
                <line x1={x} x2={x} y1={sz.top - 4} y2={height - 6} />
                <path d={`M${x - 5} ${sz.top - 12}h10l-5 8z`} />
              </g>
            );
          })}

        {reveal !== undefined && (
          <g className={`spec-veil${reveal === 0 ? ' reset' : ''}`} style={{ transform: `translateX(${(reveal + 1) * cellW}px)` }}>
            <rect x={labelW} y={sz.top - 3} width={width} height={height - sz.top + 3} />
          </g>
        )}

        {head !== null && head >= 0 && head < s.buckets && (
          <g
            className={playhead !== undefined ? 'spec-playhead' : `spec-scan${head === 0 ? ' reset' : ''}`}
            style={playhead !== undefined ? undefined : { transform: `translateX(${(head + 1) * cellW}px)` }}
          >
            <rect
              x={playhead !== undefined ? labelW + (head + 1) * cellW - 1.5 : labelW - 1.5}
              y={sz.top - 2}
              width={2}
              height={height - sz.top - 4}
            />
          </g>
        )}

        {hover && hovered && (
          <g className="spec-cross" pointerEvents="none">
            <rect x={labelW + hover.col * cellW} y={sz.top} width={Math.max(1, cellW - 1)} height={height - sz.top - 6} />
            <rect x={labelW} y={sz.top + hover.row * step} width={width - labelW} height={sz.row} />
          </g>
        )}
      </svg>

      {collapsible && (
        <button className="text spec-more" onClick={() => setAll((v) => !v)} aria-expanded={all}>
          {all ? 'Show fewer services' : `Show all ${s.rows.length} services`}
        </button>
      )}

      {interactive && (
        <>
          <div className="spec-foot">
            <ul className="spec-legend" aria-label="Error rate scale">
              {LEGEND.map((l) => (
                <li key={l.cls}>
                  <i className={`lv ${l.cls}`} />
                  {l.text}
                </li>
              ))}
              <li>
                <i className="lv-gap-key" />
                no requests
              </li>
              <li>
                <i className="change-key" />
                change
              </li>
            </ul>
          </div>
          <p className="spectrum-read mono" aria-live="polite">
            {hover && hovered ? (
              <>
                <span className="spec-read-name">{hovered.service}</span> {clock(s.start + hover.col * 10)} UTC ·{' '}
                {hoverRate === null ? 'no requests' : `${percent(hoverRate)} errors`}
              </>
            ) : (
              'Point at a cell to read it.'
            )}
          </p>
        </>
      )}
    </div>
  );
}
