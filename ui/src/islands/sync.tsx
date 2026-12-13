/** The Sync island: it owns the page's body after mount — the developer
 * app's three fields (a secret written blind, said only as set), the
 * accounts with their real status, and the two actions. Saves are
 * optimistic with pending, confirmed and failed states; changing the
 * developer app asks first when accounts are connected, because the change
 * forgets them; disconnect destroys the stored token, so it asks and offers
 * no undo. The server rendered everything here once; the island re-renders
 * the same markup from its model.
 */

import { render } from 'preact';
import { signal } from '@preact/signals';
import { get, post } from '../runtime/api';
import { run } from '../runtime/action';
import { toast, toastError } from '../runtime/toast';
import type { IslandFactory } from '../runtime/mount';

interface LockedData {
  clientId: boolean;
  clientSecret: boolean;
  sessionCookie: boolean;
}

interface AppData {
  clientId: string | null;
  clientSecretSet: boolean;
  sessionCookieSet: boolean;
  redirectUri: string | null;
  ready: boolean;
  missing: string[];
  locked: LockedData;
}

interface AccountData {
  id: number;
  label: string;
  mode: string;
  status: string;
  lastSync: string | null;
  lastError: string | null;
  links: number;
}

interface FactsData {
  direction: string;
  writeBack: boolean;
  interval: string;
}

interface EndpointsData {
  settings: string;
  connect: string;
  base: string;
}

interface SyncData {
  preview: boolean;
  app: AppData;
  accounts: AccountData[];
  facts: FactsData;
  outcome: 'connected' | 'refused' | null;
  endpoints: EndpointsData;
}

/** The server's answer to a saved field: the view as it now stands. */
interface SavedApp {
  client_id: string | null;
  client_secret: boolean;
  session_cookie: boolean;
  redirect_uri: string | null;
  ready: boolean;
  locked: { client_id: boolean; client_secret: boolean; session_cookie: boolean };
}

const model = signal<SyncData | null>(null);
/** The field with a save in flight (`client_id`, `client_secret`, …). */
const saving = signal<string | null>(null);
const fieldErrors = signal<Record<string, string>>({});
/** Account id → whether a sync-now round is on (label swap, no spinners). */
const syncingIds = signal<ReadonlySet<number>>(new Set());
const disconnectingId = signal<number | null>(null);
/** The app-change confirmation: which field wants to change, and how many
 * connected accounts it would forget. */
const appDialog = signal<{ field: string; count: number } | null>(null);

const POLL_MS = 1200;

function statusWord(status: string): string {
  if (status === 'pending') return 'pending — its first sync is queued';
  return status;
}

/** Exactly what is missing before a browser can be sent to atsu.moe — the
 * same words the server says, from the same two facts. */
function missingWords(app: AppData): string[] {
  const missing: string[] = [];
  if (app.clientId === null) missing.push('No developer app yet: the client id is missing.');
  if (app.redirectUri === null) {
    missing.push(
      'server.public_url is not set, so the round trip has no way back — an operator has to set it.',
    );
  }
  return missing;
}

function connectedCount(data: SyncData): number {
  return data.accounts.filter((account) => account.status === 'connected').length;
}

// ---------------------------------------------------------------- saves --

/** What the page says under a field about its state: "The client secret
 * is not set." */
function hintFor(app: AppData, field: string, label: string): string {
  const isSet =
    field === 'client_id'
      ? app.clientId !== null
      : field === 'client_secret'
        ? app.clientSecretSet
        : app.sessionCookieSet;
  return `The ${label} is ${isSet ? 'set' : 'not set'}.`;
}

/** Applies the server's view of the app after a save. The words for what
 * is missing are computed from the fields, so a save cannot leave the
 * notice stale. */
function applySavedApp(app: SavedApp): void {
  const current = model.value;
  if (current === null) return;
  model.value = {
    ...current,
    app: {
      clientId: app.client_id,
      clientSecretSet: app.client_secret,
      sessionCookieSet: app.session_cookie,
      redirectUri: app.redirect_uri,
      ready: app.ready,
      missing: missingWords({
        clientId: app.client_id,
        redirectUri: app.redirect_uri,
      } as AppData),
      locked: {
        clientId: app.locked.client_id,
        clientSecret: app.locked.client_secret,
        sessionCookie: app.locked.session_cookie,
      },
    },
  };
}

async function saveField(field: string, value: string): Promise<void> {
  const data = model.value;
  if (data === null || saving.value !== null) return;
  saving.value = field;
  fieldErrors.value = { ...fieldErrors.value, [field]: '' };
  const result = await run<{ ok: boolean; forgotten: number; app: SavedApp }>({
    attempt: async () => {
      const answer = await post<{ ok: boolean; forgotten: number; app: SavedApp }>(
        data.endpoints.settings,
        { field, value },
      );
      if (answer.data === null) throw new Error('the server kept silence');
      return answer.data;
    },
    okToast: false,
    errToast: false,
    confirmed: (body) => {
      saving.value = null;
      applySavedApp(body.app);
      const forgotten = body.forgotten;
      toast('ok', 'Saved', {
        detail:
          forgotten > 0
            ? `The change forgot ${forgotten} connected account${forgotten === 1 ? '' : 's'} — their tokens were issued to the previous app.`
            : undefined,
        timeoutMs: 6000,
      });
    },
    rollback: () => {
      saving.value = null;
      toastError('The change was not saved', {
        detail: 'The value on the server still stands; try again.',
      });
    },
    failed: (err) => {
      const message = err instanceof Error ? err.message : 'the server refused the change';
      fieldErrors.value = { ...fieldErrors.value, [field]: message };
    },
  });
  void result;
}

function onFieldSubmit(event: Event): void {
  event.preventDefault();
  const form = event.target as HTMLFormElement;
  const field = form.getAttribute('data-syn-field');
  if (field === null) return;
  const input = form.querySelector<HTMLInputElement>('input[name="value"]');
  const value = input?.value ?? '';
  const data = model.value;
  if (data === null) return;
  // Changing the developer app forgets every connected atsu.moe account:
  // their tokens were issued to the previous app. Say so before confirming.
  const changesApp = field === 'client_id' || field === 'client_secret';
  const count = connectedCount(data);
  if (changesApp && count > 0) {
    appDialog.value = { field, count };
    return;
  }
  void saveField(field, value);
}

function onClear(field: string): void {
  void saveField(field, '');
}

function onCopy(id: string): void {
  const input = document.getElementById(id) as HTMLInputElement | null;
  if (input === null) return;
  void navigator.clipboard
    .writeText(input.value)
    .then(() => toast('ok', 'Copied', { timeoutMs: 3000 }))
    .catch(() => toastError('Could not copy', { detail: 'Select the address and copy it by hand.' }));
}

// -------------------------------------------------------------- accounts --

function setSyncing(id: number, on: boolean): void {
  const next = new Set(syncingIds.value);
  if (on) next.add(id);
  else next.delete(id);
  syncingIds.value = next;
}

function patchAccount(id: number, patch: Partial<AccountData>): void {
  const current = model.value;
  if (current === null) return;
  model.value = {
    ...current,
    accounts: current.accounts.map((account) => (account.id === id ? { ...account, ...patch } : account)),
  };
}

async function sleep(ms: number): Promise<void> {
  await new Promise((resolve) => setTimeout(resolve, ms));
}

async function followSyncJob(id: number, jobId: number): Promise<void> {
  for (;;) {
    await sleep(POLL_MS);
    let state = '';
    let finished = false;
    let lastError: string | null = null;
    try {
      const result = await get<{ job: { state: string; last_error: string | null }; finished: boolean }>(
        `/api/v2/jobs/${jobId}`,
      );
      if (result.data === null) throw new Error('gone');
      state = result.data.job.state;
      lastError = result.data.job.last_error;
      finished = result.data.finished;
    } catch {
      setSyncing(id, false);
      toastError('The sync could not be followed', {
        detail: 'The scheduled sync will still run at its interval.',
      });
      return;
    }
    if (!finished) continue;
    setSyncing(id, false);
    if (state === 'dead') {
      patchAccount(id, { status: 'error', lastError: lastError ?? 'the sync failed' });
      toastError('The sync failed', { detail: lastError ?? 'The job gave up; see the log.' });
    } else {
      patchAccount(id, { status: 'connected', lastError: null, lastSync: 'just now' });
      toast('ok', 'atsu.moe synchronised', { timeoutMs: 4000, coalesce: { key: 'synced' } });
    }
    return;
  }
}

async function syncNow(id: number): Promise<void> {
  const data = model.value;
  if (data === null || syncingIds.value.has(id)) return;
  setSyncing(id, true);
  const result = await run<{ ok: boolean; job_id: number }>({
    attempt: async () => {
      const answer = await post<{ ok: boolean; job_id: number }>(
        `${data.endpoints.base}/${id}/sync`,
        {},
      );
      if (answer.data === null) throw new Error('the server kept silence');
      return answer.data;
    },
    okToast: false,
    errToast: false,
    confirmed: (body) => {
      void followSyncJob(id, body.job_id);
    },
    rollback: () => {
      setSyncing(id, false);
      toastError('The sync could not be queued', {
        detail: 'Nothing ran; the account is as it was.',
      });
    },
  });
  void result;
}

async function disconnect(id: number): Promise<void> {
  const data = model.value;
  if (data === null || disconnectingId.value !== null) return;
  disconnectingId.value = id;
  const result = await run<{ ok: boolean; removed: boolean }>({
    attempt: async () => {
      const answer = await post<{ ok: boolean; removed: boolean }>(
        `${data.endpoints.base}/${id}/disconnect`,
        {},
      );
      if (answer.data === null) throw new Error('the server kept silence');
      return answer.data;
    },
    okToast: false,
    errToast: false,
    confirmed: () => {
      const current = model.value;
      if (current !== null) {
        model.value = { ...current, accounts: current.accounts.filter((account) => account.id !== id) };
      }
      disconnectingId.value = null;
      toast('ok', 'atsu.moe is forgotten on this server', {
        detail: 'Nothing changed at atsu.moe.',
        timeoutMs: 6000,
      });
    },
    rollback: () => {
      disconnectingId.value = null;
      toastError('The account is still connected', {
        detail: 'The server refused the disconnect; try again.',
      });
    },
  });
  void result;
}

// ------------------------------------------------------------------ view --

/** A field's label; the session cookie's carries the mark of the
 * unofficial path, the one the official API does not offer. */
function FieldLabel({ label, unofficial }: { label: string; unofficial: boolean }): preact.VNode {
  return (
    <span class="syn-field__label">
      {label}
      {unofficial && <span class="syn-field__tag">unofficial</span>}
    </span>
  );
}

function AppField({ field, label, blind }: { field: string; label: string; blind: boolean }): preact.VNode | null {
  const data = model.value;
  if (data === null) return null;
  const { app } = data;
  const busy = saving.value === field;
  // Said before the branches below narrow the field.
  const unofficial = field === 'session_cookie';
  const error = fieldErrors.value[field];
  if (field === 'client_id') {
    if (app.locked.clientId) {
      return (
        <>
          <div class="syn-field syn-field--locked">
            <FieldLabel label={label} unofficial={unofficial} />
            <span class="syn-field__control">
              <span class="syn-fact-value">{app.clientId ?? 'not set'}</span>
            </span>
            <span class="syn-field__actions" />
          </div>
          <p class="syn-hint">Set in the configuration — change it there.</p>
        </>
      );
    }
    return (
      <>
        <form class="syn-field" data-syn-field={field} onSubmit={onFieldSubmit} aria-label={`Set the ${label}`}>
          <FieldLabel label={label} unofficial={unofficial} />
          <span class="syn-field__control">
            <input
              class="input"
              id="syn-field-client-id"
              type="text"
              name="value"
              value={app.clientId ?? ''}
              autocomplete="off"
              placeholder={`Type the ${label}`}
              aria-label={`The ${label}`}
            />
          </span>
          <span class="syn-field__actions">
            <button class="btn btn--secondary btn--sm" type="submit" data-syn-save disabled={busy}>
              {busy ? 'Saving…' : 'Save'}
            </button>
          </span>
        </form>
        <p class="syn-hint" data-syn-field-hint={field}>
          {error !== undefined && error.length > 0 ? error : hintFor(app, field, label)}
        </p>
      </>
    );
  }
  const isSet = field === 'client_secret' ? app.clientSecretSet : app.sessionCookieSet;
  if (field === 'client_secret' ? app.locked.clientSecret : app.locked.sessionCookie) {
    return (
      <>
        <div class="syn-field syn-field--locked">
          <FieldLabel label={label} unofficial={unofficial} />
          <span class="syn-field__control">
            <span class="syn-fact-value">{isSet ? 'set' : 'not set'}</span>
          </span>
          <span class="syn-field__actions" />
        </div>
        <p class="syn-hint">Set in the configuration — change it there.</p>
      </>
    );
  }
  return (
    <>
      <form class="syn-field" data-syn-field={field} onSubmit={onFieldSubmit} aria-label={`Set the ${label}`}>
        <FieldLabel label={label} unofficial={unofficial} />
        <span class="syn-field__control">
          {blind ? (
            <input
              class="input"
              id={`syn-field-${field}`}
              type="password"
              name="value"
              autocomplete="new-password"
              placeholder={`Type a new ${label}`}
              aria-label={`The new ${label}`}
            />
          ) : (
            <input class="input" id={`syn-field-${field}`} type="text" name="value" />
          )}
        </span>
        <span class="syn-field__actions">
          <button class="btn btn--secondary btn--sm" type="submit" data-syn-save disabled={busy}>
            {busy ? 'Saving…' : 'Save'}
          </button>
          <button
            class="btn btn--quiet btn--sm"
            type="button"
            data-syn-clear
            disabled={!isSet || busy}
            onClick={() => onClear(field)}
            aria-label={`Clear the ${label}`}
          >
            Clear
          </button>
        </span>
      </form>
      <p class="syn-hint" data-syn-field-hint={field}>
        {error !== undefined && error.length > 0 ? error : hintFor(app, field, label)}
      </p>
    </>
  );
}

function DeveloperApp(): preact.VNode | null {
  const data = model.value;
  if (data === null) return null;
  const { app } = data;
  const missing = missingWords(app);
  return (
    <>
      <h2 class="grp-h">Developer app</h2>
      <p class="syn-prose">
        One developer app joins this server to atsu.moe. Register it there with the redirect address
        below, then keep its client id here; a confidential client adds its secret.
      </p>
      {app.redirectUri !== null ? (
        <>
          <div class="syn-field">
            <span class="syn-field__label">Redirect address</span>
            <span class="syn-field__control">
              <input
                class="input"
                id="syn-redirect"
                type="text"
                value={app.redirectUri}
                readOnly
                aria-label="The redirect address the developer app is registered with"
              />
            </span>
            <span class="syn-field__actions">
              <button class="btn btn--secondary btn--sm" type="button" onClick={() => onCopy('syn-redirect')}>
                Copy
              </button>
            </span>
          </div>
          <p class="syn-hint">Register the developer app at atsu.moe with exactly this address.</p>
        </>
      ) : (
        <p class="syn-hint">
          No redirect address — the server does not know its own public URL, so atsu.moe has no way
          back.
        </p>
      )}
      <AppField field="client_id" label="client id" blind={false} />
      <AppField field="client_secret" label="client secret" blind />
      <AppField field="session_cookie" label="session cookie" blind />
      <p class="syn-hint">
        The session cookie is the unofficial path: the server acts as your browser session at
        atsu.moe. It never leaves this server.
      </p>
      {app.ready ? (
        // With the action first (the lead band), the form does not repeat it.
        connectComesFirst(data) ? null : <ConnectForm data={data} />
      ) : (
        <div class="notice notice--degraded" role="status">
          <span class="notice__sq" aria-hidden="true" />
          <span class="notice__body">{missing.join(' ')}</span>
        </div>
      )}
    </>
  );
}

/** The form that sends the browser to atsu.moe. */
function ConnectForm({ data }: { data: SyncData }): preact.VNode {
  return (
    <form class="syn-connect" method="post" action={data.endpoints.connect}>
      <input type="hidden" name="csrf_token" value={document.querySelector<HTMLMetaElement>('meta[name="csrf-token"]')?.content ?? ''} />
      <button class="btn btn--primary" type="submit" data-syn-connect>
        Connect atsu.moe
      </button>
    </form>
  );
}

/** The page's one thing to do: the app is ready and no account is
 * connected yet. */
function connectComesFirst(data: SyncData): boolean {
  return data.app.ready && data.accounts.length === 0;
}

/** That one thing to do, before the form it belongs to: on a phone the form
 * runs past the first screen. */
function ConnectLead(): preact.VNode | null {
  const data = model.value;
  if (data === null || !connectComesFirst(data)) return null;
  return (
    <div class="syn-lead">
      <span class="syn-lead__text">The developer app is set up.</span>
      <ConnectForm data={data} />
    </div>
  );
}

function Accounts(): preact.VNode | null {
  const data = model.value;
  if (data === null) return null;
  if (data.accounts.length === 0) {
    return (
      <>
        <h2 class="grp-h">Accounts</h2>
        <p class="syn-none" role="status">
          No account is connected.
        </p>
      </>
    );
  }
  return (
    <>
      <h2 class="grp-h">Accounts</h2>
      <div class="syn-accounts">
        {data.accounts.map((account) => {
          const syncing = syncingIds.value.has(account.id);
          return (
            <article class="syn-account" data-syn-account={account.id} key={account.id}>
              <div class="syn-account__col">
                <div class="syn-account__title">{account.label}</div>
                <p class="fact">
                  <span class="dotted__item">
                    <span>{account.mode}</span>
                    <span class="fact__sep" aria-hidden="true">
                      ·
                    </span>
                  </span>
                  <span class="dotted__item" data-syn-account-status>
                    <span>{statusWord(account.status)}</span>
                    <span class="fact__sep" aria-hidden="true">
                      ·
                    </span>
                  </span>
                  <span class="dotted__item">
                    <span>{`${account.links} works linked`}</span>
                    {account.lastSync !== null && (
                      <>
                        <span class="fact__sep" aria-hidden="true">
                          ·
                        </span>
                        <span>{`synced ${account.lastSync}`}</span>
                      </>
                    )}
                  </span>
                </p>
                {account.lastError !== null && (
                  <div class="notice notice--failure" role="alert">
                    <span class="notice__sq" aria-hidden="true" />
                    <span class="notice__body">{account.lastError}</span>
                  </div>
                )}
              </div>
              <div class="syn-account__actions">
                <button
                  class="btn btn--secondary btn--sm"
                  type="button"
                  disabled={syncing}
                  aria-busy={syncing ? 'true' : undefined}
                  onClick={() => void syncNow(account.id)}
                >
                  {syncing ? 'Syncing…' : 'Sync now'}
                </button>
                <button
                  class="btn btn--danger btn--sm"
                  type="button"
                  data-dialog-open={`syn-disconnect-${account.id}`}
                >
                  Disconnect
                </button>
              </div>
              <dialog class="dialog" id={`syn-disconnect-${account.id}`} aria-labelledby={`syn-disconnect-${account.id}-title`} aria-modal="true">
                <div class="dialog__header">
                  <h3 class="dialog__title" id={`syn-disconnect-${account.id}-title`}>
                    Disconnect atsu.moe?
                  </h3>
                </div>
                <div class="dialog__body">
                  <p>
                    {`${account.label} will be forgotten on this server; nothing changes there. Its stored token is destroyed and cannot be brought back.`}
                  </p>
                </div>
                <div class="dialog__footer">
                  <form method="dialog">
                    <button class="btn btn--secondary" value="cancel" data-dialog-close>
                      Cancel
                    </button>
                    <button
                      class="btn btn--danger"
                      type="button"
                      value="confirm"
                      onClick={() => void disconnect(account.id)}
                      data-dialog-close
                    >
                      {disconnectingId.value === account.id ? 'Disconnecting…' : 'Disconnect'}
                    </button>
                  </form>
                </div>
              </dialog>
            </article>
          );
        })}
      </div>
    </>
  );
}

function AppChangeDialog(): preact.VNode | null {
  const dialog = appDialog.value;
  const data = model.value;
  if (dialog === null || data === null) return null;
  return (
    <dialog
      class="dialog"
      id="syn-confirm-app"
      aria-labelledby="syn-confirm-app-title"
      aria-modal="true"
      ref={(el) => {
        if (el instanceof HTMLDialogElement && !el.open) el.showModal();
      }}
      onClose={() => {
        if (appDialog.value === dialog) appDialog.value = null;
      }}
    >
      <div class="dialog__header">
        <h3 class="dialog__title" id="syn-confirm-app-title">
          Change the developer app?
        </h3>
      </div>
      <div class="dialog__body">
        <p>
          {`${dialog.count} connected atsu.moe account${dialog.count === 1 ? '' : 's'} will be forgotten: their tokens were issued to the previous app, and each has to be connected again.`}
        </p>
      </div>
      <div class="dialog__footer">
        <button class="btn btn--secondary" type="button" data-dialog-close>
          Cancel
        </button>
        <button
          class="btn btn--danger"
          type="button"
          onClick={() => {
            const field = dialog.field;
            const form = document.querySelector<HTMLFormElement>(`form[data-syn-field="${field}"]`);
            const input = form?.querySelector<HTMLInputElement>('input[name="value"]');
            appDialog.value = null;
            void saveField(field, input?.value ?? '');
          }}
        >
          Change it
        </button>
      </div>
    </dialog>
  );
}

function Body(): preact.VNode | null {
  const data = model.value;
  if (data === null) return null;
  return (
    <>
      <ConnectLead />
      <DeveloperApp />
      <Accounts />
      <AppChangeDialog />
    </>
  );
}

export const syncIsland: IslandFactory = (root, data) => {
  model.value = data as SyncData;
  root.replaceChildren();
  render(<Body />, root);
  return () => {
    render(null, root);
  };
};
