import { NODE_H, NODE_W, errorRateAt, healthOf, layout, percent } from '../graph';
import type { BundleJson, Report } from '../types';

interface Props {
  bundle: BundleJson;
  report: Report;
  /** Start of the bucket shown (unix seconds). */
  bucket: number;
  selected: string | null;
  onSelect: (service: string) => void;
}

/** The service call graph, colored by each service's health in one bucket. */
export function ServiceGraph({ bundle, report, bucket, selected, onSelect }: Props) {
  const { nodes, edges, width, height } = layout(bundle);
  const pos = new Map(nodes.map((n) => [n.name, n] as const));
  const byName = new Map(report.services.map((s) => [s.service, s] as const));

  return (
    <svg
      className="graph"
      viewBox={`0 0 ${width} ${height}`}
      role="img"
      aria-label="Service call graph colored by health at the selected time"
    >
      <defs>
        <marker id="arrow" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="7" markerHeight="7" orient="auto">
          <path d="M0,0 L10,5 L0,10 z" className="arrow-head" />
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
        return (
          <path
            key={`${e.from}>${e.to}`}
            d={`M${x1},${y1} C${mid},${y1} ${mid},${y2} ${x2 - 2},${y2}`}
            className="edge"
            markerEnd="url(#arrow)"
          />
        );
      })}

      {nodes.map((n) => {
        const info = byName.get(n.name);
        const rate = errorRateAt(bundle, n.name, bucket);
        const health = healthOf(rate, info?.before.error_per_mille ?? null);
        const isRoot = info?.is_root_candidate ?? false;
        return (
          <g
            key={n.name}
            transform={`translate(${n.x},${n.y})`}
            className={`node ${health}${selected === n.name ? ' selected' : ''}`}
            onClick={() => onSelect(n.name)}
            tabIndex={0}
            role="button"
            aria-label={`${n.name}: ${percent(rate)} errors${isRoot ? ', root cause' : ''}`}
            onKeyDown={(ev) => {
              if (ev.key === 'Enter' || ev.key === ' ') onSelect(n.name);
            }}
          >
            <rect width={NODE_W} height={NODE_H} rx={8} />
            <text x={10} y={19} className="node-name">
              {n.name}
            </text>
            <text x={10} y={36} className="node-rate">
              {percent(rate)} errors
            </text>
            {isRoot && (
              <g transform={`translate(${NODE_W - 44},-9)`}>
                <rect width={44} height={16} rx={4} className="root-tag" />
                <text x={22} y={12} textAnchor="middle" className="root-tag-text">
                  ROOT
                </text>
              </g>
            )}
          </g>
        );
      })}
    </svg>
  );
}
