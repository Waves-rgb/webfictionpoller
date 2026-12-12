/** Typed fetch wrapper for the app's JSON API.
 *
 * Every request carries credentials (session cookie) and, for mutating
 * methods, the CSRF token from `<meta name="csrf-token">`. Errors are thrown
 * as typed {@link ApiError}s; conditional requests can pass an ETag and will
 * resolve with `status: 304` instead of throwing or parsing a body.
 */

export class ApiError extends Error {
  readonly status: number;
  readonly code: string;

  constructor(status: number, code: string, detail: string) {
    super(detail.length > 0 ? detail : code || `HTTP ${status}`);
    this.name = 'ApiError';
    this.status = status;
    this.code = code;
  }
}

export interface ApiResult<T> {
  readonly status: number;
  readonly data: T | null;
  /** Server ETag, for `If-None-Match` round trips. */
  readonly etag: string | null;
}

export interface ApiOptions {
  headers?: Record<string, string>;
  /** Send this value as `If-None-Match`; a 304 resolves with `data: null`. */
  ifNoneMatch?: string;
  signal?: AbortSignal;
}

export function csrfToken(): string {
  const meta = document.querySelector<HTMLMetaElement>('meta[name="csrf-token"]');
  return meta?.getAttribute('content') ?? '';
}

function hasBody(method: string): boolean {
  return method !== 'GET' && method !== 'HEAD';
}

export async function api<T>(path: string, method = 'GET', body?: unknown, opts: ApiOptions = {}): Promise<ApiResult<T>> {
  const headers: Record<string, string> = { Accept: 'application/json', ...opts.headers };
  if (body !== undefined && hasBody(method)) {
    headers['Content-Type'] = 'application/json';
    headers['X-CSRF-Token'] = csrfToken();
  }
  if (opts.ifNoneMatch !== undefined) headers['If-None-Match'] = opts.ifNoneMatch;

  let res: Response;
  try {
    res = await fetch(path, {
      method,
      headers,
      credentials: 'same-origin',
      body: body !== undefined && hasBody(method) ? JSON.stringify(body) : undefined,
      signal: opts.signal,
    });
  } catch (cause) {
    throw new ApiError(0, 'network', cause instanceof Error ? cause.message : 'network error');
  }

  if (res.status === 304) {
    return { status: 304, data: null, etag: opts.ifNoneMatch ?? res.headers.get('ETag') };
  }

  if (!res.ok) {
    // The API returns structured errors `{code, detail}`; anything else (a
    // proxy error page, plain text) degrades to the status text.
    let code = '';
    let detail = '';
    try {
      const parsed: unknown = await res.json();
      if (parsed && typeof parsed === 'object') {
        const obj = parsed as Record<string, unknown>;
        if (typeof obj['code'] === 'string') code = obj['code'];
        if (typeof obj['detail'] === 'string') detail = obj['detail'];
        else if (typeof obj['error'] === 'string') detail = obj['error'];
      }
    } catch {
      // non-JSON error body — fall through with empty strings
    }
    throw new ApiError(res.status, code || fallbackCode(res.status), detail);
  }

  const etag = res.headers.get('ETag');
  if (res.status === 204) return { status: 204, data: null, etag };
  const text = await res.text();
  if (text.length === 0) return { status: res.status, data: null, etag };
  // JSON.parse returns `any` by definition; the caller owns the schema.
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  const data = JSON.parse(text) as T;
  return { status: res.status, data, etag };
}

function fallbackCode(status: number): string {
  if (status === 401 || status === 403) return 'forbidden';
  if (status === 404) return 'not_found';
  if (status === 429) return 'rate_limited';
  if (status >= 500) return 'server_error';
  return 'request_failed';
}

export const get = <T>(path: string, opts?: ApiOptions): Promise<ApiResult<T>> => api<T>(path, 'GET', undefined, opts);

export const post = <T>(path: string, body?: unknown, opts?: ApiOptions): Promise<ApiResult<T>> =>
  api<T>(path, 'POST', body, opts);

export const put = <T>(path: string, body?: unknown, opts?: ApiOptions): Promise<ApiResult<T>> =>
  api<T>(path, 'PUT', body, opts);

export const patch = <T>(path: string, body?: unknown, opts?: ApiOptions): Promise<ApiResult<T>> =>
  api<T>(path, 'PATCH', body, opts);

export const del = <T>(path: string, opts?: ApiOptions): Promise<ApiResult<T>> => api<T>(path, 'DELETE', undefined, opts);
