// Autopsy's own artwork: one geometry (24/32-unit grid, 1.8 stroke, round joins), one
// behaviour (a line draws itself, once). Decorative unless a label is passed.
import { useEffect, useRef, useState } from 'react';

/**
 * The mark: a scene marker, the tent a forensic team stands beside evidence, with the incident's
 * trace cutting through it. Draws itself once when it mounts (tent, ground, then the trace);
 * the trace redraws on hover. Still and complete under reduced motion (styles.css).
 */
export function Logo({ size = 34, className = '' }: { size?: number; className?: string }) {
  return (
    <svg className={`logo-mark ${className}`} viewBox="0 0 32 32" width={size} height={size} aria-hidden="true" focusable="false">
      <path className="logo-tent" pathLength={1} d="M7 28.5 12 5.5h8l5 23z" />
      <path className="logo-base" pathLength={1} d="M3.5 28.5h25" />
      <path className="logo-trace" pathLength={1} d="M2 19.5h10.4l2.1-7.5 3.1 13.2 1.7-5.7H30" />
    </svg>
  );
}

/** True once the element has been on screen. Used to draw artwork when it is first seen. */
export function useSeen<T extends Element>() {
  const ref = useRef<T | null>(null);
  const [seen, setSeen] = useState(false);
  useEffect(() => {
    const el = ref.current;
    if (!el || typeof IntersectionObserver === 'undefined') {
      setSeen(true);
      return;
    }
    const io = new IntersectionObserver(
      (entries) => {
        if (entries.some((e) => e.isIntersecting)) {
          setSeen(true);
          io.disconnect();
        }
      },
      { threshold: 0.4 },
    );
    io.observe(el);
    return () => io.disconnect();
  }, []);
  return { ref, seen };
}

/** Loading state: the trace draws itself on a loop. Reduced motion: drawn and still. */
export function TraceLoader({ label = 'Loading', width = 112 }: { label?: string; width?: number }) {
  return (
    <svg className="trace-loader" viewBox="0 0 112 28" width={width} height={(width * 28) / 112} role="img" aria-label={label}>
      <path className="trace-rail" d="M2 14h108" />
      <path className="trace-line" pathLength={1} d="M2 14h34l5-11 7 22 6-11h58" />
    </svg>
  );
}

/** Empty state: a scene marker with nothing under it yet. */
export function EmptyEvidence({ size = 72 }: { size?: number }) {
  return (
    <svg className="empty-art" viewBox="0 0 72 72" width={size} height={size} aria-hidden="true" focusable="false">
      <path className="empty-tent" d="M20 58 29 16h14l9 42z" />
      <path className="empty-base" d="M10 58h52" />
      <path className="empty-dash" d="M25 44h22" />
    </svg>
  );
}

/** A scalpel, for the link to the source code ("Dissect the code"). Same stroke as the mark. */
export function Scalpel({ size = 18 }: { size?: number }) {
  return (
    <svg className="icon-scalpel" viewBox="0 0 24 24" width={size} height={size} aria-hidden="true" focusable="false">
      <path d="M3.5 20.5 12 12" />
      <path d="M12 12c2.6-2.6 5.6-4.9 8.5-6.5-1.1 3.4-3.6 6.6-6.4 8.6z" />
    </svg>
  );
}

/** Verdict glyphs, drawn in the same stroke as the rest: supported, contradicted, unverifiable. */
export function VerdictMark({ kind, size = 14 }: { kind: 'ok' | 'bad' | 'maybe'; size?: number }) {
  return (
    <svg className={`verdict-mark ${kind}`} viewBox="0 0 16 16" width={size} height={size} aria-hidden="true" focusable="false">
      {kind === 'ok' && <path d="M3 8.5 6.5 12 13 4.5" />}
      {kind === 'bad' && <path d="M4 4l8 8M12 4l-8 8" />}
      {kind === 'maybe' && <path d="M5.5 6a2.5 2.5 0 1 1 3.6 2.2c-.7.4-1.1.9-1.1 1.8M8 12.5v.01" />}
    </svg>
  );
}
