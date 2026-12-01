import { describe, expect, it } from 'vitest';
import { DEFAULT_TRACE_TEMPLATE, traceUrl } from './traceLinks';

const ID = '0123456789abcdef0123456789abcdef';

describe('traceUrl', () => {
  it('fills the template with the trace id', () => {
    expect(traceUrl(DEFAULT_TRACE_TEMPLATE, ID)).toBe(`http://localhost:8080/jaeger/ui/trace/${ID}`);
  });
  it('supports a template with the id in a query string', () => {
    expect(traceUrl('https://tempo.example/explore?traceId={trace_id}', ID)).toBe(
      `https://tempo.example/explore?traceId=${ID}`,
    );
  });
  it('refuses links that are not http or https', () => {
    expect(traceUrl('javascript:alert("{trace_id}")', ID)).toBeNull();
    expect(traceUrl('data:text/html,{trace_id}', ID)).toBeNull();
  });
  it('refuses a template without the placeholder', () => {
    expect(traceUrl('http://localhost:8080/', ID)).toBeNull();
  });
  it('refuses ids that are not 32 hex digits', () => {
    expect(traceUrl(DEFAULT_TRACE_TEMPLATE, 'abc')).toBeNull();
    expect(traceUrl(DEFAULT_TRACE_TEMPLATE, `${ID}/../x`)).toBeNull();
    expect(traceUrl(DEFAULT_TRACE_TEMPLATE, 'z'.repeat(32))).toBeNull();
  });
});
