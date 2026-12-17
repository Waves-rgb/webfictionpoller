/** Per-browser reader preferences: typed JSON in `localStorage`, applied to
 * the reading shells as data attributes the stylesheet resolves (strict CSP
 * — never styles). The text reader's typographic knobs and the comic
 * reader's mode and zoom share this one mechanism.
 */

/** Typed JSON round trip that survives private browsing and broken values. */
export function loadJson<T>(key: string, fallback: T): T {
  try {
    const raw = localStorage.getItem(key);
    if (raw === null) return fallback;
    return { ...fallback, ...(JSON.parse(raw) as Partial<T>) };
  } catch {
    return fallback;
  }
}

export function storeJson(key: string, value: unknown): void {
  try {
    localStorage.setItem(key, JSON.stringify(value));
  } catch {
    // private browsing — the choice holds for the session only
  }
}

export interface SegmentedChoice {
  /** The `data-setting` name the buttons carry; applied as `data-{name}`. */
  readonly name: string;
  /** The value when nothing is stored. */
  readonly fallback: string;
}

/** A group of segmented choices (`button.segbtn[data-setting][data-value]`)
 * persisted under one storage key. */
export interface Segmented {
  /** The current values, name by name. */
  readonly current: Record<string, string>;
  /** Stamps the values onto the reader root and the buttons. */
  apply(): void;
  /** Wires the buttons; `onTypeChange` runs for choices that move the text
   * (the reading column re-finds the saved place after those). */
  wire(onTypeChange?: (name: string) => void): () => void;
}

export function segmented(storageKey: string, choices: readonly SegmentedChoice[]): Segmented {
  const defaults: Record<string, string> = {};
  for (const choice of choices) defaults[choice.name] = choice.fallback;

  const current = loadJson<Record<string, string>>(storageKey, defaults);
  // Unknown stored names (a knob retired since) drop out.
  for (const name of Object.keys(current)) {
    if (!(name in defaults)) delete current[name];
  }
  for (const choice of choices) {
    if (typeof current[choice.name] !== 'string' || current[choice.name] === '') {
      current[choice.name] = choice.fallback;
    }
  }

  const apply = (): void => {
    const scope = document.querySelector<HTMLElement>('.reader-root');
    if (scope === null) return;
    for (const choice of choices) {
      scope.setAttribute(`data-${choice.name}`, current[choice.name] ?? choice.fallback);
    }
    for (const button of document.querySelectorAll<HTMLButtonElement>('.segbtn[data-setting]')) {
      const name = button.getAttribute('data-setting');
      const value = button.getAttribute('data-value');
      if (name === null || value === null) continue;
      button.setAttribute('aria-pressed', current[name] === value ? 'true' : 'false');
    }
  };

  const wire = (onTypeChange?: (name: string) => void): (() => void) => {
    const onClick = (event: Event): void => {
      const button = (event.target as Element | null)?.closest<HTMLButtonElement>(
        '.segbtn[data-setting]',
      );
      if (button === null || button === undefined) return;
      const name = button.getAttribute('data-setting');
      const value = button.getAttribute('data-value');
      if (name === null || value === null || current[name] === value) return;
      current[name] = value;
      storeJson(storageKey, current);
      apply();
      onTypeChange?.(name);
    };
    document.addEventListener('click', onClick);
    return () => document.removeEventListener('click', onClick);
  };

  return { current, apply, wire };
}
