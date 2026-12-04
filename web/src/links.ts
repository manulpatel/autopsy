// The project's outside links (demo video, write-up, source). They are set at build time, so
// the repository never hard-codes an account, and a link that is not set is not shown.
//   VITE_VIDEO_URL=https://... VITE_BLOG_URL=https://... VITE_SOURCE_URL=https://... npm run build
// Locally they can live in web/.env.local (git-ignored); see web/.env.example.

export type LinkKind = 'video' | 'blog' | 'source';

export interface SiteLink {
  kind: LinkKind;
  /** What the link does, in the reader's words. */
  label: string;
  /** The host, shown quietly beside the label so a reader knows where it goes. */
  where: string;
  href: string;
}

const ORDER: { kind: LinkKind; label: string }[] = [
  { kind: 'video', label: 'Watch the demo' },
  { kind: 'blog', label: 'Read the write-up' },
  { kind: 'source', label: 'Dissect the code' },
];

/** Only absolute https links survive; anything else (empty, typo, javascript:) is dropped. */
export function cleanUrl(raw: string | undefined): URL | null {
  if (!raw) return null;
  try {
    const u = new URL(raw.trim());
    return u.protocol === 'https:' ? u : null;
  } catch {
    return null;
  }
}

/** "youtube.com" for https://www.youtube.com/watch?v=..., "youtu.be" stays "youtu.be". */
export function hostLabel(u: URL): string {
  return u.hostname.replace(/^(www|m)\./, '');
}

export function siteLinks(env: Partial<Record<'VITE_VIDEO_URL' | 'VITE_BLOG_URL' | 'VITE_SOURCE_URL', string>>): SiteLink[] {
  const raw: Record<LinkKind, string | undefined> = {
    video: env.VITE_VIDEO_URL,
    blog: env.VITE_BLOG_URL,
    source: env.VITE_SOURCE_URL,
  };
  const out: SiteLink[] = [];
  for (const { kind, label } of ORDER) {
    const u = cleanUrl(raw[kind]);
    if (u) out.push({ kind, label, where: hostLabel(u), href: u.toString() });
  }
  return out;
}

/** The links of this build. */
export const SITE_LINKS: SiteLink[] = siteLinks({
  VITE_VIDEO_URL: import.meta.env.VITE_VIDEO_URL as string | undefined,
  VITE_BLOG_URL: import.meta.env.VITE_BLOG_URL as string | undefined,
  VITE_SOURCE_URL: import.meta.env.VITE_SOURCE_URL as string | undefined,
});
