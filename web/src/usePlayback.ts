// The landing-page replay: one bucket per step, a pause at the end, then again.
// It stops while the pointer is over it, while it is off-screen, while the tab is
// hidden, and entirely when the reader asked for reduced motion.
import { useEffect, useRef, useState } from 'react';

/** The next index and how long to wait before showing it. Pure, so it is unit-tested. */
export function nextStep(index: number, count: number, stepMs: number, endPauseMs: number): { next: number; delay: number } {
  if (count <= 1) return { next: 0, delay: stepMs };
  if (index >= count - 1) return { next: 0, delay: endPauseMs };
  return { next: index + 1, delay: stepMs };
}

/** True when the operating system asks for less motion. Follows changes live. */
export function useReducedMotion(): boolean {
  const query = '(prefers-reduced-motion: reduce)';
  const [reduce, setReduce] = useState(() => typeof window !== 'undefined' && window.matchMedia(query).matches);
  useEffect(() => {
    const mq = window.matchMedia(query);
    const on = () => setReduce(mq.matches);
    mq.addEventListener('change', on);
    return () => mq.removeEventListener('change', on);
  }, []);
  return reduce;
}

interface Options {
  stepMs: number;
  endPauseMs: number;
  /** The still frame, and where the loop starts. */
  startAt: number;
  still: boolean;
  /** Hold the current frame (a pause button). Unlike `still`, it does not jump back to `startAt`. */
  frozen?: boolean;
}

export function usePlayback(count: number, { stepMs, endPauseMs, startAt, still, frozen = false }: Options) {
  const [index, setIndex] = useState(startAt);
  const [hover, setHover] = useState(false);
  const [onScreen, setOnScreen] = useState(true);
  const [tabHidden, setTabHidden] = useState(() => typeof document !== 'undefined' && document.hidden);
  const ref = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    const el = ref.current;
    if (!el || typeof IntersectionObserver === 'undefined') return;
    const io = new IntersectionObserver((entries) => setOnScreen(entries[0]?.isIntersecting ?? true), { threshold: 0.1 });
    io.observe(el);
    return () => io.disconnect();
  }, []);

  useEffect(() => {
    const on = () => setTabHidden(document.hidden);
    document.addEventListener('visibilitychange', on);
    return () => document.removeEventListener('visibilitychange', on);
  }, []);

  // Reduced motion: hold the still frame (also when the setting changes mid-way).
  useEffect(() => {
    if (still) setIndex(startAt);
  }, [still, startAt]);

  const paused = still || frozen || hover || !onScreen || tabHidden || count <= 1;

  // A setTimeout chain, one step per render: easy to pause, and timers never pile up.
  useEffect(() => {
    if (paused) return;
    const { next, delay } = nextStep(index, count, stepMs, endPauseMs);
    const t = window.setTimeout(() => setIndex(next), delay);
    return () => window.clearTimeout(t);
  }, [paused, index, count, stepMs, endPauseMs]);

  return { index, ref, paused, setHover };
}
