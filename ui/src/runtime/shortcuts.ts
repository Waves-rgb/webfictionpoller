/** Global keyboard shortcut registry.
 *
 * Combos are strings like `"j"`, `"shift+?"`, `"mod+k"`. Single-letter and
 * plain combos never fire while the user is typing in a field. `?` shows the
 * help listing (wired by the shell later); the registry is the single source
 * of truth for what exists.
 */

export interface Shortcut {
  readonly combo: string;
  readonly label: string;
  readonly scope: string;
  fn: (e: KeyboardEvent) => void;
}

const shortcuts = new Map<string, Shortcut>();
let installed = false;

/** Idempotently attaches the global keydown listener. */
export function initShortcuts(): void {
  install();
}

export function registerShortcut(combo: string, label: string, fn: (e: KeyboardEvent) => void, scope = 'Global'): () => void {
  const key = normalizeCombo(combo);
  shortcuts.set(key, { combo: key, label, fn, scope });
  install();
  return () => shortcuts.delete(key);
}

export function unregisterShortcut(combo: string): void {
  shortcuts.delete(normalizeCombo(combo));
}

export function listShortcuts(): readonly Shortcut[] {
  return [...shortcuts.values()];
}

export function lookupShortcut(combo: string): Shortcut | undefined {
  return shortcuts.get(normalizeCombo(combo));
}

function normalizeCombo(combo: string): string {
  return combo
    .toLowerCase()
    .split('+')
    .map((part) => part.trim())
    .filter((part) => part.length > 0)
    .sort((a, b) => rank(a) - rank(b))
    .join('+');
}

function rank(part: string): number {
  if (part === 'mod') return 0;
  if (part === 'alt') return 1;
  if (part === 'shift') return 2;
  return 3;
}

function isTypingTarget(t: EventTarget | null): boolean {
  if (!(t instanceof HTMLElement)) return false;
  const tag = t.tagName;
  return tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT' || t.isContentEditable;
}

function comboFromEvent(e: KeyboardEvent): string {
  const parts: string[] = [];
  if (e.ctrlKey || e.metaKey) parts.push('mod');
  if (e.altKey) parts.push('alt');
  if (e.shiftKey) parts.push('shift');
  parts.push(e.key.length === 1 ? e.key.toLowerCase() : e.key);
  return parts.join('+');
}

function onKeyDown(e: KeyboardEvent): void {
  if (e.defaultPrevented) return;
  const combo = comboFromEvent(e);
  const shortcut = shortcuts.get(combo);
  if (shortcut === undefined) return;
  if (isTypingTarget(e.target) && !combo.startsWith('mod')) return;
  e.preventDefault();
  shortcut.fn(e);
}

function install(): void {
  if (installed) return;
  installed = true;
  document.addEventListener('keydown', onKeyDown);
}
