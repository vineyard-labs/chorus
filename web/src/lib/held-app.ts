import type { HeldApp } from './held-desk';
import type { HeldWords } from './held-ui';
import { frontLayers, frontList } from './front-view';
import { whoKey, whoMap } from './fronting-subjects';
import { dateText, dateTimeText, memberNames } from './remap-words';
import { sync, type Projection } from './sync/client';
import { answersTaken } from './sync/persist';

export function heldWords(p: Projection): HeldWords {
  const account = sync.accountId;
  const names = memberNames(p, account);
  const subjects = whoMap(p);
  const layers = new Map(frontLayers(p, account).map(l => [l.id, l.name]));
  const fronts = frontList(p, account);
  return {
    name: id => names.get(id) ?? 'Someone',
    subject: (type, id) => subjects.get(whoKey(type, id))?.name ?? 'Someone',
    layer: id => layers.get(id) ?? 'Fronting',
    front: id => fronts.length > 1 ? fronts.find(f => f.id === id)?.name ?? null : null,
    devices: new Map(Object.entries(p.rows.device ?? {}).map(([id, row]) => [id, String(row.fields.name ?? '')])),
    me: sync.device?.device_id, date: dateText, time: dateTimeText,
  };
}

export function heldApp(words: () => HeldWords): HeldApp {
  return {
    get account() { return sync.accountId; }, words,
    reach: () => ({ leader: sync.isLeader, live: sync.status === 'live' }),
    view: () => sync.heldView(), remapTimes: () => sync.remaps().map(({ id, effective_at }) => ({ id, effective_at })), canErase: id => sync.canEraseHeld(id),
    configured: () => !!sync.projection()?.front_systems?.[sync.accountId],
    batch: ops => sync.createBatch(ops), unit: ops => sync.createUnit(ops),
    newId: () => sync.newId(), taken: answersTaken,
    refused: id => sync.syncIssues().find(issue => issue.id === id)?.code ?? null,
  };
}
