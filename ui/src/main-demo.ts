/** Page bundle: the production runtime plus the page islands — the Inbox
 * roll, the Library shelf, the Work page and the styleguide demos. Loaded
 * by pages that mount islands beyond the toast region.
 */

import { boot } from './runtime/boot';
import { inboxIsland } from './islands/inbox';
import { libraryIsland } from './islands/library';
import { workIsland } from './islands/work';
import { styleguideIsland } from './islands/styleguide';
import { toastRegionIsland } from './islands/toast-region';

boot({
  islands: [
    ['toasts', toastRegionIsland],
    ['inbox', inboxIsland],
    ['library', libraryIsland],
    ['work', workIsland],
    ['styleguide', styleguideIsland],
  ],
});
