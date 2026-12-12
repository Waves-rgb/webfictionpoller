/** Media-query helpers. */

export function media(query: string): MediaQueryList {
  return window.matchMedia(query);
}

export function prefersReducedMotion(): boolean {
  return media('(prefers-reduced-motion: reduce)').matches;
}

export function isCoarsePointer(): boolean {
  return media('(pointer: coarse)').matches;
}

export function isMobileWidth(): boolean {
  return media('(width < 64rem)').matches;
}

/** Fires `cb` whenever the query flips; returns an unsubscribe function. */
export function onMediaChange(query: string, cb: (matches: boolean) => void): () => void {
  const mql = media(query);
  const handler = (e: MediaQueryListEvent): void => cb(e.matches);
  mql.addEventListener('change', handler);
  return () => mql.removeEventListener('change', handler);
}
