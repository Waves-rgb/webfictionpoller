/** The toast-region island (vanilla, no framework — it ships on every page):
 * paints the toast store into the server-rendered `.toast-region` live
 * region. Text goes through `textContent` only; state is a 10px solid
 * square, never an icon.
 *
 * A toast keeps its element while it is on show, however the store moves
 * the others: one that folds a tally only has its title rewritten, so a
 * button under the pointer is never replaced mid-press.
 */

import {
  dismissToast,
  getToast,
  getToasts,
  subscribeToasts,
  type Toast,
} from '../runtime/toast';
import { glyphElement } from '../runtime/glyphs';
import type { IslandFactory } from '../runtime/mount';

export const toastRegionIsland: IslandFactory = (root) => {
  const nodes = new Map<number, HTMLElement>();
  const render = (): void => {
    const shown = getToasts();
    const kept = new Set(shown.map((t) => t.id));
    for (const [id, node] of nodes) {
      if (!kept.has(id)) {
        node.remove();
        nodes.delete(id);
      }
    }
    shown.forEach((t, index) => {
      let node = nodes.get(t.id);
      if (node === undefined) {
        node = toastNode(t.id);
        nodes.set(t.id, node);
      } else if (node.dataset.shape !== shape(t)) {
        const fresh = toastNode(t.id);
        node.replaceWith(fresh);
        node = fresh;
        nodes.set(t.id, node);
      } else {
        syncNode(node, t);
      }
      // A toast that waited, or took a success's place, joins the end.
      if (root.children[index] !== node) {
        root.insertBefore(node, root.children[index] ?? null);
      }
    });
  };
  render();
  const unsubscribe = subscribeToasts(render);
  return () => {
    unsubscribe();
    root.replaceChildren();
    nodes.clear();
  };
};

/** What decides an element's structure. A folded tally changes the title
 * only, so it keeps its element. */
function shape(t: Toast): string {
  return [t.kind, t.detail === undefined ? '' : 'detail', t.actions.map((a) => a.label).join('|')]
    .join('~');
}

function syncNode(node: HTMLElement, t: Toast): void {
  const title = node.querySelector<HTMLElement>('.toast__title');
  if (title !== null && title.textContent !== t.title) title.textContent = t.title;
  const detail = node.querySelector<HTMLElement>('.toast__detail');
  if (detail !== null && t.detail !== undefined && detail.textContent !== t.detail) {
    detail.textContent = t.detail;
  }
}

function toastNode(id: number): HTMLElement {
  const t = getToast(id);
  const el = document.createElement('div');
  if (t === undefined) return el;
  el.dataset.shape = shape(t);
  el.className = `toast toast--${t.kind}`;
  el.setAttribute('role', 'status');

  const sq = document.createElement('span');
  sq.className = 'toast__sq';
  sq.setAttribute('aria-hidden', 'true');
  el.appendChild(sq);

  const body = document.createElement('div');
  body.className = 'toast__body';
  const title = document.createElement('p');
  title.className = 'toast__title';
  title.textContent = t.title;
  body.appendChild(title);
  if (t.detail !== undefined) {
    const detail = document.createElement('p');
    detail.className = 'toast__detail';
    detail.textContent = t.detail;
    body.appendChild(detail);
  }
  if (t.actions.length > 0) {
    const actions = document.createElement('div');
    actions.className = 'toast__actions';
    for (const action of t.actions) {
      const btn = document.createElement('button');
      btn.type = 'button';
      btn.className = 'toast__undo';
      btn.textContent = action.label;
      btn.addEventListener('click', () => {
        // The slip may have folded more in since it was drawn: undo the lot.
        for (const current of getToast(id)?.actions ?? []) current.run();
        dismissToast(id);
      });
      actions.appendChild(btn);
    }
    body.appendChild(actions);
  }
  el.appendChild(body);

  const dismiss = document.createElement('button');
  dismiss.type = 'button';
  dismiss.className = 'toast__dismiss';
  dismiss.setAttribute('aria-label', 'Dismiss notification');
  dismiss.appendChild(glyphElement('close', 'glyph'));
  dismiss.addEventListener('click', () => dismissToast(id));
  el.appendChild(dismiss);
  return el;
}
