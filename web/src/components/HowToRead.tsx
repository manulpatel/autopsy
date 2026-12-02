import { useState } from 'react';

const KEY = 'autopsy.howto.closed';

/** A short legend, open the first time and remembered as closed once the reader closes it. */
export function HowToRead() {
  const [open, setOpen] = useState(() => {
    try {
      return window.localStorage.getItem(KEY) !== '1';
    } catch {
      return true;
    }
  });
  return (
    <details
      className="card howto"
      open={open}
      onToggle={(e) => {
        const now = (e.currentTarget as HTMLDetailsElement).open;
        setOpen(now);
        try {
          window.localStorage.setItem(KEY, now ? '0' : '1');
        } catch {
          // Blocked storage: the legend just opens again next time.
        }
      }}
    >
      <summary>
        <span className="panel-label inline">READ ME FIRST</span> How to read this page
      </summary>
      <ul>
        <li>
          <strong>The card above</strong> says what broke first and the most likely cause. It is a ranked
          hypothesis with evidence, not proof.
        </li>
        <li>
          <strong>Service map:</strong> arrows point from caller to callee, and a red ROOT tag marks a service
          that broke on its own. Drag the time slider to replay the incident. Brass ticks are changes that
          could be the cause.
        </li>
        <li>
          <strong>Suspects:</strong> changes made before the failure, scored by timing. &quot;Rule out&quot;
          re-ranks the others; it does not simulate a world without that change.
        </li>
        <li>
          <strong>Claims:</strong> the AI&apos;s sentences, each with the structured check the engine ran.
          SUPPORTED, CONTRADICTED and UNVERIFIABLE are the engine&apos;s verdicts. A wording mismatch means the
          sentence does not say what its own check says. Edit the JSON and watch the verdicts change.
        </li>
      </ul>
    </details>
  );
}
