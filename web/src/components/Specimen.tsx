import { focusOf } from '../chart';
import { clock, readable } from '../graph';
import type { BundleJson, Report } from '../types';
import { useReducedMotion, usePlayback } from '../usePlayback';
import { ErrorChart } from './ErrorChart';
import { ServiceGraph } from './ServiceGraph';

interface Props {
  bundle: BundleJson;
  report: Report;
  /** Opens the same case as the primary button. */
  onOpen: () => void;
}

/** One sentence that says what the drawing shows, built from the report. */
export function specimenCaption(report: Report): string {
  const f = focusOf(report);
  if (!f || report.incident_onset === null) return 'No incident detected in this recording.';
  const when = f.onset === null ? '' : ` at ${clock(f.onset)} UTC`;
  const cause = f.suspect ? ` Most likely cause: ${f.suspect.change}, ${readable(f.suspect.description)}.` : ' No change qualifies as the cause.';
  const others =
    f.others > 0 ? ` The engine also flagged ${f.others} more service${f.others === 1 ? '' : 's'}.` : '';
  return `${f.service} broke${when}.${cause}${others}`;
}

/**
 * The landing-page preview: the real recording replayed from the file. Every shape comes
 * from the bundle and the report; nothing here is drawn by hand.
 */
export function Specimen({ bundle, report, onOpen }: Props) {
  const still = useReducedMotion();
  const f = focusOf(report);
  const count = Math.max(1, Math.round((bundle.window.end - bundle.window.start) / 10));
  const onset = f?.onset ?? report.incident_onset;
  // The same bucket a case opens on: three after the onset.
  const startAt = onset === null ? 0 : Math.min(count - 1, Math.max(0, Math.round((onset - bundle.window.start) / 10) + 3));
  const { index, ref, setHover } = usePlayback(count, { stepMs: 350, endPauseMs: 2000, startAt, still });
  const bucket = bundle.window.start + index * 10;
  return (
    <figure className="specimen-figure">
      {/* Decorative for screen readers: the caption says the same thing in words, and the
          primary button is the keyboard path to the case. */}
      <div
        ref={ref}
        className="specimen"
        aria-hidden="true"
        onClick={onOpen}
        onMouseEnter={() => setHover(true)}
        onMouseLeave={() => setHover(false)}
      >
        <ServiceGraph bundle={bundle} report={report} bucket={bucket} selected={null} onSelect={() => {}} variant="specimen" />
        <ErrorChart bundle={bundle} report={report} service={f?.service ?? null} index={index} onset={onset} height={92} variant="specimen" />
      </div>
      <figcaption className="specimen-caption">
        <span className="tag real">Real recording</span> {specimenCaption(report)}
      </figcaption>
    </figure>
  );
}
