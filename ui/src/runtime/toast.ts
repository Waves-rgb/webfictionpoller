/** The toast store (framework-agnostic).
 *
 * The server renders an empty `.toast-region` with `aria-live="polite"`;
 * the toast-region island subscribes here and paints whatever is on show.
 *
 * The region holds a few toasts on a desktop and exactly one on a phone,
 * where a stack of slips covered the rows being triaged. What does not fit
 * waits its turn. Toasts of one kind fold into one tally: three marks read
 * become "Marked 3 chapters read" with a single Undo that undoes the lot.
 * An error never waits behind a success; it takes the place of the oldest
 * success on show.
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

/** Lets toasts of one kind share a slip. */
export interface Coalesce {
  /** Toasts with the same key and kind fold into one. */
  readonly key: string;
  /** How many things this toast stands for. They add up when toasts fold;
   * a bulk action counts as many as it changed. */
  readonly count?: number;
  /** The title for `n` things, once two toasts have folded. Without it the
   * newest toast's title stands. */
  readonly tally?: (n: number) => string;
}

export interface ToastSpec {
  readonly detail?: string;
  /** 0 means "sticky until dismissed". */
  readonly timeoutMs?: number;
  readonly actions?: readonly ToastAction[];
  readonly coalesce?: Coalesce;
}

type Listener = () => void;

/** A toast and what the region needs to schedule it. */
interface Entry {
  readonly toast: Toast;
  readonly timeoutMs: number;
  readonly coalesce?: Coalesce;
  /** Every action's run, in arrival order: a folded Undo undoes the lot. */
  readonly runs: readonly (() => void)[];
  /** What the tally has added up to. */
  readonly tallyCount: number;
}

const DEFAULT_TIMEOUT_MS: Readonly<Record<ToastKind, number>> = { ok: 4200, info: 5200, error: 7000 };

/** The layout's phone breakpoint: one column, the rail at the foot. */
const PHONE_REGION = '(width < 64rem)';
/** How many toasts may wait behind those on show; older ones are dropped. */
const MAX_WAITING = 3;

let seq = 0;
/** On show, oldest first. */
let onShow: Entry[] = [];
/** Waiting for a place, next to show first. */
let waiting: Entry[] = [];
const listeners = new Set<Listener>();
const timers = new Map<number, number>();

const region = window.matchMedia(PHONE_REGION);

/** How many toasts the region shows at once. */
function capacity(): number {
  return region.matches ? 1 : 3;
}

export function getToasts(): readonly Toast[] {
  return onShow.map((entry) => entry.toast);
}

export function getToast(id: number): Toast | undefined {
  return [...onShow, ...waiting].find((entry) => entry.toast.id === id)?.toast;
}

export function subscribeToasts(listener: Listener): () => void {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

function notify(): void {
  for (const listener of listeners) listener();
}

function stop(entry: Entry): void {
  const timer = timers.get(entry.toast.id);
  if (timer !== undefined) {
    clearTimeout(timer);
    timers.delete(entry.toast.id);
  }
}

/** Starts a toast's time. */
function arm(entry: Entry): void {
  if (entry.timeoutMs > 0) {
    timers.set(
      entry.toast.id,
      setTimeout(() => dismissToast(entry.toast.id), entry.timeoutMs),
    );
  }
}

function show(entry: Entry): void {
  onShow.push(entry);
  arm(entry);
}

/** Moves waiting toasts into the places the region has room for. */
function fill(): void {
  while (onShow.length < capacity() && waiting.length > 0) {
    const next = waiting.shift();
    if (next !== undefined) show(next);
  }
}

/** The toast `entry` could fold into, and where it is. */
function foldTarget(entry: Entry): { target: Entry; at: number; shown: boolean } | null {
  const key = entry.coalesce?.key;
  if (key === undefined) return null;
  const sameKind = (other: Entry): boolean =>
    other.coalesce?.key === key && other.toast.kind === entry.toast.kind;
  const shownAt = onShow.findIndex(sameKind);
  if (shownAt >= 0) {
    const target = onShow[shownAt];
    if (target !== undefined) return { target, at: shownAt, shown: true };
  }
  const waitingAt = waiting.findIndex(sameKind);
  if (waitingAt >= 0) {
    const target = waiting[waitingAt];
    if (target !== undefined) return { target, at: waitingAt, shown: false };
  }
  return null;
}

/** Folds `incoming` into a toast already on show or in line: one slip, one
 * tally, one Undo for everything it stands for. */
function foldInto(fold: { target: Entry; at: number; shown: boolean }, incoming: Entry): Entry {
  const target = fold.target;
  const runs = [...target.runs, ...incoming.runs];
  const tallyCount = target.tallyCount + incoming.tallyCount;
  const label = target.toast.actions[0]?.label ?? incoming.toast.actions[0]?.label ?? 'Undo';
  const folded: Entry = {
    timeoutMs: Math.max(target.timeoutMs, incoming.timeoutMs),
    coalesce: target.coalesce,
    runs,
    tallyCount,
    toast: {
      id: target.toast.id,
      kind: target.toast.kind,
      title: target.coalesce?.tally?.(tallyCount) ?? incoming.toast.title,
      detail: incoming.toast.detail ?? target.toast.detail,
      actions: runs.length > 0 ? [{ label, run: () => runs.forEach((run) => run()) }] : [],
    },
  };
  if (fold.shown) {
    // The tally just moved, so the slip's time starts again; it keeps its
    // place in the line.
    stop(target);
    onShow[fold.at] = folded;
    arm(folded);
  } else {
    waiting[fold.at] = folded;
  }
  return folded;
}

/** Puts a toast on show, or in line, or in the place of a success. */
function admit(entry: Entry): void {
  if (onShow.length < capacity()) {
    show(entry);
    return;
  }
  if (entry.toast.kind === 'error') {
    const success = onShow.findIndex((shown) => shown.toast.kind !== 'error');
    if (success >= 0) {
      const dropped = onShow.splice(success, 1)[0];
      if (dropped !== undefined) stop(dropped);
      show(entry);
      return;
    }
  }
  waiting.push(entry);
  while (waiting.length > MAX_WAITING) waiting.shift();
}

export function toast(kind: ToastKind, title: string, spec: ToastSpec = {}): number {
  seq += 1;
  const entry: Entry = {
    toast: { id: seq, kind, title, detail: spec.detail, actions: spec.actions ?? [] },
    timeoutMs: spec.timeoutMs ?? DEFAULT_TIMEOUT_MS[kind],
    coalesce: spec.coalesce,
    runs: (spec.actions ?? []).map((action) => action.run),
    tallyCount: spec.coalesce?.count ?? 1,
  };
  const fold = foldTarget(entry);
  if (fold === null) {
    admit(entry);
  } else {
    foldInto(fold, entry);
  }
  notify();
  return fold === null ? entry.toast.id : fold.target.toast.id;
}

export function dismissToast(id: number): void {
  const shownAt = onShow.findIndex((entry) => entry.toast.id === id);
  if (shownAt >= 0) {
    const gone = onShow.splice(shownAt, 1)[0];
    if (gone !== undefined) stop(gone);
    fill();
    notify();
    return;
  }
  const waitingAt = waiting.findIndex((entry) => entry.toast.id === id);
  if (waitingAt >= 0) {
    waiting.splice(waitingAt, 1);
    notify();
  }
}

// The region grew narrower or wider (a window resized across the
// breakpoint, a phone turned): what is on show is fitted to it again.
region.addEventListener('change', () => {
  while (onShow.length > capacity()) {
    const last = onShow.pop();
    if (last !== undefined) {
      stop(last);
      waiting.unshift(last);
    }
  }
  while (waiting.length > MAX_WAITING) waiting.pop();
  fill();
  notify();
});

/** Convenience wrappers used by the action helper and the demo islands. */
export const toastOk = (title: string, spec?: ToastSpec): number => toast('ok', title, spec);
export const toastError = (title: string, spec?: ToastSpec): number => toast('error', title, spec);
export const toastInfo = (title: string, spec?: ToastSpec): number => toast('info', title, spec);
