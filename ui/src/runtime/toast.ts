/** Queued, dismissible toast store (framework-agnostic).
 *
 * The server renders an empty `.toast-region` with `aria-live="polite"`;
 * the toast-region island subscribes here and paints whatever is queued.
 */

export type ToastKind = 'ok' | 'error' | 'info';

export interface ToastAction {
  readonly label: string;
  run: () => void;
}

export interface Toast {
  readonly id: number;
  readonly kind: ToastKind;
  readonly title: string;
  readonly detail?: string;
  readonly actions: readonly ToastAction[];
}

export interface ToastSpec {
  readonly detail?: string;
  /** 0 means "sticky until dismissed". */
  readonly timeoutMs?: number;
  readonly actions?: readonly ToastAction[];
}

type Listener = () => void;

let seq = 0;
let toasts: readonly Toast[] = [];
const listeners = new Set<Listener>();
const timers = new Map<number, number>();

const DEFAULT_TIMEOUT_MS: Readonly<Record<ToastKind, number>> = { ok: 4200, info: 5200, error: 7000 };

export function getToasts(): readonly Toast[] {
  return toasts;
}

export function subscribeToasts(listener: Listener): () => void {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

function notify(): void {
  for (const l of listeners) l();
}

export function toast(kind: ToastKind, title: string, spec: ToastSpec = {}): number {
  seq += 1;
  const id = seq;
  const entry: Toast = { id, kind, title, detail: spec.detail, actions: spec.actions ?? [] };
  toasts = [...toasts, entry];
  notify();

  const timeout = spec.timeoutMs ?? DEFAULT_TIMEOUT_MS[kind];
  if (timeout > 0) {
    timers.set(id, setTimeout(() => dismissToast(id), timeout));
  }
  return id;
}

export function dismissToast(id: number): void {
  const timer = timers.get(id);
  if (timer !== undefined) {
    clearTimeout(timer);
    timers.delete(id);
  }
  const next = toasts.filter((t) => t.id !== id);
  if (next.length !== toasts.length) {
    toasts = next;
    notify();
  }
}

/** Convenience wrappers used by the action helper and the demo islands. */
export const toastOk = (title: string, spec?: ToastSpec): number => toast('ok', title, spec);
export const toastError = (title: string, spec?: ToastSpec): number => toast('error', title, spec);
export const toastInfo = (title: string, spec?: ToastSpec): number => toast('info', title, spec);
