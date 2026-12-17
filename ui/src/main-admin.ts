/** Admin bundle: the runtime plus the admin section islands. Loaded by
 * `/admin` and its section pages; every mutation goes through the CSRF
 * double-submit the runtime already carries, and toasts carry the result. */

import { boot } from './runtime/boot';
import { toastRegionIsland } from './islands/toast-region';
import { adminAccountsIsland } from './islands/admin';
import { adminEnginesIsland } from './islands/admin';
import { adminInterchangeIsland } from './islands/admin';
import { adminJobsIsland } from './islands/admin';
import { adminProvidersIsland } from './islands/admin';
import { adminSettingsIsland } from './islands/admin';
import { adminStorageIsland } from './islands/admin';

boot({
  islands: [
    ['toasts', toastRegionIsland],
    ['admin-engines', adminEnginesIsland],
    ['admin-jobs', adminJobsIsland],
    ['admin-storage', adminStorageIsland],
    ['admin-settings', adminSettingsIsland],
    ['admin-accounts', adminAccountsIsland],
    ['admin-providers', adminProvidersIsland],
    ['admin-interchange', adminInterchangeIsland],
  ],
});
