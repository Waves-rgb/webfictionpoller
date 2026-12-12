/** The pending / confirmed / failed action helper behind "saving is not
 * terrible any more": every mutation runs optimistically, rolls back on
 * failure, and reports through toasts. Destructive actions attach an undo.
 */

import { ApiError } from './api';
import { toast, toastError, toastOk } from './toast';

export interface UndoSpec {
  /** Extra label on the toast button; defaults to "Undo". */
  readonly label?: string;
  /** Reverts the change; runs after the main action confirmed. */
  run: () => Promise<void> | void;
}

export interface ActionOptions<T> {
  attempt: () => Promise<T>;
  /** Enter the pending visual state (before the request leaves). */
  pending?: () => void;
  /** Commit the confirmed server state. */
  confirmed?: (value: T) => void;
  /** Called on failure, after `rollback`. */
  failed?: (err: unknown) => void;
  /** Restore the pre-action UI state on failure. */
  rollback?: () => void;
  /** Success toast title; `false` silences it. Default "Saved". */
  okToast?: string | false;
  /** Failure toast title; `false` silences it. Default "Something went wrong". */
  errToast?: string | false;
  /** When set, the success toast grows an Undo button (sticks for 8s). */
  undo?: UndoSpec;
}

export interface ActionResult<T> {
  readonly ok: boolean;
  readonly value?: T;
  readonly error?: unknown;
}

export async function run<T>(opts: ActionOptions<T>): Promise<ActionResult<T>> {
  opts.pending?.();
  try {
    const value = await opts.attempt();
    opts.confirmed?.(value);

    if (opts.okToast !== false) {
      const title = opts.okToast ?? 'Saved';
      if (opts.undo !== undefined) {
        const undo = opts.undo;
        toast('ok', title, {
          timeoutMs: 8000,
          actions: [
            {
              label: undo.label ?? 'Undo',
              run: () => {
                void Promise.resolve(undo.run()).then(
                  () => toast('info', 'Undone', { timeoutMs: 3000 }),
                  () => toastError('Undo failed', { timeoutMs: 6000 }),
                );
              },
            },
          ],
        });
      } else {
        toastOk(title);
      }
    }
    return { ok: true, value };
  } catch (err) {
    opts.rollback?.();
    opts.failed?.(err);
    if (opts.errToast !== false) {
      const title = opts.errToast ?? 'Something went wrong';
      toastError(title, { detail: describeError(err), timeoutMs: 7000 });
    }
    return { ok: false, error: err };
  }
}

export function describeError(err: unknown): string | undefined {
  if (err instanceof ApiError) {
    if (err.status === 0) return 'Network unavailable — check your connection.';
    return err.message;
  }
  if (err instanceof Error) return err.message;
  return undefined;
}

/** Sugar for the overwhelmingly common shape: optimistic local update, one
 * POST, rollback + error toast on failure, undo support. */
export function optimistic<T>(opts: {
  attempt: () => Promise<T>;
  apply: () => void;
  revert: () => void;
  okToast?: string | false;
  errToast?: string | false;
  undo?: UndoSpec;
}): Promise<ActionResult<T>> {
  return run({
    attempt: opts.attempt,
    pending: opts.apply,
    confirmed: () => {},
    rollback: opts.revert,
    okToast: opts.okToast,
    errToast: opts.errToast,
    undo: opts.undo,
  });
}

export { toastOk };
