import { describe, expect, it } from 'vitest';
import { cleanUrl, siteLinks } from './links';

describe('siteLinks', () => {
  it('keeps the fixed order video, blog, source and names the host', () => {
    const l = siteLinks({
      VITE_SOURCE_URL: 'https://codeberg.org/someone/autopsy',
      VITE_VIDEO_URL: 'https://www.youtube.com/watch?v=abc',
      VITE_BLOG_URL: 'https://dev.to/someone/autopsy',
    });
    expect(l.map((x) => [x.kind, x.where])).toEqual([
      ['video', 'youtube.com'],
      ['blog', 'dev.to'],
      ['source', 'codeberg.org'],
    ]);
  });
  it('shows nothing for links that are not set', () => {
    expect(siteLinks({})).toEqual([]);
    expect(siteLinks({ VITE_BLOG_URL: '' })).toEqual([]);
  });
  it('drops anything that is not an absolute https link', () => {
    expect(cleanUrl('javascript:alert(1)')).toBeNull();
    expect(cleanUrl('http://example.org')).toBeNull();
    expect(cleanUrl('example.org')).toBeNull();
    expect(cleanUrl(' https://youtu.be/x ')?.hostname).toBe('youtu.be');
  });
});
