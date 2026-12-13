/** The gate island: the human details of the cover's form. The server
 * renders the whole page; this island only wires what a form needs to work
 * for a person — no custom controls inside the inputs, so the password
 * manager is never fought.
 *
 *  - Focus goes to the first empty field (after a refusal, that is the
 *    password — the thing to fix).
 *  - A password field can be shown: the Show button beside its label.
 *  - Caps Lock is noticed, per field, in a line that says so.
 *  - On first run the password is asked twice; a mismatch never leaves the
 *    browser. It is announced in the refusal slot (role="alert") and the
 *    repeat field takes the focus.
 */

import type { IslandCleanup, IslandFactory } from '../runtime/mount';

interface GateForm extends HTMLFormElement {
  readonly dataset: DOMStringMap & { gateKind?: string };
}

function firstEmptyField(root: HTMLElement): HTMLInputElement | null {
  const fields = root.querySelectorAll<HTMLInputElement>('input');
  for (const field of fields) {
    if (field.value.length === 0) return field;
  }
  return fields[0] ?? null;
}

/** The refusal slot above the form: it holds its height either way, so a
 * client-side refusal can borrow the same place the server's refusals use. */
function slotOf(root: HTMLElement): HTMLElement | null {
  return (
    document.querySelector<HTMLElement>('[data-gate-slot]') ??
    root.closest('main')?.querySelector<HTMLElement>('[data-gate-slot]') ??
    null
  );
}

function announceRefusal(root: HTMLElement, message: string): void {
  const slot = slotOf(root);
  if (slot === null) return;
  slot.replaceChildren();
  const notice = document.createElement('div');
  notice.className = 'notice notice--failure';
  notice.setAttribute('role', 'alert');
  const square = document.createElement('span');
  square.className = 'notice__sq';
  square.setAttribute('aria-hidden', 'true');
  const body = document.createElement('span');
  body.className = 'notice__body';
  body.textContent = message;
  notice.append(square, body);
  slot.append(notice);
}

function clearRefusal(root: HTMLElement): void {
  slotOf(root)?.replaceChildren();
}

export const gateIsland: IslandFactory = (root, _data): IslandCleanup => {
  const form = root.querySelector<GateForm>('form[data-gate-form]');
  const cleanups: (() => void)[] = [];

  // The first empty field takes the focus: on a refused sign-in that is the
  // password, on first run the account (empty) or the password (refilled).
  const focusTarget = firstEmptyField(root);
  focusTarget?.focus();

  // Show / hide per password field. The button sits beside the label; the
  // input itself stays a standard control.
  for (const toggle of root.querySelectorAll<HTMLButtonElement>('button[data-gate-show]')) {
    const id = toggle.getAttribute('data-gate-show') ?? '';
    const field = document.getElementById(id);
    if (!(field instanceof HTMLInputElement)) continue;
    const onToggle = (): void => {
      const shown = field.type === 'text';
      field.type = shown ? 'password' : 'text';
      toggle.textContent = shown ? 'Show' : 'Hide';
      toggle.setAttribute('aria-pressed', shown ? 'false' : 'true');
      field.focus();
    };
    toggle.addEventListener('click', onToggle);
    cleanups.push(() => toggle.removeEventListener('click', onToggle));
  }

  // Caps Lock, noticed per password field while it has the focus.
  const capsLine = (id: string): HTMLElement | null =>
    document.querySelector<HTMLElement>(`[data-gate-caps="${CSS.escape(id)}"]`);
  for (const field of root.querySelectorAll<HTMLInputElement>('input[type="password"]')) {
    const line = capsLine(field.id);
    if (line === null) continue;
    const notice = (event: Event): void => {
      if (event instanceof KeyboardEvent) {
        line.setAttribute('data-on', event.getModifierState('CapsLock') ? 'true' : 'false');
      }
    };
    const hide = (): void => line.setAttribute('data-on', 'false');
    field.addEventListener('keydown', notice);
    field.addEventListener('keyup', notice);
    field.addEventListener('blur', hide);
    cleanups.push(() => {
      field.removeEventListener('keydown', notice);
      field.removeEventListener('keyup', notice);
      field.removeEventListener('blur', hide);
    });
  }

  // First run: the two passwords must agree before anything is sent. The
  // server's rule (at least 8 characters) is untouched; this only compares.
  if (form !== null && form.dataset.gateKind === 'setup') {
    const password = document.getElementById('gate-password');
    const repeat = document.getElementById('gate-password-repeat');
    if (password instanceof HTMLInputElement && repeat instanceof HTMLInputElement) {
      const onInput = (): void => {
        if (repeat.value === password.value) clearRefusal(root);
      };
      repeat.addEventListener('input', onInput);
      cleanups.push(() => repeat.removeEventListener('input', onInput));

      const onSubmit = (event: Event): void => {
        if (repeat.value === password.value) return;
        event.preventDefault();
        announceRefusal(root, 'The two passwords do not match — nothing was sent.');
        repeat.focus();
      };
      form.addEventListener('submit', onSubmit);
      cleanups.push(() => form.removeEventListener('submit', onSubmit));
    }
  }

  return () => {
    for (const cleanup of cleanups) cleanup();
  };
};
