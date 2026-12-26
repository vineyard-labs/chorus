// What the held-changes screens take from the app: the names in the cards' sentences, and the store (IDENTITY §8.5).
import type { HeldApp } from './held-desk';
import type { HeldWords } from './held-ui';
import { frontLayers, frontList, REMOVED_LAYER } from './front-view';
import { whoKey, whoMap } from './fronting-subjects';
import { remapTimes } from './remap-input';
import { dateText, dateTimeText, memberNames } from './remap-words';
import { sync, type Projection } from './sync/client';
import { answersTaken } from './sync/persist';

export function heldWords(p: Projection): HeldWords {
  const account = sync.accountId;
  // those who were deleted too: a change can name them still
  const names = memberNames(p, account);
  const subjects = whoMap(p);
  const layers = new Map(frontLayers(p, account).map((l) => [l.id, l.name]));
  const fronts = frontList(p, account);
  const name = (id: string) => names.get(id) ?? 'Someone';
  return {
    name,
    subject: (type, id) => (type === 'member' ? name(id) : subjects.get(whoKey(type, id))?.name ?? (type === 'group' ? 'a group' : 'Someone')),
    layer: (id) => layers.get(id) ?? REMOVED_LAYER,
    front: (id) => (fronts.length > 1 ? fronts.find((f) => f.id === id)?.name ?? null : null),
    devices: new Map(Object.entries(p.rows.device ?? {}).map(([id, row]) => [id, String(row.fields.name ?? '')])),
    me: sync.device?.device_id, date: dateText, time: dateTimeText,
  };
}

export function heldApp(words: () => HeldWords): HeldApp {
  return {
    get account() { return sync.accountId; },
    words,
    reach: () => ({ leader: sync.isLeader, live: sync.status === 'live' }),
    view: () => sync.heldView(),
    remapTimes: () => remapTimes(sync),
    canErase: (item) => sync.canEraseHeld(item),
    configured: () => !!sync.projection()?.front_systems?.[sync.accountId],
    batch: (ops) => sync.createBatch(ops),
    unit: (ops) => sync.createUnit(ops),
    refused: (ops) => { const mine = new Set(ops); return sync.syncIssues().filter((i) => mine.has(i.id)).map((i) => i.code); },
    taken: answersTaken,
    newId: () => sync.newId(),
  };
}
