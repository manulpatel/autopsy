import { clock } from '../graph';
import type { BundleJson, Report } from '../types';
import { useReducedMotion, usePlayback } from '../usePlayback';
import { focusOf } from '../vitals';
import { ServiceGraph } from './ServiceGraph';
import { VitalSigns } from './VitalSigns';

interface Props {
  bundle: BundleJson;
  report: Report;
  /** Opens the same case file as the primary button. */
  onOpen: () => void;
}

/** One sentence that says what the drawing shows, built from the report. */
export function specimenCaption(report: Report): string {
  const f = focusOf(report);
  if (!f || report.incident_onset === null) return 'No incident detected in this recording.';
  const when = f.onset === null ? '' : ` at ${clock(f.onset)} UTC`;
  const cause = f.suspect ? ` Most likely cause: ${f.suspect.change}, ${f.suspect.description}.` : ' No change qualifies as the cause.';
  const others =
    f.others > 0 ? ` The engine also flagged ${f.others} more service${f.others === 1 ? '' : 's'}; the case file shows why.` : '';
  return `${f.service} broke${when}.${cause}${others}`;
}

/**
 * The landing-page hero: the real recording replayed. Every shape comes from the
 * bundle and the report; nothing here is drawn by hand.
 */
export function Specimen({ bundle, report, onOpen }: Props) {
  const still = useReducedMotion();
  const f = focusOf(report);
  const count = Math.max(1, Math.round((bundle.window.end - bundle.window.start) / 10));
  const onset = f?.onset ?? report.incident_onset;
  // The same bucket a case file opens on: three after the onset.
  const startAt = onset === null ? 0 : Math.min(count - 1, Math.max(0, Math.round((onset - bundle.window.start) / 10) + 3));
  const { index, ref, paused, setHover } = usePlayback(count, { stepMs: 350, endPauseMs: 2000, startAt, still });
  const bucket = bundle.window.start + index * 10;

  return (
    <figure className="specimen-figure">
      {/* Decorative for screen readers: the caption below says the same thing in words,
          and the primary button is the keyboard path to the case file. */}
      <div
        ref={ref}
        className={`specimen stage${paused ? ' paused' : ''}`}
        aria-hidden="true"
        onClick={onOpen}
        onMouseEnter={() => setHover(true)}
        onMouseLeave={() => setHover(false)}
      >
        <span className="stage-label">SPECIMEN · REAL RECORDING · REPLAYED FROM THE FILE</span>
        <ServiceGraph bundle={bundle} report={report} bucket={bucket} selected={null} onSelect={() => {}} variant="specimen" />
        <VitalSigns bundle={bundle} report={report} service={f?.service ?? null} index={index} onset={onset} height={96} variant="specimen" />
        {!still && <span className="sweep" />}
      </div>
      <figcaption className="specimen-caption">{specimenCaption(report)}</figcaption>
    </figure>
  );
}
