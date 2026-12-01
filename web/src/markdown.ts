/**
 * Helpers for the Markdown export (spec 11). The Markdown itself is written by the Rust
 * engine (`autopsy_core::markdown`), the same function the command line uses. These helpers
 * only name the file and put the text on the clipboard.
 */

/** What happened when we tried to copy. */
export type CopyOutcome = 'copied' | 'blocked' | 'unavailable';

/** The part of `navigator.clipboard` we use, so tests can pass a fake one. */
export interface ClipboardLike {
  writeText(text: string): Promise<void>;
}

/**
 * Write `text` to the clipboard. Never throws: a browser may have no clipboard API (an
 * insecure page) or may refuse it (permissions, no user gesture), and both are reported.
 */
export async function copyText(text: string, clipboard: ClipboardLike | undefined): Promise<CopyOutcome> {
  if (!clipboard || typeof clipboard.writeText !== 'function') return 'unavailable';
  try {
    await clipboard.writeText(text);
    return 'copied';
  } catch {
    return 'blocked';
  }
}

/** The line shown to the reader after a copy attempt. */
export function copyMessage(outcome: CopyOutcome): string {
  switch (outcome) {
    case 'copied':
      return 'Copied the Markdown report to the clipboard.';
    case 'blocked':
      return 'The browser blocked the clipboard. Use "Download .md" instead.';
    case 'unavailable':
      return 'This browser offers no clipboard here. Use "Download .md" instead.';
  }
}

/**
 * A safe download name from the bundle's file name: `complex-outage.autopsy` gives
 * `complex-outage.md`. Anything but letters, digits, `.`, `_` and `-` becomes `_`, so a
 * hostile file name cannot carry a path or odd characters into the save dialog.
 */
export function markdownFileName(bundleFileName: string | null): string {
  const base = (bundleFileName ?? '').replace(/\.autopsy$/i, '');
  const safe = base.replace(/[^A-Za-z0-9._-]/g, '_').replace(/^[._]+/, '').slice(0, 100);
  return `${safe === '' ? 'incident' : safe}.md`;
}
