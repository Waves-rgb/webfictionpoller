/** The toast-region island (vanilla, no framework — it ships on every page):
 * paints the toast store into the server-rendered `.toast-region` live
 * region. Text goes through `textContent` only; state is a 10px solid
 * square, never an icon.
 */

import { dismissToast, getToasts, subscribeToasts, type Toast } from '../runtime/toast';
import { glyphElement } from '../runtime/glyphs';
import type { IslandFactory } from '../runtime/mount';

export const toastRegionIsland: IslandFactory = (root) => {
  const render = (): void => {
    root.replaceChildren(...getToasts().map(toastNode));
  };
  render();
  const unsubscribe = subscribeToasts(render);
  return () => {
    unsubscribe();
    root.replaceChildren();
  };
};

function toastNode(t: Toast): HTMLElement {
  const el = document.createElement('div');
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
        action.run();
        dismissToast(t.id);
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
  dismiss.addEventListener('click', () => dismissToast(t.id));
  el.appendChild(dismiss);
  return el;
}
