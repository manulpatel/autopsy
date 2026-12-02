import { useId, type KeyboardEvent } from 'react';
import { NODE_H, NODE_W, clock, errorRateAt, healthOf, layout, percent, type Health } from '../graph';
import type { BundleJson, Report } from '../types';

interface Props {
  bundle: BundleJson;
  report: Report;
  /** Start of the bucket shown (unix seconds). */
  bucket: number;
  selected: string | null;
  onSelect: (service: string) => void;
  /** `specimen`: the landing-page drawing. Not focusable; its caption carries the text. */
  variant?: 'case' | 'specimen';
}

/** Room above the top row for change markers. */
const SUTURE_TOP = 24;
/** Horizontal distance between two markers on the same service. */
const SUTURE_GAP = 48;

/** The service call graph, colored by each service's health in one bucket. */
export function ServiceGraph({ bundle, report, bucket, selected, onSelect, variant = 'case' }: Props) {
  const uid = useId().replace(/[^a-zA-Z0-9_-]/g, '');
  const interactive = variant === 'case';
  const { nodes, edges, width, height } = layout(bundle);
  const pos = new Map(nodes.map((n) => [n.name, n] as const));
  const byName = new Map(report.services.map((s) => [s.service, s] as const));

  const health = new Map<string, Health>();
  const rate = new Map<string, number | null>();
  for (const n of nodes) {
    const r = errorRateAt(bundle, n.name, bucket);
    rate.set(n.name, r);
    health.set(n.name, healthOf(r, byName.get(n.name)?.before.error_per_mille ?? null));
  }

  // Changes that touch a drawn service. The room for them is reserved whether or not they
  // have happened yet at this bucket, so the map does not jump while the replay runs.
  const touching = bundle.changes.filter((c) => c.services.some((s) => pos.has(s)));
  const top = touching.length > 0 ? SUTURE_TOP : 0;
  const shown = touching.filter((c) => c.at_unix_secs <= bucket + 10);
  const slot = new Map<string, number>();

  return (
    <svg
      className={`graph${variant === 'specimen' ? ' specimen-graph' : ''}`}
      viewBox={`0 ${-top} ${width} ${height + top}`}
      preserveAspectRatio="xMidYMid meet"
      {...(interactive
        ? { role: 'img', 'aria-label': 'Service call graph colored by health at the selected time' }
        : { 'aria-hidden': true })}
    >
      <defs>
        <marker id={`arrow-${uid}`} viewBox="0 0 10 10" refX="9" refY="5" markerWidth="7" markerHeight="7" orient="auto">
          <path d="M0,0 L10,5 L0,10 z" className="arrow-head" />
        </marker>
        <marker id={`arrow-bad-${uid}`} viewBox="0 0 10 10" refX="9" refY="5" markerWidth="7" markerHeight="7" orient="auto">
          <path d="M0,0 L10,5 L0,10 z" className="arrow-head bad" />
        </marker>
        <filter id={`glow-${uid}`} x="-50%" y="-50%" width="200%" height="200%">
          <feGaussianBlur stdDeviation="8" />
        </filter>
      </defs>
      {edges.map((e) => {
        const a = pos.get(e.from);
        const b = pos.get(e.to);
        if (!a || !b) return null;
        const x1 = a.x + NODE_W;
        const y1 = a.y + NODE_H / 2;
        const x2 = b.x;
        const y2 = b.y + NODE_H / 2;
        const mid = (x1 + x2) / 2;
        // A call into a broken service is a broken call: red, and it stutters.
        const bad = health.get(e.to) === 'bad';
        return (
          <path
            key={`${e.from}>${e.to}`}
            d={`M${x1},${y1} C${mid},${y1} ${mid},${y2} ${x2 - 2},${y2}`}
            className={`edge${bad ? ' bad' : ''}`}
            markerEnd={`url(#${bad ? 'arrow-bad' : 'arrow'}-${uid})`}
          />
        );
      })}
      {nodes.map((n) => {
        const info = byName.get(n.name);
        const r = rate.get(n.name) ?? null;
        const h = health.get(n.name) ?? 'unknown';
        const isRoot = info?.is_root_candidate ?? false;
        return (
          <g
            key={n.name}
            transform={`translate(${n.x},${n.y})`}
            className={`node ${h}${selected === n.name ? ' selected' : ''}`}
            {...(interactive
              ? {
                  onClick: () => onSelect(n.name),
                  tabIndex: 0,
                  role: 'button',
                  'aria-label': `${n.name}: ${percent(r)} errors${isRoot ? ', root cause' : ''}`,
                  onKeyDown: (ev: KeyboardEvent) => {
                    if (ev.key === 'Enter' || ev.key === ' ') onSelect(n.name);
                  },
                }
              : {})}
          >
            {isRoot && h === 'bad' && (
              <rect x={-6} y={-6} width={NODE_W + 12} height={NODE_H + 12} rx={4} className="root-glow" filter={`url(#glow-${uid})`} />
            )}
            <rect width={NODE_W} height={NODE_H} rx={2} />
            <text x={10} y={19} className="node-name">
              {n.name}
            </text>
            <text x={10} y={36} className="node-rate">
              {percent(r)} errors
            </text>
            {isRoot && (
              <g transform={`translate(${NODE_W - 44},-9)`}>
                <rect width={44} height={16} rx={2} className="root-tag" />
                <text x={22} y={12} textAnchor="middle" className="root-tag-text">
                  ROOT
                </text>
              </g>
            )}
          </g>
        );
      })}
      {/* Change markers: a diamond stitched to each service the change touched, from the
          change's own bucket onward. A change that undid another is drawn grey. */}
      {shown.flatMap((c) =>
        c.services.flatMap((s) => {
          const n = pos.get(s);
          if (!n) return [];
          const k = slot.get(s) ?? 0;
          slot.set(s, k + 1);
          // Top-left of the node, so a marker never covers the ROOT tag on the right.
          const dx = n.x + 10 + k * SUTURE_GAP;
          const dy = n.y - 14;
          return [
            <g key={`${c.id}>${s}`} className={`suture${c.reverts ? ' undo' : ''}`}>
              <title>{`${c.id} · ${clock(c.at_unix_secs)} · ${c.description}`}</title>
              <line x1={dx} x2={dx} y1={dy + 5} y2={n.y} className="suture-line" />
              <rect x={dx - 4} y={dy - 4} width={8} height={8} transform={`rotate(45 ${dx} ${dy})`} className="suture-mark" />
              <text x={dx + 9} y={dy + 4} className="suture-text">
                {c.id}
              </text>
            </g>,
          ];
        }),
      )}
    </svg>
  );
}
