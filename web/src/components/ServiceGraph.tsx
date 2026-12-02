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
const MARK_TOP = 22;
/** Horizontal distance between two markers on the same service. */
const MARK_GAP = 48;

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
  const top = touching.length > 0 ? MARK_TOP : 0;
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
            <rect width={NODE_W} height={NODE_H} rx={4} />
            <text x={10} y={17} className="node-name">
              {n.name}
            </text>
            <text x={10} y={32} className="node-rate">
              {percent(r)} errors
            </text>
            {isRoot && (
              <g transform={`translate(${NODE_W - 42},-8)`}>
                <rect width={40} height={15} rx={3} className="root-tag" />
                <text x={20} y={11} textAnchor="middle" className="root-tag-text">
                  ROOT
                </text>
              </g>
            )}
          </g>
        );
      })}
      {/* Change markers: a diamond above each service the change touched, from the change's
          own bucket onward. A change that undid another is drawn grey. */}
      {shown.flatMap((c) =>
        c.services.flatMap((s) => {
          const n = pos.get(s);
          if (!n) return [];
          const k = slot.get(s) ?? 0;
          slot.set(s, k + 1);
          // Top-left of the node, so a marker never covers the ROOT tag on the right.
          const dx = n.x + 10 + k * MARK_GAP;
          const dy = n.y - 13;
          return [
            <g key={`${c.id}>${s}`} className={`change-mark${c.reverts ? ' undo' : ''}`}>
              <title>{`${c.id} · ${clock(c.at_unix_secs)} · ${c.description}`}</title>
              <line x1={dx} x2={dx} y1={dy + 5} y2={n.y} className="mark-line" />
              <rect x={dx - 4} y={dy - 4} width={8} height={8} transform={`rotate(45 ${dx} ${dy})`} className="mark-dot" />
              <text x={dx + 9} y={dy + 4} className="mark-text">
                {c.id}
              </text>
            </g>,
          ];
        }),
      )}
    </svg>
  );
}
