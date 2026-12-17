/** Island runtime.
 *
 * The server marks islands with a JSON data slot:
 *
 * ```html
 * <script type="application/json" data-island="demo-counter">{"start":3}</script>
 * <div data-island-target="demo-counter"></div>
 * ```
 *
 * The slot is inert (CSP-neutral); the runtime parses it and hands the data
 * plus the following target element to the component registered under the
 * same island name. A factory may return a cleanup function.
 */

export type IslandCleanup = () => void;
export type IslandFactory = (root: HTMLElement, data: unknown) => void | IslandCleanup;

const registry = new Map<string, IslandFactory>();

export function island(name: string, factory: IslandFactory): void {
  if (registry.has(name)) {
    console.warn(`island "${name}" registered twice`);
    return;
  }
  registry.set(name, factory);
}

export function registeredIslands(): readonly string[] {
  return [...registry.keys()];
}

interface Mounted {
  readonly cleanup: IslandCleanup | null;
}

const mounted: Mounted[] = [];

/** Mounts every slot whose island name is in `only` (default: everything in
 * the registry). Multiple bundles on one page (app + demo) each mount their
 * own names without cross-talk. */
export function mountIslands(scope: ParentNode = document, only?: ReadonlySet<string>): void {
  const slots = scope.querySelectorAll<HTMLScriptElement>('script[type="application/json"][data-island]');
  for (const slot of slots) {
    const name = slot.getAttribute('data-island');
    if (name === null) {
      console.warn('island slot without a data-island name');
      continue;
    }
    if (only !== undefined && !only.has(name)) continue;
    const factory = registry.get(name);
    if (factory === undefined) {
      console.warn(`no island registered for "${name}"`);
      continue;
    }
    const target = findTarget(slot, name);
    if (target === null) {
      console.warn(`island "${name}" has no [data-island-target] sibling`);
      continue;
    }
    let data: unknown = {};
    const raw = (slot.textContent ?? '').trim();
    if (raw.length > 0) {
      try {
        data = JSON.parse(raw) as unknown;
      } catch (cause) {
        console.warn(`island "${name}" data is not valid JSON`, cause);
      }
    }
    const cleanup = factory(target, data);
    mounted.push({ cleanup: typeof cleanup === 'function' ? cleanup : null });
  }
}

function findTarget(slot: Element, name: string): HTMLElement | null {
  const next = slot.nextElementSibling;
  if (next instanceof HTMLElement && next.getAttribute('data-island-target') === name) return next;
  return slot.parentElement?.querySelector<HTMLElement>(`:scope > [data-island-target="${CSS.escape(name)}"]`) ?? null;
}

export function unmountIslands(): void {
  for (const m of mounted) m.cleanup?.();
  mounted.length = 0;
}
