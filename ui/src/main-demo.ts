/** Page bundle: the production runtime plus the page islands — the Inbox
 * roll, the Library shelf, the Work page, the two readers, Discover, Sync
 * and the styleguide demos. Loaded by pages that mount islands beyond the
 * toast region.
 */

import { boot } from './runtime/boot';
import { comicIsland } from './islands/comic';
import { discoverIsland } from './islands/discover';
import { inboxIsland } from './islands/inbox';
import { libraryIsland } from './islands/library';
import { readerIsland } from './islands/reader';
import { styleguideIsland } from './islands/styleguide';
import { syncIsland } from './islands/sync';
import { toastRegionIsland } from './islands/toast-region';
import { workIsland } from './islands/work';

boot({
  islands: [
    ['toasts', toastRegionIsland],
    ['inbox', inboxIsland],
    ['library', libraryIsland],
    ['work', workIsland],
    ['reader', readerIsland],
    ['comic', comicIsland],
    ['discover', discoverIsland],
    ['sync', syncIsland],
    ['styleguide', styleguideIsland],
  ],
});
