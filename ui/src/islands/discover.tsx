/** The Discover island: it owns the metasearch once it mounts. The
 * server-rendered page holds the query, the engine strip before a search,
 * and the library's own answers to it; from then on both halves follow what
 * is typed — the shelf's answers read from `/discover/library`, and the
 * sites' from the `/api/v2/search` stream, which this island reads to render
 * what is true while it runs (which engine is still searching, which failed
 * and why) and then the merged cards, where a story that lives on three
 * sites is one card with a source badge per site.
 *
 * Tracking a card chooses its sources (the best-known preselected), sends
 * one request per source, follows the job, and ends at the work page. A
 * story already in the library says so instead of offering Track.
 */

import { render } from 'preact';
import { signal } from '@preact/signals';
import { get, post, ApiError, csrfToken } from '../runtime/api';
import { toast, toastError } from '../runtime/toast';
import type { IslandFactory } from '../runtime/mount';

interface EngineData {
  provider: string;
  name: string;
  disabled: boolean;
  onRequest: boolean;
}

interface LibHitData {
  workId: number;
  title: string;
  author: string;
  kind: string;
}

interface UrlTargetData {
  provider: string;
  engine: string;
  extId: string;
  url: string;
}

interface EndpointsData {
  search: string;
  resolve: string;
  track: string;
  /** The shelf's answers to a query, as JSON; empty where there is none. */
  library: string;
}

interface DiscoverData {
  preview: boolean;
  q: string;
  ao3: boolean;
  engines: EngineData[];
  library: LibHitData[];
  /** More of the shelf answers than the page carried. */
  libraryMore: boolean;
  urlTarget: UrlTargetData | null;
  started: boolean;
  endpoints: EndpointsData;
}

/** One hit as the stream carries it (`SearchHit` on the wire). */
interface HitWire {
  provider: string;
  ext_id: string;
  url: string;
  title: string;
  author: string;
  cover_url: string;
  kind: string;
  description: string;
}

/** One source of a merged card (`CardSource` on the wire). */
interface SourceWire {
  provider: string;
  ext_id: string;
  url: string;
}

/** One merged card (`SearchCard` on the wire). */
interface CardWire {
  title: string;
  author: string;
  cover_url: string;
  kind: string;
  sources: SourceWire[];
  summary: string | null;
  chapter_count: number | null;
  updated_at: string | null;
  tracked: { work_id: number; by: string } | null;
}

/** What `/discover/library` answers: the shelf narrowed by the query. */
interface LibraryAnswer {
  q: string;
  hits: LibHitData[];
  more: boolean;
}

type EngineState =
  | { kind: 'idle' }
  | { kind: 'searching' }
  | { kind: 'found'; n: number }
  | { kind: 'failed'; reason: string }
  | { kind: 'off' }
  | { kind: 'onRequest' };

/** One of a card's sources while it is being tracked. */
interface SrcFlow {
  status: 'requesting' | 'job' | 'done' | 'conflict' | 'failed';
  jobId?: number;
  workId?: number;
  chapters?: number | null;
  message?: string;
}

interface TrackFlow {
  open: boolean;
  chosen: boolean[];
  sources: Record<string, SrcFlow>;
}

const model = signal<DiscoverData | null>(null);
const engineStates = signal<Record<string, EngineState>>({});
const hits = signal<HitWire[]>([]);
const cards = signal<CardWire[] | null>(null);
const streamError = signal<string | null>(null);
const searching = signal(false);
const finished = signal(false);
const trackFlows = signal<Record<string, TrackFlow>>({});
const urlFlow = signal<SrcFlow | null>(null);
/** The shelf's answers, and the query they answer: the library's half of
 * the search. The page words them for the query it was loaded with; every
 * search after that reads them again, so they follow what is typed. */
const libHits = signal<LibHitData[]>([]);
const libMore = signal(false);
const libQuery = signal('');

/** The one search this page runs: a new submit aborts the old stream. */
let stream: EventSource | null = null;
const POLL_MS = 1200;

function cardKey(card: CardWire): string {
  return card.sources[0]?.url ?? card.title;
}

function engineName(provider: string): string {
  return model.value?.engines.find((e) => e.provider === provider)?.name ?? provider;
}

function leadKey(provider: string): string {
  switch (provider) {
    case 'royalroad':
      return 'royalroad';
    case 'spacebattles':
      return 'spacebattles';
    case 'sufficientvelocity':
      return 'sufficientvelocity';
    case 'questionablequesting':
      return 'questionablequesting';
    case 'ao3':
      return 'archiveofourown';
    case 'fanfictionnet':
      return 'fanfiction';
    case 'noveldex':
      return 'noveldex';
    case 'dreamytranslations':
      return 'dreamy';
    case 'mangadex':
      return 'mangadex';
    case 'atsu':
      return 'atsumoe';
    default: {
      let n = 0;
      for (let i = 0; i < provider.length; i += 1) n += provider.charCodeAt(i);
      return `custom-${(n % 4) + 1}`;
    }
  }
}

function kindLabel(kind: string): string {
  return kind === 'comic' ? 'Comic' : 'Prose';
}

/** The site's own "last updated" as the page says it, or the dash for a
 * figure nobody reported. */
function whenLabel(iso: string | null): string | null {
  if (iso === null || iso.length === 0) return null;
  const at = new Date(iso);
  if (Number.isNaN(at.getTime())) return iso;
  const day = at.getDate();
  const year = at.getFullYear() === new Date().getFullYear() ? '' : ` ${at.getFullYear()}`;
  return `${day} ${['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'][at.getMonth()]}${year}`;
}

// ---------------------------------------------------------------- search --

function initialStateFor(engine: EngineData, ao3: boolean): EngineState {
  if (engine.disabled) return { kind: 'off' };
  if (engine.onRequest) return ao3 ? { kind: 'searching' } : { kind: 'onRequest' };
  return { kind: 'searching' };
}

function stopStream(): void {
  if (stream !== null) {
    stream.close();
    stream = null;
  }
}

/** One `hits` frame, parsed and applied: the engine is found or failed,
 * and its hits join the provisional list. Both the live stream and the
 * preview's recorded fixture come through here. */
function applyHits(data: string): void {
  try {
    const frame = JSON.parse(data) as { provider: string; hits: HitWire[]; error: string | null };
    const states = { ...engineStates.value };
    if (frame.error !== null) {
      states[frame.provider] = { kind: 'failed', reason: frame.error };
    } else {
      states[frame.provider] = { kind: 'found', n: frame.hits.length };
      hits.value = [...hits.value, ...frame.hits];
    }
    engineStates.value = states;
  } catch {
    // A malformed frame is skipped; the cards still set the record.
  }
}

/** The `cards` frame: the provisional list is replaced by the merged one —
 * the owner is left looking at the same page, only truer. */
function applyCards(data: string): void {
  try {
    const frame = JSON.parse(data) as { cards: CardWire[] };
    cards.value = frame.cards;
    hits.value = [];
  } catch {
    // The search still ended; the failure path says what is known.
  }
}

async function startSearch(q: string, ao3: boolean): Promise<void> {
  const data = model.value;
  if (data === null || q.trim().length === 0) return;
  stopStream();
  searching.value = true;
  finished.value = false;
  streamError.value = null;
  hits.value = [];
  cards.value = null;
  trackFlows.value = {};
  engineStates.value = Object.fromEntries(
    data.engines.map((engine) => [engine.provider, initialStateFor(engine, ao3)]),
  );
  void loadLibrary(q);

  const url = `${data.endpoints.search}?q=${encodeURIComponent(q.trim())}${ao3 ? '&ao3=true' : ''}`;
  const source = new EventSource(url);
  stream = source;

  const onStreamError = (event: MessageEvent<string>): void => {
    try {
      const frame = JSON.parse(event.data) as { error: string };
      streamError.value = frame.error;
    } catch {
      streamError.value = 'The search failed.';
    }
  };
  const onDone = (): void => {
    source.close();
    if (stream === source) stream = null;
    searching.value = false;
    finished.value = true;
  };
  const onDown = (): void => {
    // The stream died before it was done: the engines that had not
    // answered failed, and that is what the strip says.
    source.close();
    if (stream === source) stream = null;
    searching.value = false;
    finished.value = true;
    const states = { ...engineStates.value };
    for (const [provider, state] of Object.entries(states)) {
      if (state.kind === 'searching') states[provider] = { kind: 'failed', reason: 'the connection to the server was lost' };
    }
    engineStates.value = states;
  };

  source.addEventListener('hits', (event) => applyHits((event as MessageEvent<string>).data));
  source.addEventListener('cards', (event) => applyCards((event as MessageEvent<string>).data));
  source.addEventListener('error', onStreamError as EventListener);
  source.addEventListener('done', onDone);
  source.onerror = onDown;
}

/** The number of the library request last asked for: an answer that comes
 * back for a query since replaced is not shown. */
let libraryRequest = 0;

/** The query the shelf's answers on hand are for (`null` for none). */
let libraryAnswered: string | null = null;

/** The library's half of a search: the shelf narrowed by the words typed.
 * The answers the page carried are kept for the query it was loaded with;
 * any other search asks again. */
async function loadLibrary(q: string): Promise<void> {
  const data = model.value;
  if (data === null) return;
  const trimmed = q.trim();
  libQuery.value = trimmed;
  if (trimmed === libraryAnswered) return;
  libraryRequest += 1;
  libraryAnswered = trimmed;
  libHits.value = [];
  libMore.value = false;
  if (trimmed.length === 0 || data.endpoints.library.length === 0) return;
  const request = libraryRequest;
  try {
    const result = await get<LibraryAnswer>(
      `${data.endpoints.library}?q=${encodeURIComponent(trimmed)}`,
    );
    if (request !== libraryRequest || result.data === null) return;
    libHits.value = result.data.hits;
    libMore.value = result.data.more;
  } catch (err) {
    if (request !== libraryRequest) return;
    libraryAnswered = null;
    toastError('Your library could not be searched', { detail: describe(err) });
  }
}

function describe(err: unknown): string {
  if (err instanceof ApiError) {
    if (err.status === 0) return 'The server could not be reached.';
    return err.message;
  }
  return err instanceof Error ? err.message : 'Something went wrong.';
}

/** The preview's mid-search state: a recorded fixture of frames, staged in
 * time and fed through the same parse path the live stream takes — one
 * engine answered, one failed with its reason, two still searching. No
 * `cards` frame ever comes, because that is what mid-search is. */
function playMidSearchFixture(): void {
  const frames: Array<[number, () => void]> = [
    [
      300,
      () =>
        applyHits(
          JSON.stringify({
            provider: 'royalroad',
            hits: [
              {
                provider: 'royalroad',
                ext_id: '50915',
                url: 'https://www.royalroad.com/fiction/50915',
                title: 'A Fire Endless',
                author: 'Sara Horn',
                cover_url: '',
                kind: 'text',
                description: 'The mountain keeps its own calendar...',
              },
            ],
            error: null,
          }),
        ),
    ],
    [
      800,
      () =>
        applyHits(
          JSON.stringify({
            provider: 'spacebattles',
            hits: [],
            error: 'timed out after 6s: forums.spacebattles.com did not answer',
          }),
        ),
    ],
  ];
  const timers = frames.map(([delay, run]) => window.setTimeout(run, delay));
  // Stopped with the island.
  stopFns.push(() => timers.forEach((timer) => window.clearTimeout(timer)));
}

/** Cleanups the preview harness adds; run when the island unmounts. */
const stopFns: Array<() => void> = [];

function answeredWords(): string | null {
  const data = model.value;
  if (data === null) return null;
  const states = engineStates.value;
  const answered = data.engines
    .filter((e) => !e.disabled && states[e.provider]?.kind === 'found')
    .map((e) => e.name);
  const failed = data.engines.filter((e) => states[e.provider]?.kind === 'failed').map((e) => e.name);
  if (answered.length === 0 && failed.length === 0) return null;
  const parts: string[] = [];
  if (answered.length > 0) {
    parts.push(
      `${answered.slice(0, 3).join(', ')}${answered.length > 3 ? ` and ${answered.length - 3} more` : ''} answered`,
    );
  }
  if (failed.length > 0) parts.push(`${failed.join(', ')} failed`);
  return parts.join('; ');
}

// ----------------------------------------------------------------- track --

async function readError(response: Response): Promise<{ message: string; workId: number | null }> {
  let message = `The server answered ${response.status}`;
  let workId: number | null = null;
  try {
    const body = (await response.json()) as {
      error?: { message?: string; details?: { work_id?: number } };
    };
    if (body.error?.message !== undefined) message = body.error.message;
    if (typeof body.error?.details?.work_id === 'number') workId = body.error.details.work_id;
  } catch {
    // A body that is not the API's error shape keeps the status word.
  }
  return { message, workId };
}

function setSrcFlow(key: string, provider: string, flow: SrcFlow): void {
  trackFlows.value = {
    ...trackFlows.value,
    [key]: {
      ...trackFlows.value[key],
      open: trackFlows.value[key]?.open ?? true,
      chosen: trackFlows.value[key]?.chosen ?? [],
      sources: { ...trackFlows.value[key]?.sources, [provider]: flow },
    },
  };
}

/** The chapter count the library counts, once the work exists. */
async function countChapters(workId: number): Promise<number | null> {
  try {
    const result = await get<{ library?: { counters?: { chapter_count?: number } } }>(
      `/api/v2/works/${workId}`,
    );
    const count = result.data?.library?.counters?.chapter_count;
    return typeof count === 'number' ? count : null;
  } catch {
    return null;
  }
}

/** One source: ask, then follow the job, then resolve the work. `sink`
 * receives every stage, so the card's rows and the address block say the
 * same kind of truth from the same code. */
async function trackOne(
  key: string,
  card: CardWire,
  source: SourceWire,
  sink: (flow: SrcFlow) => void = (flow) => setSrcFlow(key, source.provider, flow),
): Promise<void> {
  sink({ status: 'requesting' });
  let answer: Response;
  try {
    answer = await fetch('/api/v2/library', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json', 'X-CSRF-Token': csrfToken() },
      credentials: 'same-origin',
      body: JSON.stringify({
        url: source.url,
        provider: source.provider,
        ext_id: source.ext_id,
        title: card.title,
      }),
    });
  } catch {
    sink({ status: 'failed', message: 'webfictionpoller could not reach the server' });
    return;
  }

  if (answer.status === 409) {
    // Already tracked: the work is named, so say so and link it.
    const { workId } = await readError(answer);
    sink({ status: 'conflict', workId: workId ?? card.tracked?.work_id });
    return;
  }
  if (!answer.ok) {
    const { message } = await readError(answer);
    sink({ status: 'failed', message });
    return;
  }
  const body = (await answer.json()) as { job_id?: number };
  const jobId = body.job_id;
  if (typeof jobId !== 'number') {
    sink({ status: 'failed', message: 'the server named no job' });
    return;
  }
  sink({ status: 'job', jobId });
  await followJob(card, source, jobId, sink);
}

/** The job's real stages: queued, then running, then done or dead. */
async function followJob(
  card: CardWire,
  source: SourceWire,
  jobId: number,
  sink: (flow: SrcFlow) => void,
): Promise<void> {
  for (;;) {
    await new Promise((resolve) => setTimeout(resolve, POLL_MS));
    let state: string;
    let lastError: string | null = null;
    try {
      const result = await get<{ job: { state: string; last_error: string | null }; finished: boolean }>(
        `/api/v2/jobs/${jobId}`,
      );
      if (result.data === null) {
        sink({ status: 'failed', message: 'the job disappeared' });
        return;
      }
      state = result.data.job.state;
      lastError = result.data.job.last_error;
      if (!result.data.finished) {
        sink({ status: 'job', jobId });
        continue;
      }
    } catch {
      sink({
        status: 'failed',
        message: 'the job could not be followed — the server was unreachable',
      });
      return;
    }
    if (state === 'dead') {
      sink({ status: 'failed', message: lastError ?? 'tracking failed for good' });
      return;
    }
    break;
  }

  // Done: the work exists. Resolve it (the store may still be writing —
  // one retry), then read the real chapter count from it.
  let workId: number | null = null;
  for (let attempt = 0; attempt < 2 && workId === null; attempt += 1) {
    if (attempt > 0) await new Promise((resolve) => setTimeout(resolve, POLL_MS));
    try {
      const result = await get<{ work_id: number | null }>(
        `${model.value?.endpoints.resolve ?? '/discover/resolve'}?provider=${encodeURIComponent(source.provider)}&ext_id=${encodeURIComponent(source.ext_id)}`,
      );
      workId = result.data?.work_id ?? null;
    } catch {
      workId = null;
    }
  }
  if (workId === null) {
    sink({
      status: 'failed',
      message: 'tracking finished but the work did not appear — try again',
    });
    return;
  }
  const chapters = await countChapters(workId);
  sink({ status: 'done', workId, chapters });
  toast('ok', `Tracked — ${card.title} is in your library`, {
    detail: `From ${engineName(source.provider)}.`,
    timeoutMs: 6000,
    coalesce: { key: 'tracked' },
  });
}

function flowWord(flow: SrcFlow): { word: string; failed: boolean } {
  switch (flow.status) {
    case 'requesting':
      return { word: 'asking…', failed: false };
    case 'job':
      return { word: 'fetching the chapter list…', failed: false };
    case 'done':
      return {
        word: `done — ${flow.chapters === null || flow.chapters === undefined ? 'still counting' : `${flow.chapters} chapters`}`,
        failed: false,
      };
    case 'conflict':
      return { word: 'already tracked', failed: false };
    case 'failed':
      return { word: flow.message ?? 'failed', failed: true };
  }
}

function openTrack(key: string, card: CardWire): void {
  trackFlows.value = {
    ...trackFlows.value,
    [key]: { open: true, chosen: card.sources.map((_, i) => i === 0), sources: {} },
  };
}

function closeTrack(key: string): void {
  const next = { ...trackFlows.value };
  delete next[key];
  trackFlows.value = next;
}

async function trackChosen(key: string, card: CardWire): Promise<void> {
  const flow = trackFlows.value[key];
  if (flow === undefined) return;
  const chosen = card.sources.filter((_, i) => flow.chosen[i] === true);
  closeTrack(key);
  // One request per source, asked one after another: the sites' own
  // rate limits govern the fan-out, not this page.
  for (const source of chosen) {
    // eslint-disable-next-line no-await-in-loop
    await trackOne(key, card, source);
  }
}

// ------------------------------------------------------------ url target --

async function trackAddress(target: UrlTargetData): Promise<void> {
  const card: CardWire = {
    title: target.url,
    author: '',
    cover_url: '',
    kind: 'text',
    sources: [{ provider: target.provider, ext_id: target.extId, url: target.url }],
    summary: null,
    chapter_count: null,
    updated_at: null,
    tracked: null,
  };
  const first = card.sources[0];
  if (first === undefined) return;
  await trackOne(`url:${target.url}`, card, first, (flow) => {
    urlFlow.value = flow;
  });
}

// ------------------------------------------------------------------ view --

function EngineStrip(): preact.VNode {
  const data = model.value;
  if (data === null || data.engines.length === 0) return <></>;
  const states = engineStates.value;
  return (
    <div class="dsc-engines" role="list" aria-label="The engines a search reaches">
      {data.engines.map((engine) => {
        const state = states[engine.provider] ?? { kind: 'idle' as const };
        let word: string | null = null;
        let failed = false;
        let busy = false;
        if (engine.disabled) {
          word = 'off — set in the configuration';
        } else if (state.kind === 'onRequest') {
          word = 'on request';
        } else if (state.kind === 'searching') {
          word = 'searching';
          busy = true;
        } else if (state.kind === 'found') {
          word = `${state.n} found`;
        } else if (state.kind === 'failed') {
          word = `failed — ${state.reason}`;
          failed = true;
        }
        return (
          <span
            class="dsc-engine"
            role="listitem"
            data-dsc-engine={engine.provider}
            data-dsc-state={failed ? 'failed' : busy ? 'searching' : state.kind}
            key={engine.provider}
          >
            <span class="sq" data-lead={leadKey(engine.provider)} aria-hidden="true" />
            <span class="dsc-engine__name">{engine.name}</span>
            <span
              class={failed ? 'dsc-engine__state dsc-engine__state--failed' : 'dsc-engine__state'}
              data-dsc-engine-state
              aria-busy={busy ? 'true' : undefined}
            >
              {word}
            </span>
          </span>
        );
      })}
    </div>
  );
}

function Dotted({ items }: { items: (string | null)[] }): preact.VNode {
  const live = items.filter((item) => item !== null && item.length > 0) as string[];
  return (
    <p class="fact">
      {live.map((item, i) => (
        <span class="dotted__item" key={item}>
          <span>{item}</span>
          {i < live.length - 1 && (
            <span class="fact__sep" aria-hidden="true">
              ·
            </span>
          )}
        </span>
      ))}
    </p>
  );
}

function Cover({ url, provider }: { url: string; provider: string | null }): preact.VNode {
  return (
    <span class="dsc-cover">
      {url.length > 0 ? (
        <img src={url} loading="lazy" alt="" />
      ) : (
        <span class="sq" data-lead={provider === null ? undefined : leadKey(provider)} aria-hidden="true" />
      )}
    </span>
  );
}

function SourceBadges({ card }: { card: CardWire }): preact.VNode {
  return (
    <p class="dsc-sources fact">
      {card.sources.map((source, i) => (
        <span class="dotted__item" key={source.url}>
          <span class="dsc-sources__item">
            <span class="sq" data-lead={leadKey(source.provider)} aria-hidden="true" />
            {engineName(source.provider)}
          </span>
          {i < card.sources.length - 1 && (
            <span class="fact__sep" aria-hidden="true">
              ·
            </span>
          )}
        </span>
      ))}
    </p>
  );
}

function TrackPanel({ card, flow }: { card: CardWire; flow: TrackFlow }): preact.VNode {
  const key = cardKey(card);
  const chosenCount = flow.chosen.filter(Boolean).length;
  return (
    <div class="dsc-track">
      <p class="dsc-track__title">Track this story from:</p>
      {card.sources.map((source, i) => (
        <label class="checkbox checkbox--lg" key={source.url}>
          <input
            type="checkbox"
            checked={flow.chosen[i] === true}
            onChange={(event) => {
              const flow = trackFlows.value[key];
              if (flow === undefined) return;
              const checked = (event.target as HTMLInputElement).checked;
              trackFlows.value = {
                ...trackFlows.value,
                [key]: { ...flow, chosen: flow.chosen.map((chosen, j) => (j === i ? checked : chosen)) },
              };
            }}
          />
          <span class="checkbox__box" aria-hidden="true" />
          <span>
            {engineName(source.provider)}
            <span class="dsc-track__url"> {source.url}</span>
          </span>
        </label>
      ))}
      <div class="dsc-track__actions">
        <button
          type="button"
          class="btn btn--primary"
          disabled={chosenCount === 0}
          onClick={() => void trackChosen(key, card)}
        >
          {chosenCount === 1 ? 'Track from 1 site' : `Track from ${chosenCount} sites`}
        </button>
        <button type="button" class="btn btn--quiet" onClick={() => closeTrack(key)}>
          Cancel
        </button>
      </div>
    </div>
  );
}

function SourceProgress({ key_, provider, flow }: { key_: string; provider: string; flow: SrcFlow }): preact.VNode | null {
  if (flow.status === 'failed') {
    return (
      <div class="notice notice--failure" role="alert" key={provider}>
        <span class="notice__sq" aria-hidden="true" />
        <span class="notice__body">
          {`${engineName(provider)}: ${flowWord(flow).word}`}
          <span class="notice__actions">
            <button
              type="button"
              class="btn btn--quiet btn--sm"
              onClick={() => {
                const card = cards.value?.find((c) => cardKey(c) === key_);
                if (card !== undefined) {
                  const source = card.sources.find((s) => s.provider === provider);
                  if (source !== undefined) void trackOne(key_, card, source);
                }
              }}
            >
              Retry
            </button>
          </span>
        </span>
      </div>
    );
  }
  if (flow.status === 'done' && flow.workId !== undefined) {
    return (
      <p class="fact" key={provider}>
        <span class="dotted__item">
          <span class="fact__lead">{`${engineName(provider)}: ${flowWord(flow).word}`}</span>
          <span class="fact__sep" aria-hidden="true">
            ·
          </span>
        </span>
        <span class="dotted__item">
          <a class="link" href={`/works/${flow.workId}`}>
            Open
          </a>
        </span>
      </p>
    );
  }
  if (flow.status === 'conflict' && flow.workId !== undefined) {
    return (
      <p class="fact" key={provider}>
        <span class="dotted__item">
          <span>{`${engineName(provider)}: already tracked`}</span>
          <span class="fact__sep" aria-hidden="true">
            ·
          </span>
        </span>
        <span class="dotted__item">
          <a class="link" href={`/works/${flow.workId}`}>
            Open
          </a>
        </span>
      </p>
    );
  }
  return (
    <p class="fact" key={provider} aria-busy="true">
      <span>{`${engineName(provider)}: ${flowWord(flow).word}`}</span>
    </p>
  );
}

function Card({ card }: { card: CardWire }): preact.VNode {
  const key = cardKey(card);
  const flow = trackFlows.value[key];
  const tracked = card.tracked !== null;
  const titleHref = tracked ? `/works/${card.tracked?.work_id}` : (card.sources[0]?.url ?? '#');
  const external = !tracked;
  const updated = whenLabel(card.updated_at);
  return (
    <article class="dsc-card" data-dsc-card={key}>
      <Cover url={card.cover_url} provider={card.sources[0]?.provider ?? null} />
      <div class="dsc-card__col">
        <div class="dsc-card__title">
          {external ? (
            <a
              class="dsc-card__link"
              href={titleHref}
              target="_blank"
              rel="noopener noreferrer"
              aria-label={`${card.title} (opens the source site in a new tab)`}
            >
              {card.title}
            </a>
          ) : (
            <a class="dsc-card__link" href={titleHref}>
              {card.title}
            </a>
          )}
        </div>
        <Dotted
          items={[
            card.author,
            kindLabel(card.kind),
            card.chapter_count === null ? null : `${card.chapter_count} chapters`,
            updated === null ? null : `updated ${updated}`,
          ]}
        />
        {card.summary !== null && card.summary.length > 0 && (
          <p class="dsc-card__summary">{card.summary}</p>
        )}
        <SourceBadges card={card} />
        {tracked && (
          <p class="fact dsc-card__tracked">
            <span class="dotted__item">
              <span class="fact__lead">
                {`In your library — matched by ${card.tracked?.by === 'title' ? 'title' : 'source'}`}
              </span>
            </span>
          </p>
        )}
        {flow !== undefined &&
          Object.entries(flow.sources).map(([provider, src]) => (
            <SourceProgress key_={key} provider={provider} flow={src} />
          ))}
        {flow !== undefined && flow.open && <TrackPanel card={card} flow={flow} />}
      </div>
      <span class="dsc-card__actions">
        {!tracked && flow === undefined && (
          <button type="button" class="btn btn--secondary btn--sm" onClick={() => openTrack(key, card)}>
            Track
          </button>
        )}
        {tracked && (
          <a class="link--quiet" href={`/works/${card.tracked?.work_id}`}>
            Open
          </a>
        )}
      </span>
    </article>
  );
}

function ProvisionalHits(): preact.VNode {
  return (
    <>
      <h2 class="grp-h">From the sites</h2>
      <div class="dsc-cards" aria-busy="true">
        {hits.value.map((hit) => (
          <article class="dsc-card" key={`${hit.provider}:${hit.ext_id}`}>
            <Cover url={hit.cover_url} provider={hit.provider} />
            <div class="dsc-card__col">
              <div class="dsc-card__title">
                <a
                  class="dsc-card__link"
                  href={hit.url}
                  target="_blank"
                  rel="noopener noreferrer"
                  aria-label={`${hit.title} (opens the source site in a new tab)`}
                >
                  {hit.title}
                </a>
              </div>
              <Dotted items={[hit.author, engineName(hit.provider)]} />
            </div>
          </article>
        ))}
      </div>
    </>
  );
}

function UrlTargetBlock({ target }: { target: UrlTargetData }): preact.VNode {
  const flow = urlFlow.value;
  if (flow === null) {
    return (
      <div class="notice" role="status" data-dsc-url-target>
        <span class="notice__sq" aria-hidden="true" />
        <span class="notice__body">
          {`This is a story at ${target.engine}.`}
          <span class="dsc-url-target__url"> {target.url}</span>
          <span class="notice__actions">
            <button type="button" class="btn btn--secondary btn--sm" onClick={() => void trackAddress(target)}>
              Track this address
            </button>
          </span>
        </span>
      </div>
    );
  }
  return <SourceProgress key_={`url:${target.url}`} provider={target.provider} flow={flow} />;
}

function Results(): preact.VNode {
  const data = model.value;
  if (data === null) return <></>;
  const nothing =
    finished.value &&
    !searching.value &&
    streamError.value === null &&
    (cards.value === null || cards.value.length === 0) &&
    hits.value.length === 0;
  return (
    <>
      {data.urlTarget !== null && <UrlTargetBlock target={data.urlTarget} />}
      {libQuery.value.length > 0 && <LibrarySection />}
      <EngineStrip />
      {streamError.value !== null && (
        <div class="notice notice--failure" role="alert">
          <span class="notice__sq" aria-hidden="true" />
          <span class="notice__body">{`The search failed: ${streamError.value}`}</span>
        </div>
      )}
      {searching.value && hits.value.length > 0 && <ProvisionalHits />}
      {searching.value && hits.value.length === 0 && (
        <h2 class="grp-h" aria-busy="true">
          From the sites
        </h2>
      )}
      {cards.value !== null && cards.value.length > 0 && (
        <>
          <h2 class="grp-h">From the sites</h2>
          <div class="dsc-cards">
            {cards.value.map((card) => (
              <Card card={card} key={cardKey(card)} />
            ))}
          </div>
        </>
      )}
      {nothing && (
        <div class="empty" role="status">
          <p class="empty__title">{`Nothing found for “${data.q.trim()}”.`}</p>
          {answeredWords() !== null && <p class="empty__hint">{answeredWords()}</p>}
        </div>
      )}
    </>
  );
}

/** The library's answers, worded and built as the page words them before
 * the island mounts, so taking over is invisible. Above the sites': the
 * shelf answers at once. */
function LibrarySection(): preact.VNode {
  const hits = libHits.value;
  const query = libQuery.value;
  const hrefOf = (hit: LibHitData): string => `/works/${hit.workId}`;
  if (hits.length === 0) {
    return (
      <p class="dsc-libnone" role="status">
        {`Nothing in your library matches “${query}”.`}
      </p>
    );
  }
  return (
    <>
      <h2 class="grp-h">In your library</h2>
      <div class="dsc-librows">
        {hits.map((hit) => (
          <article class="dsc-librow" data-dsc-lib-hit={`w${hit.workId}`} key={hit.workId}>
            <div class="dsc-librow__col">
              <div class="dsc-librow__title">
                <a class="dsc-librow__link" href={hrefOf(hit)}>
                  {hit.title}
                </a>
              </div>
              <p class="fact">
                <span class="dotted__item">
                  <span>{hit.author}</span>
                  <span class="fact__sep" aria-hidden="true">
                    ·
                  </span>
                </span>
                <span class="dotted__item">
                  <span>{kindLabel(hit.kind)}</span>
                </span>
              </p>
            </div>
            <span class="dsc-librow__go">
              <a class="link--quiet" href={hrefOf(hit)}>
                Open
              </a>
            </span>
          </article>
        ))}
      </div>
      {libMore.value && (
        // The rest are on the shelf, where a search pages.
        <div class="more-line">
          <a class="btn btn--secondary" href={`/library?q=${encodeURIComponent(query)}`}>
            See them all on the shelf
          </a>
        </div>
      )}
    </>
  );
}

export const discoverIsland: IslandFactory = (root, data) => {
  model.value = data as DiscoverData;
  // The shelf's answers the page worded are the ones for the query in the
  // URL; they stay until another search is asked for. (An address is not a
  // search: the page carries none for it, and neither does the island.)
  const carried = model.value;
  if (carried !== null) {
    const asked = carried.q.trim().length > 0 && carried.urlTarget === null;
    libQuery.value = asked ? carried.q.trim() : '';
    libHits.value = asked ? carried.library : [];
    libMore.value = asked ? carried.libraryMore : false;
    libraryAnswered = asked ? libQuery.value : null;
  }
  const form = document.getElementById('discover-search') as HTMLFormElement | null;
  // What the strip says before anyone searches: off, or on request — the
  // same words the server rendered, so the takeover is invisible.
  engineStates.value = Object.fromEntries(
    (model.value?.engines ?? []).map((engine) => [
      engine.provider,
      engine.disabled
        ? ({ kind: 'off' } as EngineState)
        : engine.onRequest
          ? ({ kind: 'onRequest' } as EngineState)
          : ({ kind: 'idle' } as EngineState),
    ]),
  );
  // The results region is the island's from here; the library matches
  // outside it were server-rendered and are left alone.
  root.replaceChildren();
  render(<Results />, root);

  // A query in the URL (and not an address) is a search to run now — or,
  // in the preview's `?state=mid`, a recorded fixture of its frames is.
  const initial = model.value;
  if (initial !== null && initial.q.trim().length > 0 && initial.urlTarget === null) {
    const forced = new URLSearchParams(window.location.search).get('state');
    if (initial.preview && forced === 'mid') {
      searching.value = true;
      engineStates.value = Object.fromEntries(
        initial.engines.map((engine) => [engine.provider, initialStateFor(engine, initial.ao3)]),
      );
      playMidSearchFixture();
    } else {
      void startSearch(initial.q, initial.ao3);
    }
  }

  const onSearch = (event: Event): void => {
    event.preventDefault();
    const form = event.target as HTMLFormElement;
    const input = form.querySelector<HTMLInputElement>('#discover-q');
    const ao3Box = form.querySelector<HTMLInputElement>('#discover-ao3');
    const q = input?.value ?? '';
    const ao3 = ao3Box?.checked === true;
    const params = new URLSearchParams();
    if (q.trim().length > 0) params.set('q', q.trim());
    if (ao3) params.set('ao3', '1');
    const qs = params.toString();
    window.history.pushState(null, '', `${window.location.pathname}${qs.length > 0 ? `?${qs}` : ''}`);
    void startSearch(q, ao3);
  };

  form?.addEventListener('submit', onSearch);

  const onPop = (): void => {
    const params = new URLSearchParams(window.location.search);
    const q = params.get('q') ?? '';
    const ao3 = params.get('ao3') === '1';
    void startSearch(q, ao3);
    const input = document.querySelector<HTMLInputElement>('#discover-q');
    const ao3Box = document.querySelector<HTMLInputElement>('#discover-ao3');
    if (input !== null) input.value = q;
    if (ao3Box !== null) ao3Box.checked = ao3;
  };
  window.addEventListener('popstate', onPop);

  return () => {
    stopStream();
    for (const stop of stopFns) stop();
    stopFns.length = 0;
    form?.removeEventListener('submit', onSearch);
    window.removeEventListener('popstate', onPop);
    render(null, root);
  };
};
