import type { ReactNode } from 'react';

/**
 * The three steps as small drawings. They explain the idea and carry no data, so they
 * show no numbers. Colours match the page: red = failing, orange = a change, violet =
 * unverifiable, green = supported.
 */
const STEPS: { title: string; text: string; art: ReactNode }[] = [
  {
    title: 'Record',
    text: 'Traces and the changes around them, such as flag flips and deploys, go into one small file.',
    art: <RecordArt />,
  },
  {
    title: 'Write',
    text: 'An AI agent (here Kiro, over MCP) reads the file and writes the postmortem as claims.',
    art: <WriteArt />,
  },
  {
    title: 'Check',
    text: 'The engine checks every claim against the file: supported, contradicted or unverifiable.',
    art: <CheckArt />,
  },
];

export function HowItWorks() {
  return (
    <ol className="how-cards">
      {STEPS.map((s, i) => (
        <li key={s.title} className="step how-card">
          <div className="how-art" aria-hidden="true">
            {s.art}
          </div>
          <h3>
            <span className="step-no">{i + 1}</span> {s.title}
          </h3>
          <p>{s.text}</p>
          {i < STEPS.length - 1 && <span className="how-next" aria-hidden="true" />}
        </li>
      ))}
    </ol>
  );
}

/** Three services send spans into one file; a change marker sits on the way. */
function RecordArt() {
  return (
    <svg viewBox="0 0 260 120" role="presentation">
      {[16, 49, 82].map((y, i) => (
        <g key={y}>
          <rect x="8" y={y} width="62" height="22" rx="4" className="art-box" />
          <rect x="16" y={y + 8} width={34 - i * 6} height="3" rx="1.5" className="art-line" />
          <path d={`M70 ${y + 11} C 105 ${y + 11}, 115 60, 150 60`} className={`art-flow${i === 2 ? ' bad' : ''}`} />
        </g>
      ))}
      <path d="M112 86l5 5-5 5-5-5z" className="art-change" />
      <path d="M150 34h42l16 16v50a4 4 0 0 1-4 4h-54a4 4 0 0 1-4-4V38a4 4 0 0 1 4-4z" className="art-file" />
      <path d="M192 34v14a2 2 0 0 0 2 2h14" className="art-fold" />
      <text x="179" y="86" textAnchor="middle" className="art-text">
        .autopsy
      </text>
    </svg>
  );
}

/** The file goes to an AI, which writes claims. */
function WriteArt() {
  return (
    <svg viewBox="0 0 260 120" role="presentation">
      <path d="M12 34h26l10 10v32a3 3 0 0 1-3 3H15a3 3 0 0 1-3-3V37a3 3 0 0 1 3-3z" className="art-file" />
      <path d="M38 34v8a2 2 0 0 0 2 2h8" className="art-fold" />
      <path d="M54 60h28M76 54l7 6-7 6" className="art-arrow" />
      <rect x="88" y="36" width="64" height="48" rx="8" className="art-box ai" />
      <path d="M120 46l3.2 8.8L132 58l-8.8 3.2L120 70l-3.2-8.8L108 58l8.8-3.2z" className="art-spark" />
      <text x="120" y="79" textAnchor="middle" className="art-text">
        AI
      </text>
      <path d="M156 60h20M170 54l7 6-7 6" className="art-arrow" />
      {[34, 54, 74].map((y, i) => (
        <g key={y}>
          <rect x="186" y={y} width="62" height="14" rx="3" className="art-box" />
          <rect x="192" y={y + 5.5} width={44 - i * 8} height="3" rx="1.5" className="art-line" />
        </g>
      ))}
    </svg>
  );
}

/** Each claim is checked and gets a verdict. */
function CheckArt() {
  return (
    <svg viewBox="0 0 260 120" role="presentation">
      {[
        { y: 18, kind: 'ok' },
        { y: 49, kind: 'bad' },
        { y: 80, kind: 'maybe' },
      ].map(({ y, kind }, i) => (
        <g key={y}>
          <rect x="10" y={y} width="150" height="22" rx="4" className="art-box" />
          <rect x="18" y={y + 9.5} width={104 - i * 14} height="3" rx="1.5" className="art-line" />
          <path d={`M162 ${y + 11}h36`} className="art-flow" />
          <circle cx="222" cy={y + 11} r="14" className={`art-verdict ${kind}`} />
          {kind === 'ok' && <path d={`M215 ${y + 11.5}l5 5 9-10`} className="art-mark" />}
          {kind === 'bad' && <path d={`M216 ${y + 5}l12 12M228 ${y + 5}l-12 12`} className="art-mark" />}
          {kind === 'maybe' && (
            <text x="222" y={y + 16} textAnchor="middle" className="art-q">
              ?
            </text>
          )}
        </g>
      ))}
    </svg>
  );
}
