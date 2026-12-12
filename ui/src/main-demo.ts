/** Page bundle: the production runtime plus the page islands — the Inbox
 * roll, the two readers and the styleguide demos. Loaded by pages that
 * mount islands beyond the toast region.
 */

import { boot } from './runtime/boot';
import { comicIsland } from './islands/comic';
import { inboxIsland } from './islands/inbox';
import { readerIsland } from './islands/reader';
import { styleguideIsland } from './islands/styleguide';
import { toastRegionIsland } from './islands/toast-region';

boot({
  islands: [
    ['toasts', toastRegionIsland],
    ['inbox', inboxIsland],
    ['reader', readerIsland],
    ['comic', comicIsland],
    ['styleguide', styleguideIsland],
  ],
});
