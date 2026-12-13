/** Theme switching without a reload: toggles `<html data-theme>` and writes
 * the `wf_theme` cookie the server reads on the next render. `auto` clears
 * the attribute so the `prefers-color-scheme` CSS fallback decides (night on
 * dark systems, day on light ones).
 */

export type ThemeName = 'night' | 'day';
export type ThemeChoice = ThemeName | 'auto';

export const THEMES: readonly ThemeName[] = ['night', 'day'];

const COOKIE = 'wf_theme';
const ONE_YEAR = 60 * 60 * 24 * 365;
const CHROME_NIGHT = '#201e1a';
const CHROME_DAY = '#e7e2d4';

function syncThemeColor(choice: ThemeChoice): void {
  const meta = document.querySelector<HTMLMetaElement>('meta[name="theme-color"]');
  if (meta === null) return;
  const light =
    choice === 'day' ||
    (choice === 'auto' && window.matchMedia?.('(prefers-color-scheme: light)').matches === true);
  meta.setAttribute('content', light ? CHROME_DAY : CHROME_NIGHT);
}

export function currentThemeChoice(): ThemeChoice {
  const attr = document.documentElement.getAttribute('data-theme');
  if (attr === null) return 'auto';
  return isThemeName(attr) ? attr : 'auto';
}

export function setTheme(choice: ThemeChoice, persist = true): void {
  const root = document.documentElement;
  if (choice === 'auto') {
    root.removeAttribute('data-theme');
  } else {
    root.setAttribute('data-theme', choice);
  }
  syncThemeColor(choice);
  if (persist) {
    // SameSite=Lax + secure-context localhost previews; the server mirrors
    // this into the layout on the next full render.
    document.cookie = `${COOKIE}=${choice}; Path=/; Max-Age=${ONE_YEAR}; SameSite=Lax`;
  }
  for (const el of document.querySelectorAll<HTMLElement>('[data-theme-choice]')) {
    el.setAttribute('aria-pressed', el.getAttribute('data-theme-choice') === choice ? 'true' : 'false');
  }
}

/** Click-delegated wiring for `[data-theme-choice="night|day|auto"]`. */
export function initThemeSwitcher(): void {
  syncThemeColor(currentThemeChoice());
  window.matchMedia?.('(prefers-color-scheme: light)').addEventListener?.('change', () => {
    if (currentThemeChoice() === 'auto') syncThemeColor('auto');
  });
  document.addEventListener('click', (e) => {
    const target = (e.target as Element | null)?.closest<HTMLElement>('[data-theme-choice]');
    if (target === null || target === undefined) return;
    const choice = target.getAttribute('data-theme-choice');
    if (choice === null) return;
    setTheme(isThemeName(choice) ? choice : 'auto');
  });
}

function isThemeName(value: string): value is ThemeName {
  return THEMES.includes(value as ThemeName);
}
