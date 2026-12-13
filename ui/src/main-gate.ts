/** Gate bundle: the runtime plus the gate island. Loaded by `/login` and
 * `/setup` only; there is no session yet, so no CSRF and no toasts. */

import { boot } from './runtime/boot';
import { gateIsland } from './islands/gate';

boot({
  islands: [['gate', gateIsland]],
});
