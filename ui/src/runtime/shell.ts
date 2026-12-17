/** Shell behaviours that need a sprinkle of JS but no island: rail collapse,
 * native <dialog> opening, and click-away/Escape for <details> menus.
 * All delegation-based; the server only adds data attributes.
 */

import { prefersReducedMotion } from './media';

const RAIL_KEY = 'wfp.rail';

export function initShell(): void {
  document.addEventListener('click', (e) => {
    const target = e.target as Element | null;

    const railToggle = target?.closest<HTMLElement>('[data-action="toggle-rail"]');
    if (railToggle !== null && railToggle !== undefined) {
      const shell = document.querySelector<HTMLElement>('[data-shell]');
      if (shell !== null) {
        const collapsed = shell.getAttribute('data-rail') === 'collapsed';
        const next = collapsed ? 'expanded' : 'collapsed';
        shell.setAttribute('data-rail', next);
        try {
          localStorage.setItem(RAIL_KEY, next);
        } catch {
          // private browsing — session-only persistence
        }
      }
      return;
    }

    const opener = target?.closest<HTMLElement>('[data-dialog-open]');
    if (opener !== null && opener !== undefined) {
      const id = opener.getAttribute('data-dialog-open') ?? '';
      const dialog = document.getElementById(id);
      if (dialog instanceof HTMLDialogElement && !dialog.open) dialog.showModal();
      return;
    }

    const closer = target?.closest<HTMLElement>('[data-dialog-close]');
    if (closer !== null && closer !== undefined) {
      closer.closest('dialog')?.close();
      return;
    }

    // Click-away closes open <details data-menu> dropdowns.
    if (target?.closest('details[data-menu]') === null && target?.closest('details[data-menu]') === undefined) {
      for (const menu of document.querySelectorAll<HTMLDetailsElement>('details[data-menu][open]')) {
        menu.removeAttribute('open');
      }
    }

    // Choosing from a menu closes it. A native <details> stays open on its
    // own, which left a menu covering the controls after a choice was made.
    const chosen = target?.closest<HTMLElement>('details[data-menu] .menu button, details[data-menu] .menu a');
    if (chosen !== null && chosen !== undefined) {
      chosen.closest('details[data-menu]')?.removeAttribute('open');
    }
  });

  // A menu that opens low in the viewport scrolls into view; the menu's
  // scroll margin keeps it clear of the bottom bar.
  document.addEventListener(
    'toggle',
    (e) => {
      const details = e.target;
      if (
        details instanceof HTMLDetailsElement &&
        details.matches('details[data-menu]') &&
        details.open
      ) {
        details
          .querySelector('.menu')
          ?.scrollIntoView({ block: 'nearest', behavior: prefersReducedMotion() ? 'auto' : 'smooth' });
      }
    },
    true,
  );

  document.addEventListener('keydown', (e) => {
    if (e.key !== 'Escape') return;
    for (const menu of document.querySelectorAll<HTMLDetailsElement>('details[data-menu][open]')) {
      menu.removeAttribute('open');
    }
  });

  // A tab row that overflows (the Admin page's sections on a phone) opens
  // with its current tab in view. Only the row moves, never the page.
  const currentTab = document.querySelector<HTMLElement>('.tabs [aria-current="page"]');
  if (currentTab !== null) {
    currentTab.scrollIntoView({ block: 'nearest', inline: 'nearest' });
  }

  restoreRail();
}

function restoreRail(): void {
  let saved: string | null = null;
  try {
    saved = localStorage.getItem(RAIL_KEY);
  } catch {
    return;
  }
  if (saved !== 'collapsed') return;
  document.querySelector<HTMLElement>('[data-shell]')?.setAttribute('data-rail', 'collapsed');
}
