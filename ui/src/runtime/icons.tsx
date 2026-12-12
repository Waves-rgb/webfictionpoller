/** Preact icon component for islands (lucide paths, see icon-paths.ts). */

import { ICON_PATHS } from './icon-paths';

export interface IconProps {
  name: string;
  class?: string;
  /** Spin (for loaders). */
  spin?: boolean;
}

export function Icon(props: IconProps) {
  const inner = ICON_PATHS[props.name] ?? '';
  const cls = `ic${props.class !== undefined ? ` ${props.class}` : ''}${props.spin === true ? ' animate-spin' : ''}`;
  return (
    <svg
      class={cls}
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      stroke-width="2"
      stroke-linecap="round"
      stroke-linejoin="round"
      aria-hidden="true"
      dangerouslySetInnerHTML={{ __html: inner }}
    />
  );
}
