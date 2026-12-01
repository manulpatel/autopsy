import { useEffect, useMemo, useState } from 'react';
import { markdown } from '../engine';
import { copyMessage, copyText, markdownFileName } from '../markdown';

interface Props {
  bytes: Uint8Array;
  /** The postmortem in the claims box (a stored one is already copied there). */
  postmortemText: string;
  excluded: string[];
  fileName: string | null;
}

/**
 * "Copy as Markdown" and "Download .md": the incident as a postmortem document to paste into
 * a ticket. The engine writes the text; nothing leaves the browser except through the
 * clipboard or the file the reader saves.
 */
export function ExportMarkdown({ bytes, postmortemText, excluded, fileName }: Props) {
  const [status, setStatus] = useState('');
  // Recomputed when the bundle, the exclusions or the postmortem change, so the export always
  // says what the page says.
  const result = useMemo(() => {
    try {
      return { text: markdown(bytes, postmortemText, excluded), error: null };
    } catch (e) {
      return { text: null, error: e instanceof Error ? e.message : String(e) };
    }
  }, [bytes, postmortemText, excluded]);
  // A Blob URL for the download link: made in the browser, so no network. Revoked when the
  // text changes or the panel goes away, so old copies do not pile up in memory.
  const [href, setHref] = useState<string | null>(null);
  useEffect(() => {
    if (result.text === null) {
      setHref(null);
      return;
    }
    const url = URL.createObjectURL(new Blob([result.text], { type: 'text/markdown;charset=utf-8' }));
    setHref(url);
    return () => URL.revokeObjectURL(url);
  }, [result.text]);
  useEffect(() => setStatus(''), [result.text]);

  const copy = async () => {
    if (result.text === null) return;
    setStatus(copyMessage(await copyText(result.text, navigator.clipboard)));
  };
  const name = markdownFileName(fileName);
  return (
    <div className="export" data-testid="export-markdown">
      <button
        type="button"
        onClick={() => void copy()}
        disabled={result.text === null}
        aria-label="Copy this incident report as Markdown"
      >
        Copy as Markdown
      </button>
      {href ? (
        <a className="button" href={href} download={name} aria-label={`Download this incident report as ${name}`}>
          Download .md
        </a>
      ) : (
        <span className="button disabled" aria-disabled="true">
          Download .md
        </span>
      )}
      <span className="export-status" role="status" aria-live="polite">
        {result.error ? `Could not build the Markdown: ${result.error}` : status}
      </span>
    </div>
  );
}
