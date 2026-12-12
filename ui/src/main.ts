/** App entry (production). Ships on every page as a classic deferred script;
 * contains the framework-free runtime and the toast-region island. No inline
 * script anywhere — CSP-clean.
 */

import { boot } from './runtime/boot';

boot();
