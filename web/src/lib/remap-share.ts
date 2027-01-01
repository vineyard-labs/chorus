// Owner's remap sharing register client and copy helpers (I3x A4, A13, M4, M5, M6).
// Copy lives in `fixtures/remap_share_copy.json` so web and Android assert the exact same sentences.
import copyFixture from '../../../fixtures/remap_share_copy.json';
import { apiFetch } from './http';
import { audienceLabel, type Audience } from './profile-audience';
import type { Preview, RecordedRemap } from './remap-input';
import { sync } from './sync/client';
import { apiBase } from './sync/device';

export const SHARE_COPY = copyFixture;

export type ShareState = 'on' | 'off';
export type ShareReaders = 'none' | 'some';

export interface ShareItem {
  remap_id: string;
  state: ShareState;
  expect: string;
  audience: Audience | null;
  readers: ShareReaders;
  can_share: boolean;
  reason: string | null;
}

export interface ShareListResponse {
  mode: 'on' | 'off';
  items: ShareItem[];
}

export type ShareApiResult<T> =
  | { ok: true; data: T }
  | {
      ok: false;
      kind: 'offline' | 'no_answer' | 'conflict' | 'error';
      status?: number;
      code?: string;
      message: string;
      item?: ShareItem;
    };

export interface ShareApiDeps {
  fetch?: typeof apiFetch;
  base?: string;
  session?: string;
  online?: boolean;
}

// A failed follow-up cannot tell us whether an earlier write reached the server.
export function stopStillNeeded(previous: boolean, error: string | null): boolean {
  return error === 'no_answer' || (previous && error !== null && error !== 'conflict');
}

export function fillCopy(template: string, vars: Record<string, string>): string {
  return template.replace(/\{(\w+)\}/g, (_, key: string) => vars[key] ?? `{${key}}`);
}

export function shareFiveLines(from: string, to: string): string[] {
  return SHARE_COPY.sheet.five_lines.map((line) => fillCopy(line, { from, to }));
}

export function sharedWithLine(audience: Audience | null, bucketNames: Map<string, string> = new Map()): string {
  const label = audience ? audienceLabel(audience, bucketNames) : 'Only us';
  return fillCopy(SHARE_COPY.list.shared_with, { audience: label });
}

export function readersNoneNote(from: string, to: string): string {
  return fillCopy(SHARE_COPY.sheet.readers_none, { from, to });
}

export function stopBody(from: string, to: string): string {
  return fillCopy(SHARE_COPY.stop.body, { from, to });
}

export function offlineStopNote(to: string): string {
  return fillCopy(SHARE_COPY.errors.offline_stop, { to });
}

export function archiveShareNote(from: string): string {
  return fillCopy(SHARE_COPY.companions.archive_note, { from });
}

/** One-to-one remap in effect (not reversed, started, no end date, recreated/replaced, past=heirs). */
export function oneToOneRemap(r: RecordedRemap, now = Date.now()): { from: string; to: string } | null {
  if (r.reversed || r.until_at !== null || r.effective_at > now || r.entries.length !== 1) return null;
  const e = r.entries[0];
  if (e.mode !== 'recreated' && e.mode !== 'replaced') return null;
  if (e.past !== 'heirs') return null;
  if (e.from.length !== 1 || e.to.length !== 1 || e.from[0] === e.to[0]) return null;
  return { from: e.from[0], to: e.to[0] };
}

/** A13 / M4: archive note only when this device's lineage has a one-to-one remap in effect naming the member. */
export function archiveRemapShareNote(
  remaps: RecordedRemap[],
  memberId: string,
  name: string,
  now = Date.now(),
): string | null {
  const hit = remaps.some((r) => {
    const pair = oneToOneRemap(r, now);
    return pair !== null && (pair.from === memberId || pair.to === memberId);
  });
  return hit ? archiveShareNote(name) : null;
}

/** A13: preview note only for a settled one-to-one remap with no end date and past=heirs. */
export function isOneToOnePreview(p: Preview): boolean {
  if (!p.settled || p.bounded !== null || p.members.length !== 1) return false;
  const m = p.members[0];
  if (m.mode !== 'recreated' && m.mode !== 'replaced') return false;
  if (m.past !== 'heirs') return false;
  return m.from.length === 1 && m.to.length === 1 && m.from[0] !== m.to[0];
}

function resolveDeps(deps?: ShareApiDeps) {
  return {
    fetchFn: deps?.fetch ?? apiFetch,
    base: deps?.base ?? apiBase(),
    session: deps?.session ?? (sync.device?.session ?? ''),
    online: deps?.online ?? (sync.status === 'live'),
  };
}

function authHeaders(session: string): Record<string, string> {
  return {
    'content-type': 'application/json',
    authorization: `Bearer ${session}`,
  };
}

async function parseJsonSafe(response: Response): Promise<Record<string, unknown> | null> {
  try {
    const text = await response.text();
    if (!text) return {};
    const parsed = JSON.parse(text);
    return parsed && typeof parsed === 'object' && !Array.isArray(parsed)
      ? (parsed as Record<string, unknown>)
      : null;
  } catch {
    return null;
  }
}

function errorOf(body: Record<string, unknown> | null): { code?: string; message?: string } {
  const err = body?.error;
  if (err && typeof err === 'object' && !Array.isArray(err)) {
    const e = err as Record<string, unknown>;
    return {
      code: typeof e.code === 'string' ? e.code : undefined,
      message: typeof e.message === 'string' ? e.message : undefined,
    };
  }
  return {};
}

/** `GET /remaps/sharing` (M6: asked once when the Remap page opens). */
export async function fetchRemapSharing(deps?: ShareApiDeps): Promise<ShareApiResult<ShareListResponse>> {
  const { fetchFn, base, session, online } = resolveDeps(deps);
  if (!online) return { ok: false, kind: 'offline', message: SHARE_COPY.errors.offline_share };
  try {
    const response = await fetchFn(`${base}/remaps/sharing`, {
      method: 'GET',
      headers: authHeaders(session),
    });
    const body = await parseJsonSafe(response);
    if (!response.ok) {
      const { code, message } = errorOf(body);
      return { ok: false, kind: 'error', status: response.status, code, message: message ?? `HTTP ${response.status}` };
    }
    if (!body || (body.mode !== 'on' && body.mode !== 'off') || !Array.isArray(body.items)) {
      return { ok: false, kind: 'no_answer', message: SHARE_COPY.errors.no_answer };
    }
    return { ok: true, data: body as unknown as ShareListResponse };
  } catch {
    return { ok: false, kind: 'no_answer', message: SHARE_COPY.errors.no_answer };
  }
}

/** `PUT /remaps/{id}/sharing` (A3/A4: sends `expect` and `audience`). */
export async function putRemapSharing(
  remapId: string,
  expect: string,
  audience: Audience,
  deps?: ShareApiDeps,
): Promise<ShareApiResult<ShareItem>> {
  const { fetchFn, base, session, online } = resolveDeps(deps);
  if (!online) return { ok: false, kind: 'offline', message: SHARE_COPY.errors.offline_share };
  try {
    const response = await fetchFn(`${base}/remaps/${encodeURIComponent(remapId)}/sharing`, {
      method: 'PUT',
      headers: authHeaders(session),
      body: JSON.stringify({ expect, audience }),
    });
    const body = await parseJsonSafe(response);
    if (!response.ok) {
      const { code, message } = errorOf(body);
      if (response.status === 409 && body?.item && typeof body.item === 'object') {
        return {
          ok: false,
          kind: 'conflict',
          status: 409,
          code: code ?? 'sharing_changed',
          message: message ?? 'This was changed on another device. Here is how it is now.',
          item: body.item as ShareItem,
        };
      }
      if (response.status >= 500 && response.status !== 503 && !message) {
        return { ok: false, kind: 'no_answer', status: response.status, message: SHARE_COPY.errors.no_answer };
      }
      return { ok: false, kind: 'error', status: response.status, code, message: message ?? `HTTP ${response.status}` };
    }
    if (!body || typeof body.remap_id !== 'string') {
      return { ok: false, kind: 'no_answer', message: SHARE_COPY.errors.no_answer };
    }
    return { ok: true, data: body as unknown as ShareItem };
  } catch {
    return { ok: false, kind: 'no_answer', message: SHARE_COPY.errors.no_answer };
  }
}

/** `DELETE /remaps/{id}/sharing` (A3: no `expect`; Stop always wins). */
export async function deleteRemapSharing(
  remapId: string,
  toName: string,
  deps?: ShareApiDeps,
): Promise<ShareApiResult<ShareItem>> {
  const { fetchFn, base, session, online } = resolveDeps(deps);
  if (!online) return { ok: false, kind: 'offline', message: offlineStopNote(toName) };
  try {
    const response = await fetchFn(`${base}/remaps/${encodeURIComponent(remapId)}/sharing`, {
      method: 'DELETE',
      headers: authHeaders(session),
    });
    const body = await parseJsonSafe(response);
    if (!response.ok) {
      const { code, message } = errorOf(body);
      if (response.status >= 500 && !message) {
        return { ok: false, kind: 'no_answer', status: response.status, message: SHARE_COPY.errors.no_answer };
      }
      return { ok: false, kind: 'error', status: response.status, code, message: message ?? `HTTP ${response.status}` };
    }
    if (!body || typeof body.remap_id !== 'string') {
      return { ok: false, kind: 'no_answer', message: SHARE_COPY.errors.no_answer };
    }
    return { ok: true, data: body as unknown as ShareItem };
  } catch {
    return { ok: false, kind: 'no_answer', message: SHARE_COPY.errors.no_answer };
  }
}
