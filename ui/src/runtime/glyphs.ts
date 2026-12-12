/** Authored glyph markup for the few marks JS paints (close, more,
 * chevron-down) — one consistent 1.5 stroke on a 24 grid, the same shapes
 * the server embeds. The world otherwise communicates in type; these exist
 * only where a text label cannot fit.
 */

export const GLYPHS: Readonly<Record<string, string>> = {
  close: '<path d="M6 6l12 12"/><path d="M18 6L6 18"/>',
  more: '<circle cx="5" cy="12" r="1.4" fill="currentColor" stroke="none"/><circle cx="12" cy="12" r="1.4" fill="currentColor" stroke="none"/><circle cx="19" cy="12" r="1.4" fill="currentColor" stroke="none"/>',
  'chevron-down': '<path d="m5 9 7 7 7-7"/>',
};

const SVG_ATTRS =
  'viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="square" aria-hidden="true"';

/** Creates an inline svg element for the named glyph (namespace-correct). */
export function glyphElement(name: string, className = 'glyph'): SVGSVGElement {
  const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
  svg.setAttribute('viewBox', '0 0 24 24');
  svg.setAttribute('fill', 'none');
  svg.setAttribute('stroke', 'currentColor');
  svg.setAttribute('stroke-width', '1.5');
  svg.setAttribute('stroke-linecap', 'square');
  svg.setAttribute('aria-hidden', 'true');
  svg.setAttribute('focusable', 'false');
  svg.classList.value = className;
  svg.innerHTML = GLYPHS[name] ?? '';
  return svg;
}

export { SVG_ATTRS };
