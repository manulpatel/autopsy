import type { ComponentType } from 'react';
import type { LinkKind, SiteLink } from '../links';
import { CaseFile, FilmFrame, Scalpel } from './art';

const ICON: Record<LinkKind, ComponentType<{ size?: number }>> = { video: FilmFrame, blog: CaseFile, source: Scalpel };

/**
 * The outside links. `bar`: compact, in the top bar (labels collapse to icons on phones).
 * `foot`: one row per link with where it goes, at the end of the page.
 */
export function SiteLinks({ links, variant }: { links: SiteLink[]; variant: 'bar' | 'foot' }) {
  if (links.length === 0) return null;
  return (
    <ul className={`site-links site-links-${variant}`} aria-label="Project links">
      {links.map((l) => {
        const Icon = ICON[l.kind];
        return (
          <li key={l.kind}>
            <a className={`site-link ${l.kind}`} href={l.href} target="_blank" rel="noopener noreferrer" aria-label={`${l.label} (${l.where}, opens in a new tab)`}>
              <Icon size={variant === 'foot' ? 22 : 18} />
              <span className="site-link-label">{l.label}</span>
              {variant === 'foot' && <span className="site-link-where mono">{l.where}</span>}
              {variant === 'foot' && <span className="site-link-go" aria-hidden="true" />}
            </a>
          </li>
        );
      })}
    </ul>
  );
}
