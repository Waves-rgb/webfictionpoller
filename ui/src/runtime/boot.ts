/** One call brings the runtime up: register islands, wire theme switching,
 * shell behaviours and the shortcut registry, then mount server-rendered
 * island slots.
 */

import { mountIslands, island, type IslandFactory } from './mount';
import { toastRegionIsland } from '../islands/toast-region';
import { initThemeSwitcher } from './theme';
import { initShortcuts } from './shortcuts';
import { initShell } from './shell';
import { initDots } from './dots';
import { initPwa } from './pwa';
import { initOutbox } from './outbox';

export type IslandEntry = readonly [string, IslandFactory];

export interface BootOptions {
  /** Islands to register; defaults to the production set (toast region). */
  readonly islands?: readonly IslandEntry[];
}

declare global {
  interface Window {
    /** Cross-bundle guard: app.js and demo.js may both call boot(). */
    __wfUiWired?: boolean;
  }
}

export function boot(opts: BootOptions = {}): void {
  const entries: readonly IslandEntry[] = opts.islands ?? [['toasts', toastRegionIsland]];
  for (const [name, factory] of entries) island(name, factory);

  // The two bundles share one realm; wire the global handlers exactly once.
  if (window.__wfUiWired !== true) {
    window.__wfUiWired = true;
    initThemeSwitcher();
    initShortcuts();
    initShell();
    initDots();
    initPwa();
    initOutbox();
  }

  const names = new Set(entries.map(([name]) => name));
  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', () => mountIslands(document, names), { once: true });
  } else {
    mountIslands(document, names);
  }
}
