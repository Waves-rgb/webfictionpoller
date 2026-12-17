/** Dotted fact lines. Every separator sits inside the fact it follows, so a
 * wrapped line never opens with a dot (DESIGN.md). This retires the dots a
 * wrap leaves at the END of a line — on every page, after every island
 * render, on resize and once the fonts are in. A retired dot keeps its
 * place (`visibility`), so hiding it cannot move the break it was hiding
 * for. Without a script the dot stays at the line's end, as before.
 */

/** A line of facts: the walk for "what follows this dot" stops here. */
const LINE = '.fact, p, .masthead__meta, .resume-band, .chap-count, li, td, .syn-lead';

/** The element that follows a separator on its line, or null when the dot
 * closes the line (or the fact). */
function after(sep: HTMLElement): HTMLElement | null {
  let node: Element = sep;
  for (;;) {
    const next: Element | null = node.nextElementSibling;
    if (next !== null) return next instanceof HTMLElement ? next : null;
    const parent: Element | null = node.parentElement;
    if (parent === null || parent.matches(LINE)) return null;
    node = parent;
  }
}

function retireLineEndDots(): void {
  const seps = [...document.querySelectorAll<HTMLElement>('.fact__sep')];
  if (seps.length === 0) return;
  for (const sep of seps) sep.removeAttribute('data-line-end');
  // One layout for every measurement: all dots are shown again first.
  for (const sep of seps) {
    const dot = sep.getBoundingClientRect();
    if (dot.width === 0) continue; // not laid out (a closed dialog)
    const next = after(sep);
    if (next === null) continue;
    if (next.getBoundingClientRect().top >= dot.bottom - 2) sep.setAttribute('data-line-end', '');
  }
}

export function initDots(): void {
  let frame = 0;
  const schedule = (): void => {
    if (frame !== 0) return;
    frame = requestAnimationFrame((): void => {
      frame = 0;
      retireLineEndDots();
    });
  };
  // Islands render by adding and replacing nodes; a dialog or menu opens by
  // its `open` attribute. (Class and style changes would run this on every
  // scroll frame of the reader, and they do not move a line.)
  const observer = new MutationObserver(schedule);
  // The document element, not the body: boot may run before there is one.
  observer.observe(document.documentElement, {
    childList: true,
    subtree: true,
    attributes: true,
    attributeFilter: ['open'],
  });
  window.addEventListener('resize', schedule);
  void document.fonts?.ready.then(schedule);
  schedule();
}
