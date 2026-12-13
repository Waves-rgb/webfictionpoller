/** Page bundle: the production runtime plus the page islands — the Inbox
 * roll and the styleguide demos. Loaded by pages that mount islands beyond
 * the toast region.
 */

import { boot } from './runtime/boot';
import { discoverIsland } from './islands/discover';
import { inboxIsland } from './islands/inbox';
import { styleguideIsland } from './islands/styleguide';
import { syncIsland } from './islands/sync';
import { toastRegionIsland } from './islands/toast-region';

boot({
  islands: [
    ['toasts', toastRegionIsland],
    ['inbox', inboxIsland],
    ['discover', discoverIsland],
    ['sync', syncIsland],
    ['styleguide', styleguideIsland],
  ],
});
