/** Page bundle: the production runtime plus the page islands — the Inbox
 * roll, the Library shelf, the Work page, the two readers and the
 * styleguide demos. Loaded by pages that mount islands beyond the toast
 * region.
 */

import { boot } from './runtime/boot';
import { comicIsland } from './islands/comic';
import { inboxIsland } from './islands/inbox';
import { libraryIsland } from './islands/library';
import { readerIsland } from './islands/reader';
import { workIsland } from './islands/work';
import { styleguideIsland } from './islands/styleguide';
import { toastRegionIsland } from './islands/toast-region';

boot({
  islands: [
    ['toasts', toastRegionIsland],
    ['inbox', inboxIsland],
    ['library', libraryIsland],
    ['work', workIsland],
    ['reader', readerIsland],
    ['comic', comicIsland],
    ['styleguide', styleguideIsland],
  ],
});
