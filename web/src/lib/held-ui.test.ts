// Waiting for you, badge and notification (IDENTITY §8.5; slice S2W): fixture conformance against
// `fixtures/identity/held/ui_cards.json`, cold offline start (H4/H5), cap-off inertness (E8),
// badge + notification integration with `inbox.ts`, two-device convergence, and D-443 choke-point check.
import { readFileSync, readdirSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { afterEach, describe, expect, it, vi } from 'vitest';
import * as ui from './held-ui';
import { heldBadge, heldFrontBanner, heldNotification } from './held-ui';
import { HeldDesk, type HeldApp } from './held-desk';
import { waitingRemapsLine } from './remap';
import { needsYou, unread, visible, withHeldWaiting } from './inbox';
import type { HeldItem, HeldOp, HeldView, SyncClient } from './sync/client';
import { browser, device, seededBrowser, settle, SPACE, tab, wasmBytes } from './sync/browser.test.kit';

interface PressSpec {
  press: string;
  op_id?: string;
  choice?: number;
  confirm?: [string, string];
  sheet?: { title: string; choices: string[]; lines: string[] };
  toast?: string;
  ops?: unknown[];
}

interface UiCardCase {
  name: string;
  why: string;
  input: {
    view: HeldView;
    names: Record<string, string>;
    devices: Record<string, string>;
    dates: Record<string, string>;
    status: string;
    can_erase: string[];
    op_ids: string[];
    repeat?: { times: number; item: HeldItem; op: HeldOp };
  };
  expect: {
    badge: string | null;
    badge_label: string | null;
    front_banner: string | null;
    notification: string | null;
    remap_banner?: string | null;
    empty?: string | null;
    banners?: string[];
    bulk?: { apply_all: boolean; note: string | null; discard_all: boolean } | null;
    groups?: {
      device: string;
      apply: string | null;
      cards: { op_id: string; reasons: string[]; actions: string[]; more: string[]; disabled: boolean }[];
    }[];
    presses: PressSpec[];
  };
}

function expandView(input: UiCardCase['input']): HeldView {
  const view = structuredClone(input.view);
  if (input.repeat) {
    for (let n = 1; n <= input.repeat.times; n++) {
      const replace = <T>(v: T): T => JSON.parse(JSON.stringify(v).replaceAll('sw-n', `sw-${n}`)) as T;
      const item = replace(input.repeat.item);
      const op = replace(input.repeat.op);
      view.items.push(item);
      view.outcomes[op.id] = { state: 'waiting' };
      view.ops[op.id] = op;
    }
    view.items.sort((a, b) => (a.item_id < b.item_id ? -1 : a.item_id > b.item_id ? 1 : 0));
  }
  return view;
}

const fixturePath = new URL('../../../fixtures/identity/held/ui_cards.json', import.meta.url);
const fixture = JSON.parse(readFileSync(fixturePath, 'utf8')) as { cases: UiCardCase[] };

function heldUi(input: {
  accountId: string; view: HeldView | null; status: string; isLeader?: boolean; names: Record<string,string>;
  devices: Record<string,string>; formatDate(ms: number): string; canErase(id: string): boolean;
}) {
  const { view, names, formatDate } = input;
  const words = { name: (id: string) => names[id] ?? 'Someone', subject: (_: string, id: string) => names[id],
    layer: String, front: () => null, devices: new Map(Object.entries(input.devices)), me: undefined, date: formatDate, time: String };
  const s = ui.section(view, words, new Set(view?.items.map(i => i.item_id).filter(input.canErase)));
  return { ...s, section: s, words, badge: heldBadge(view)?.badge ?? null, badge_label: heldBadge(view)?.label ?? null,
    front_banner: heldFrontBanner(view), notification: ui.notification(view, words), remap_banner: waitingRemapsLine(view),
    bulk: s.bulk && { apply_all: s.bulk.applyAll, note: s.bulk.note, discard_all: true },
    groups: s.groups.map(g => ({ ...g, cards: g.cards.map(c => ({ ...c, op_id: c.id, actions: ui.actions(c), more: ui.more(c) })) })) };
}
const shouldShowWaitingSection = (view: HeldView | null, linked: boolean) =>
  ui.appears(heldUi({ view, names: {}, devices: {}, formatDate: String, accountId: '', status: '', canErase: () => false }).section, linked);

describe('web_held_ui_cards_fixture_conformance', () => {
  it('loads all 25 ui_cards fixture cases', () => {
    expect(fixture.cases.length).toBeGreaterThanOrEqual(25);
  });

  for (const c of fixture.cases) {
    it(c.name, () => {
      const view = expandView(c.input);
      const erasable = new Set(c.input.can_erase);
      const model = heldUi({
        accountId: 'acct',
        view,
        status: c.input.status,
        isLeader: true,
        names: c.input.names,
        devices: c.input.devices,
        formatDate: (ms) => c.input.dates[String(ms)] ?? String(ms),
        canErase: (id) => erasable.has(id),
      });

      expect(model.badge, `${c.why}: badge`).toBe(c.expect.badge);
      expect(model.badge_label, `${c.why}: badge_label`).toBe(c.expect.badge_label);
      expect(model.front_banner, `${c.why}: front_banner`).toBe(c.expect.front_banner);
      expect(model.notification, `${c.why}: notification`).toBe(c.expect.notification);
      if (c.expect.remap_banner !== undefined) {
        expect(model.remap_banner, `${c.why}: remap_banner`).toBe(c.expect.remap_banner);
      }
      if (c.expect.empty !== undefined) {
        expect(model.empty, `${c.why}: empty`).toBe(c.expect.empty);
      }
      if (c.expect.banners !== undefined) {
        expect(model.banners, `${c.why}: banners`).toEqual(c.expect.banners);
      }
      if (c.expect.bulk !== undefined) {
        expect(model.bulk, `${c.why}: bulk`).toEqual(c.expect.bulk);
      }
      if (c.expect.groups !== undefined) {
        const gotGroups = model.groups.map((g) => ({
          device: g.device,
          apply: g.apply,
          cards: g.cards.map((card) => ({
            op_id: card.op_id,
            reasons: card.reasons,
            actions: card.actions,
            more: card.more,
            disabled: card.disabled,
            ...(card.deleting && { deleting: true }), ...(card.problem && { problem: card.problem }),
          })),
        }));
        expect(gotGroups, `${c.why}: groups`).toEqual(c.expect.groups);
      }

      for (const press of c.expect.presses) {
        const ids = [...c.input.op_ids];
        const nextId = () => {
          const id = ids.shift();
          if (!id) throw new Error('out of op_ids');
          return id;
        };

        const batch = vi.fn(), unit = vi.fn();
        const desk = new HeldDesk({ account: 'acct', view: () => view, words: () => model.words,
          reach: () => ({ live: c.input.status === 'live', leader: true }), remapTimes: () => [], canErase: id => erasable.has(id),
          newId: nextId, batch, unit, refused: () => [], taken: async () => false, configured: () => true });
        desk.show(view);
        const cards = ui.cardsOf(desk.screen.section);
        const card = cards.find(x => x.id === press.op_id) ?? null;
        const group = desk.screen.section?.groups.find(g => g.apply === press.press);
        desk.press(press.press, card, card ? [card] : group?.cards ?? cards);
        const ask = desk.screen.ask;
        if (press.sheet) {
          expect(ask?.kind === 'aside' && ask.question).toEqual(press.sheet);
          if (ask?.kind === 'aside') desk.choose({ ...ask, release: press.choice === 1 });
        } else if (press.press === ui.SET_ASIDE) expect(ask).toBeNull();
        if (press.confirm) {
          expect(ask?.kind).toBe(card ? 'upTo' : 'discardAll');
          const q = card ? ui.upToAsk(card) : ui.DISCARD_ASK;
          expect([q.title, ...q.lines]).toEqual(press.confirm);
        }
        if (ask) desk.confirm();
        expect((press.press === ui.UP_TO ? unit : batch).mock.calls).toEqual([[press.ops]]);
        if (press.press === ui.UP_TO && card) {
          const upTo = Array.from({ length: 64 }, () => card.upTo[0]);
          expect(() => ui.upToOps('acct', { ...card, upTo }, nextId)).toThrow('Too many switches to move to Trash in one go.');
        }
        if (press.toast !== undefined) expect(desk.screen.said).toBe(press.toast);
      }
    });
  }
});

describe('web_held_badge_and_notification', () => {
  it('computes badge, front banner, notification and inbox Needs you row with no private member text', () => {
    const view: HeldView = {
      on: true,
      checking: false,
      settling: false,
      quarantined: false,
      paused: false,
      waiting_remaps: 1,
      items: [{
        item_id: 'held:rm-1', op_id: 'rm-1', kind: 'remap.create', front_id: null, reason: 'late',
        detail: ['rm-0'], decided_by: 'rm-1', at_ingest: true, resolution: null, resolution_op: null, by: [],
      }],
      outcomes: { 'rm-1': { state: 'waiting' } },
      ops: {
        'rm-1': {
          id: 'rm-1', kind: 'remap.create', entity_id: 'r1', device_id: 'phone', at: 3000,
          payload: { entries: [{ from: ['secret-member'], to: ['secret-heir'], mode: 'replaced' }] },
        },
      },
    };
    const devices = { phone: 'Pixel 8' };

    expect(heldBadge(view)).toEqual({ count: 1, badge: '1', label: 'Fronting, 1 waiting for you' });
    expect(heldFrontBanner(view)).toBe('1 change waiting for you');

    const notif = heldNotification(view, devices);
    expect(notif).toEqual({ title: '1 change from Pixel 8 is waiting for you', at: 3000 });
    expect(notif!.title).not.toContain('secret-member');
    expect(notif!.title).not.toContain('secret-heir');

    const rows = needsYou([], [], [], false, () => undefined, 5000, () => null, notif);
    expect(rows).toHaveLength(1);
    expect(rows[0].untimed).toBe(true);
    expect(rows[0]).toMatchObject({
      id: 'held_waiting',
      kind: 'held_waiting',
      category: 'system',
      title: '1 change from Pixel 8 is waiting for you',
      needsYou: true,
    });
    expect(unread(rows, { until: 999999, ids: [] }, null)).toBe(1);

    // withHeldWaiting replaces or removes cleanly
    const merged = withHeldWaiting(rows, { title: '2 changes are waiting for you', at: 4000 });
    expect(visible(merged, 'all', null)).toHaveLength(1);
    expect(merged[0].title).toBe('2 changes are waiting for you');
    expect(withHeldWaiting(merged, null)).toEqual([]);
  });

  it('keeps section hidden for checking alone unless deep-linked', () => {
    const checkingOnly: HeldView = {
      on: true, checking: true, settling: true, quarantined: false, paused: false,
      waiting_remaps: 0, items: [], outcomes: {}, ops: {},
    };
    expect(shouldShowWaitingSection(checkingOnly, false)).toBe(false);
    expect(shouldShowWaitingSection(checkingOnly, true)).toBe(true);
    expect(shouldShowWaitingSection({ ...checkingOnly, quarantined: true }, false)).toBe(true);
  });

  it('builds single-op and multi-op erase units with entity_id null', () => {
    const one = ui.eraseOps('acct', { erase: ['held:rm-1'] } as ui.HeldCard, () => 'op-1');
    expect(one).toEqual([{ id: 'op-1', kind: 'front.review_resolve', scope: 'account:acct', entity_id: null, payload: { review_id: 'held:rm-1', resolution: 'erase' } }]);
    let n = 0;
    const two = ui.eraseOps('acct', { erase: ['held:sw-1', 'held:sw-1#lineage'] } as ui.HeldCard, () => `op-${++n}`);
    expect(two).toHaveLength(2);
    expect(two.every((o) => o.entity_id === null)).toBe(true);
  });
});

describe('cap_off_no_badge_section_or_banner', () => {
  afterEach(() => {
    vi.useRealTimers();
    vi.unstubAllGlobals();
    vi.restoreAllMocks();
    vi.resetModules();
  });

  it('shows no badge, banner, notification or waiting section when held review cap is off', async () => {
    vi.useFakeTimers({ now: 1_800_000_000_000 });
    browser();
    vi.spyOn(console, 'warn').mockImplementation(() => {});

    const { idb } = await seededBrowser();
    const a = (await tab('A', idb)) as unknown as SyncClient;
    await a.start();
    await settle();

    const view = a.heldView();
    expect(view).not.toBeNull();
    expect(view!.on).toBe(false);
    expect(heldBadge(view)).toBeNull();
    expect(heldFrontBanner(view)).toBeNull();
    expect(heldNotification(view, {})).toBeNull();
    expect(shouldShowWaitingSection(view, false)).toBe(false);
    expect(shouldShowWaitingSection(view, true)).toBe(false);

    const model = heldUi({
      accountId: a.accountId,
      view,
      status: a.status,
      isLeader: a.isLeader,
      names: {},
      devices: {},
      formatDate: (ms) => String(ms),
      canErase: (id) => a.canEraseHeld(id),
    });
    expect(model.badge).toBeNull();
    expect(model.front_banner).toBeNull();
    expect(model.notification).toBeNull();
    expect(model.remap_banner).toBeNull();
    expect(model.empty).toBeNull();
    expect(model.banners).toEqual([]);
    expect(model.groups).toEqual([]);
  });
});

describe('cold_offline_start_shows_waiting', () => {
  afterEach(() => {
    vi.useRealTimers();
    vi.unstubAllGlobals();
    vi.restoreAllMocks();
    vi.resetModules();
  });

  it('shows waiting cards, badge, banner and checking line after a cold offline start', async () => {
    vi.useFakeTimers({ now: 1_800_000_000_000 });
    browser();
    vi.spyOn(console, 'warn').mockImplementation(() => {});

    const id = (n: number) => `0190a000-0000-7000-8000-000000000${n.toString(16).padStart(3, '0')}`;
    const [ACCT, KIT, MOSS, KB, ON_OP, RM0, RM1, R0, R1, E1] = [
      id(0xacc), id(0x101), id(0x102), id(0x103), id(0x201), id(0x202), id(0x203), id(0x301), id(0x302), id(0x401),
    ];
    const acctScope = `account:${ACCT}`;

    const { idb } = await seededBrowser();
    idb.seed('kv', { ...device, account_id: ACCT }, 'device');
    idb.seed('ops', {
      id: ON_OP, kind: 'pref.set', v: 1, scope: acctScope, entity_id: null,
      hlc: '0000000003e8-0000-00000001', device_at: 1000, seq: 1, seen_seq: 0,
      account_id: ACCT, device_id: 'pc', occurred_at: 1000, received_at: 1000,
      payload: { device: '', key: 'identity.holds_on', value: true },
    });
    idb.seed('ops', {
      id: RM0, kind: 'remap.create', v: 1, scope: acctScope, entity_id: R0,
      hlc: '0000000007d0-0000-00000001', device_at: 2000, seq: 2, seen_seq: 1,
      account_id: ACCT, device_id: 'tablet', occurred_at: 2000, received_at: 2000,
      payload: {
        effective_at: 1000, scope: 'partial', visibility: { mode: 'private' }, companion_ids: [],
        entries: [{ id: E1, from: [KIT], to: [MOSS], mode: 'replaced', past: 'heirs', counts: 'merged', handles: 'keep' }],
      },
    });
    idb.seed('ops', {
      id: RM1, kind: 'remap.create', v: 1, scope: acctScope, entity_id: R1,
      hlc: '000000000bb8-0000-00000002', device_at: 3000, seq: 3, seen_seq: 1,
      account_id: ACCT, device_id: 'phone', occurred_at: 3000, received_at: 3000,
      payload: {
        effective_at: 1000, scope: 'partial', visibility: { mode: 'private' }, companion_ids: [],
        entries: [{ id: E1, from: [KIT], to: [KB], mode: 'replaced', past: 'heirs', counts: 'merged', handles: 'keep' }],
      },
    });
    idb.seed('kv', {
      epoch: 'e1',
      cursors: { [SPACE]: 3, [acctScope]: 3 },
      scopes: [SPACE, acctScope],
      local_order: [],
      rejected: {},
      restoring: [],
      account: ACCT,
      held_sync: {
        epoch: 'e1',
        adopted: {
          account_id: ACCT,
          epoch: 'e1',
          covered: 3,
          evidence: {
            t_held_op: ON_OP,
            t_held: 1,
            t_held_unproven: false,
            quarantined: false,
            items: {
              [`held:${RM1}`]: {
                op_id: RM1, kind: 'remap.create', front_id: null, reason: 'late',
                detail: [RM0], decided_by: RM1,
              },
            },
            judged: {},
            before: [],
            ever_won: [],
            unproven_ranges: [],
            through_seq: 3,
          },
          purged: [],
          erased: [],
        },
      },
    }, 'meta');

    // Cold offline start: no welcome frame arrives, so mayWriteCapability('ident3') is false.
    const a = (await tab('A', idb)) as unknown as SyncClient;
    await a.start();
    await settle(12);

    expect(a.mayWriteCapability('ident3')).toBe(false);
    const view = a.heldView();
    expect(view?.on).toBe(true);
    expect(view?.checking).toBe(true);
    expect(view?.waiting_remaps).toBe(1);
    expect(shouldShowWaitingSection(view, false)).toBe(true);

    const model = heldUi({
      accountId: ACCT,
      view,
      status: 'offline',
      isLeader: a.isLeader,
      names: { [KIT]: 'Kit', [MOSS]: 'Moss', [KB]: 'Kb' },
      devices: { phone: 'Phone', tablet: 'Tablet' },
      formatDate: () => '3 Nov',
      canErase: (itemId) => a.canEraseHeld(itemId),
    });
    expect(model.badge).toBe('1');
    expect(model.front_banner).toBe('1 change waiting for you');
    expect(model.notification).toBe('1 change from Phone is waiting for you');
    expect(model.banners).toEqual(['Checking held changes. Some may not be listed yet.']);
    expect(model.groups).toHaveLength(1);
    expect(model.groups[0].cards[0].op_id).toBe(RM1);
    expect(model.groups[0].cards[0].reasons).toEqual(['Sent offline at the same time as another remap touching Kit.']);
    // Delete forever is not offered offline
    expect(model.groups[0].cards[0].more).toEqual([]);
  });
});

describe('two_devices_answering_differently_converge', () => {
  afterEach(() => {
    vi.resetModules();
  });

  it('converges to the same outcome on both devices when A applies and B discards later', async () => {
    const { loadCore } = await import('./core/index');
    await loadCore(wasmBytes);
    const { WebReplica } = await import('./core/pkg/chorus_wasm.js');

    const id = (n: number) => `0190a000-0000-7000-8000-000000000${n.toString(16).padStart(3, '0')}`;
    const [ACCT, KIT, MOSS, KB, ON_OP, RM0, RM1, R0, R1, E1, RES_A, RES_B] = [
      id(0xacc), id(0x101), id(0x102), id(0x103), id(0x201), id(0x202), id(0x203), id(0x301), id(0x302), id(0x401), id(0x501), id(0x502),
    ];
    const acctScope = `account:${ACCT}`;

    const baseOps = [
      {
        id: ON_OP, kind: 'pref.set', v: 1, scope: acctScope, entity_id: null,
        hlc: '0000000003e8-0000-00000001', device_at: 1000, seq: 1, seen_seq: 0,
        account_id: ACCT, device_id: 'pc', occurred_at: 1000, received_at: 1000,
        payload: { device: '', key: 'identity.holds_on', value: true },
      },
      {
        id: RM0, kind: 'remap.create', v: 1, scope: acctScope, entity_id: R0,
        hlc: '0000000007d0-0000-00000001', device_at: 2000, seq: 2, seen_seq: 1,
        account_id: ACCT, device_id: 'tablet', occurred_at: 2000, received_at: 2000,
        payload: {
          effective_at: 1000, scope: 'partial', visibility: { mode: 'private' }, companion_ids: [],
          entries: [{ id: E1, from: [KIT], to: [MOSS], mode: 'replaced', past: 'heirs', counts: 'merged', handles: 'keep' }],
        },
      },
      {
        id: RM1, kind: 'remap.create', v: 1, scope: acctScope, entity_id: R1,
        hlc: '000000000bb8-0000-00000002', device_at: 3000, seq: 3, seen_seq: 1,
        account_id: ACCT, device_id: 'phone', occurred_at: 3000, received_at: 3000,
        payload: {
          effective_at: 1000, scope: 'partial', visibility: { mode: 'private' }, companion_ids: [],
          entries: [{ id: E1, from: [KIT], to: [KB], mode: 'replaced', past: 'heirs', counts: 'merged', handles: 'keep' }],
        },
      },
    ];

    const evidenceSnapshot = (covered: number) => ({
      account_id: ACCT,
      epoch: 'e1',
      covered,
      evidence: {
        t_held_op: ON_OP,
        t_held: 1,
        t_held_unproven: false,
        quarantined: false,
        items: {
          [`held:${RM1}`]: {
            op_id: RM1, kind: 'remap.create', front_id: null, reason: 'late',
            detail: [RM0], decided_by: RM1,
          },
        },
        judged: {},
        before: [],
        ever_won: [],
        unproven_ranges: [],
        through_seq: covered,
      },
      purged: [],
      erased: [],
    });

    const openDevice = (dev: string, node: number) => {
      const meta = JSON.stringify({
        epoch: 'e1',
        cursors: { [acctScope]: 3 },
        scopes: [acctScope],
        local_order: [],
        rejected: {},
        restoring: [],
        account: ACCT,
        held_sync: { epoch: 'e1', adopted: evidenceSnapshot(3) },
      });
      const r = WebReplica.begin(dev, node, meta, '');
      r.addRecords(JSON.stringify(baseOps));
      while (!r.indexStep(10_000)) { /* finish */ }
      r.adopt('');
      return r;
    };

    const devA = openDevice('dev-a', 1);
    const devB = openDevice('dev-b', 2);

    const viewA0 = JSON.parse(devA.heldView()) as HeldView;
    const viewB0 = JSON.parse(devB.heldView()) as HeldView;
    expect(viewA0.outcomes[RM1]?.state).toBe('waiting');
    expect(viewB0.outcomes[RM1]?.state).toBe('waiting');

    // Device A presses Apply at t=4000; Device B presses Set aside (discard) at t=5000.
    const modelA0 = heldUi({
      accountId: ACCT, view: viewA0, status: 'live', names: { [KIT]: 'Kit' }, devices: { phone: 'Phone' },
      formatDate: () => '3 Nov', canErase: () => false,
    });
    const modelB0 = heldUi({
      accountId: ACCT, view: viewB0, status: 'live', names: { [KIT]: 'Kit' }, devices: { phone: 'Phone' },
      formatDate: () => '3 Nov', canErase: () => false,
    });
    const applyBatch = { ops: ui.applyOps(ACCT, [modelA0.groups[0].cards[0]], () => RES_A) };
    const discardBatch = { ops: ui.asideOps(ACCT, [modelB0.groups[0].cards[0]], () => RES_B) };

    devA.createBatch(JSON.stringify(applyBatch.ops), JSON.stringify({ now: 4000, tz_offset_min: 0 }));
    devB.createBatch(JSON.stringify(discardBatch.ops), JSON.stringify({ now: 5000, tz_offset_min: 0 }));

    // Locally before sync, A sees applied and B sees trash.
    expect((JSON.parse(devA.heldView()) as HeldView).outcomes[RM1]?.state).toBe('applied');
    expect((JSON.parse(devB.heldView()) as HeldView).outcomes[RM1]?.state).toBe('trash');

    // Server orders both resolutions (seq 4 and seq 5) and delivers them to both devices.
    const syncedResolutions = [
      {
        id: RES_A, kind: 'front.review_resolve', v: 2, scope: acctScope, entity_id: null,
        hlc: '000000000fa0-0000-00000001', device_at: 4000, seq: 4, seen_seq: 3,
        account_id: ACCT, device_id: 'dev-a', occurred_at: 4000, received_at: 4000,
        payload: applyBatch.ops[0].payload,
      },
      {
        id: RES_B, kind: 'front.review_resolve', v: 2, scope: acctScope, entity_id: null,
        hlc: '000000001388-0000-00000002', device_at: 5000, seq: 5, seen_seq: 3,
        account_id: ACCT, device_id: 'dev-b', occurred_at: 5000, received_at: 5000,
        payload: discardBatch.ops[0].payload,
      },
    ];

    const reloadSynced = (dev: string, node: number, ops: unknown[]) => {
      const meta = JSON.stringify({
        epoch: 'e1',
        cursors: { [acctScope]: 5 },
        scopes: [acctScope],
        local_order: [],
        rejected: {},
        restoring: [],
        account: ACCT,
        held_sync: { epoch: 'e1', adopted: evidenceSnapshot(5) },
      });
      const r = WebReplica.begin(dev, node, meta, '');
      r.addRecords(JSON.stringify(ops));
      while (!r.indexStep(10_000)) { /* finish */ }
      r.adopt('');
      return r;
    };

    const syncedA = reloadSynced('dev-a', 1, [...baseOps, ...syncedResolutions]);
    const syncedB = reloadSynced('dev-b', 2, [...baseOps, syncedResolutions[1], syncedResolutions[0]]);

    const finalA = JSON.parse(syncedA.heldView()) as HeldView;
    const finalB = JSON.parse(syncedB.heldView()) as HeldView;
    // Later LWW resolution (B's discard at 5000) wins on BOTH devices regardless of arrival order.
    expect(finalA.outcomes[RM1]).toEqual({ state: 'trash' });
    expect(finalB.outcomes[RM1]).toEqual(finalA.outcomes[RM1]);
    expect(finalA.waiting_remaps).toBe(0);
    expect(finalB.waiting_remaps).toBe(0);

    devA.free();
    devB.free();
    syncedA.free();
    syncedB.free();
  });
});

// D-443 choke-point scan: every web UI answer about held-change reasons, badge, banners or
// resolutions goes through `held-ui.ts` (never re-derived in Svelte components).
describe('held-ui D-443 choke point', () => {
  const ALLOWED = new Set([
    'held-ui.ts',
    'held-badge.ts',
    'held-watch.ts',
    'held-place.ts',
    'held-app.ts',
    'sync-issues.ts',
    'sync/client.ts',
    'ui/WaitingForYou.svelte',
    'ui/History.svelte',
    'ui/Fronting.svelte',
    'ui/Notifications.svelte',
    'ui/RemapList.svelte',
    'ui/RemapSheet.svelte',
    'ui/settings/SyncIssuesPage.svelte',
    'inbox-state.svelte.ts',
    'App.svelte',
  ]);
  const HELD_RULES = /\bheldView\(|['"`]held:|['"`]front\.review_resolve['"`]/;
  const SECOND_RULE = /\boutcomes\s*(?:\?\.|!)?\s*\[|\bObject\s*\.\s*\w+\(\s*[\w.?!]*\boutcomes\b|\b\.reason\s*===\s*['"`](late|lineage|restored|unsettled|locked)['"`]|\bcanEraseHeld\(/;

  it('recognizes planted bypasses', () => {
    for (const bypass of ['view.outcomes[id]', "view.outcomes?.[id]?.state === 'waiting'", 'held.view?.outcomes?.[ id ]', 'view.outcomes![id]',
      'Object.keys(view.outcomes)', 'Object.entries(held.view?.outcomes ?? {})', 'Object.values(view!.outcomes).length']) {
      expect(SECOND_RULE.test(bypass), bypass).toBe(true);
    }
    // the outcomes of a remap's plan are something else
    expect(SECOND_RULE.test("(done.outcomes ?? []).filter((o) => o.result === 'refused')")).toBe(false);
    expect(HELD_RULES.test("kind: 'front.review_resolve'")).toBe(true);
  });
  it('keeps held outcome/reason rules exclusively in held-ui.ts and client.ts', () => {
    const root = fileURLToPath(new URL('../', import.meta.url));
    const files: string[] = [];
    const walk = (dir: string) => {
      for (const name of readdirSync(dir)) {
        const path = join(dir, name);
        if (statSync(path).isDirectory()) {
          if (!['core', 'testing', 'node_modules'].includes(name)) walk(path);
        } else if (/\.(ts|svelte)$/.test(name) && !/\.test(\.kit)?\.ts$/.test(name)) {
          files.push(path);
        }
      }
    };
    walk(root);

    for (const f of files) {
      const rel = f.slice(root.length).replaceAll('\\', '/').replace(/^lib\//, '');
      const text = readFileSync(f, 'utf8');
      if (SECOND_RULE.test(text)) {
        expect(['held-ui.ts', 'held-badge.ts', 'sync/client.ts', 'held-app.ts'].includes(rel), `unexpected held rule in ${rel}`).toBe(true);
      }
      if (HELD_RULES.test(text) && rel !== 'ui/FrontReview.svelte') {
        expect(ALLOWED.has(rel), `unexpected heldView/review_resolve caller in ${rel}`).toBe(true);
      }
    }
    // Planted-bypass check
    expect(SECOND_RULE.test('if (view.outcomes[id]?.state === "waiting") {}')).toBe(true);
    expect(SECOND_RULE.test('if (item.reason === "lineage") {}')).toBe(true);
  });
});

function setupDesk() {
  const input = fixture.cases.find(c => c.input.can_erase.length && c.expect.groups?.[0].cards[0].actions.includes('Apply'))!.input;
  let view = expandView(input);
  const model = heldUi({ ...input, accountId: 'acct', formatDate: String, canErase: () => true });
  const app = { account: 'acct', view: () => view, words: () => model.words, reach: () => ({ live: true, leader: true }),
    remapTimes: vi.fn(() => []), canErase: vi.fn(() => true), newId: () => 'answer', batch: vi.fn(), unit: vi.fn(),
    refused: vi.fn<() => string[]>(() => []), taken: async () => false, configured: () => true } satisfies HeldApp;
  const desk = new HeldDesk(app);
  desk.show(view);
  const cards = () => ui.cardsOf(desk.screen.section);
  return { app, desk, view, cards, card: cards()[0], show(v: HeldView) { view = v; desk.show(v); } };
}

it('Review reaches the heading once, including a late first answer', () => {
  const { app, view } = setupDesk();
  const desk = new HeldDesk(app);
  desk.linked(1);
  desk.show(view);
  expect(desk.screen.focus).toEqual({ card: null, top: true });
  desk.focused();
  desk.show(view);
  expect(desk.screen.focus).toBeNull();
});
it('does not repeat heavy reads for messages', () => {
  const { desk, view, app } = setupDesk();
  const reads = app.canErase.mock.calls.length;
  desk.show(view);
  expect(app.canErase).toHaveBeenCalledTimes(reads);
  expect(app.remapTimes).toHaveBeenCalledTimes(1);
});
it('Discard all answers only the changes shown when asked, despite another frame', () => {
  const { desk, view, app, card, show } = setupDesk();
  desk.press(ui.DISCARD_ALL, null, [card]);
  show({ ...view, outcomes: { ...view.outcomes, unseen: { state: 'waiting' } },
    ops: { ...view.ops, unseen: { ...view.ops[card.id]!, id: 'unseen' } },
    items: [...view.items, { ...view.items[0], op_id: 'unseen', item_id: 'held:unseen' }] });
  desk.confirm();
  expect(app.batch.mock.calls[0][0].map((o: {payload: {review_id: string}}) => o.payload.review_id)).toEqual(card.items);
});
it('paused keeps Apply and disables Delete forever', () => {
  const { desk, view, cards, show, app } = setupDesk();
  show({ ...view, paused: true });
  const c = cards()[0];
  expect(c.eraseOff && !c.disabled && ui.more(c).includes(ui.ERASE)).toBe(true);
  desk.press(ui.APPLY, c);
  expect(app.batch).toHaveBeenCalledOnce();
  expect(desk.screen.said).toContain('paused');
});
it('does not claim deletion on an unavailable ledger, even after refusal', () => {
  const { desk, view, card, app, show } = setupDesk();
  desk.press(ui.APPLY, card);
  app.refused.mockReturnValue(['already_erased']);
  show({ ...view, quarantined: true });
  expect(desk.screen.error).not.toBe(ui.ERASED_ELSEWHERE);
});
it('waits for proof of deletion and blocks a second press', () => {
  const { desk, view, card, app, show } = setupDesk();
  app.unit.mockImplementation(() => { view.ops[card.id]!.erase = { refused: null }; });
  desk.press(ui.ERASE, card);
  desk.confirm();
  expect(app.unit).toHaveBeenCalledOnce();
  expect(desk.screen.said).toBe(ui.DELETING);
  desk.press(ui.APPLY, card);
  expect(app.batch).not.toHaveBeenCalled();
  show({ ...view, checking: true, outcomes: {} });
  expect(desk.screen.said).not.toBe(ui.DELETED);
  show({ ...view, checking: false, outcomes: {} });
  expect(desk.screen.said).toBe(ui.DELETED);
});
