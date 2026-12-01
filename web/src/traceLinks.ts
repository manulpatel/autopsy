/**
 * Trace links. A bundle holds trace IDs but never a URL: where a trace can be opened depends on
 * who reads the bundle (their Jaeger, their Tempo). The reader's URL template stays in this
 * browser only (localStorage) and is never written into a bundle.
 */
export const DEFAULT_TRACE_TEMPLATE = 'http://localhost:8080/jaeger/ui/trace/{trace_id}';
const STORAGE_KEY = 'autopsy.traceUrlTemplate';
const TRACE_ID = /^[0-9a-f]{32}$/i;

/**
 * Build a link for one trace, or null when it is not safe or not possible.
 *
 * Only http and https links are produced (a template such as `javascript:...` must never
 * become a clickable link), and only a well-formed 32-digit hex trace ID is substituted.
 */
export function traceUrl(template: string, traceId: string): string | null {
  if (!TRACE_ID.test(traceId) || !template.includes('{trace_id}')) return null;
  const candidate = template.split('{trace_id}').join(traceId);
  try {
    const url = new URL(candidate);
    return url.protocol === 'http:' || url.protocol === 'https:' ? url.href : null;
  } catch {
    return null;
  }
}

/** The saved template, or the default. Storage can be blocked, so every access is guarded. */
export function loadTemplate(): string {
  try {
    return window.localStorage.getItem(STORAGE_KEY) ?? DEFAULT_TRACE_TEMPLATE;
  } catch {
    return DEFAULT_TRACE_TEMPLATE;
  }
}

export function saveTemplate(template: string): void {
  try {
    window.localStorage.setItem(STORAGE_KEY, template);
  } catch {
    // Private mode or blocked storage: the template just lasts until the page is closed.
  }
}
