/** Styleguide entry: production runtime plus the Preact demo islands
 * (optimistic actions, SSE stream). Loaded by the styleguide page only.
 */

import { boot } from './runtime/boot';
import { demoActionsIsland } from './islands/demo-actions';
import { demoSseIsland } from './islands/demo-sse';
import { toastRegionIsland } from './islands/toast-region';

boot({
  islands: [
    ['toasts', toastRegionIsland],
    ['demo-actions', demoActionsIsland],
    ['demo-sse', demoSseIsland],
  ],
});
