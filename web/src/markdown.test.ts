import { describe, expect, it } from 'vitest';
import { copyMessage, copyText, markdownFileName } from './markdown';

describe('copyText', () => {
  it('reports a successful copy and passes the text through unchanged', async () => {
    let written = '';
    const outcome = await copyText('# Autopsy incident report\n', {
      writeText: (t) => {
        written = t;
        return Promise.resolve();
      },
    });
    expect(outcome).toBe('copied');
    expect(written).toBe('# Autopsy incident report\n');
  });
  it('reports a refused clipboard instead of throwing', async () => {
    const outcome = await copyText('x', { writeText: () => Promise.reject(new Error('NotAllowedError')) });
    expect(outcome).toBe('blocked');
  });
  it('reports a missing clipboard API', async () => {
    expect(await copyText('x', undefined)).toBe('unavailable');
  });
});

describe('copyMessage', () => {
  it('points to the download link whenever the copy failed', () => {
    expect(copyMessage('copied')).toMatch(/Copied/);
    expect(copyMessage('blocked')).toMatch(/Download \.md/);
    expect(copyMessage('unavailable')).toMatch(/Download \.md/);
  });
});

describe('markdownFileName', () => {
  it('swaps the .autopsy extension for .md', () => {
    expect(markdownFileName('complex-outage.autopsy')).toBe('complex-outage.md');
    expect(markdownFileName('CASE.AUTOPSY')).toBe('CASE.md');
  });
  it('falls back to incident.md', () => {
    expect(markdownFileName(null)).toBe('incident.md');
    expect(markdownFileName('.autopsy')).toBe('incident.md');
  });
  it('removes path separators and odd characters', () => {
    expect(markdownFileName('../../etc/passwd.autopsy')).toBe('etc_passwd.md');
    expect(markdownFileName('a b<c>|d.autopsy')).toBe('a_b_c__d.md');
    expect(markdownFileName('x'.repeat(300)).length).toBe(103);
  });
});
