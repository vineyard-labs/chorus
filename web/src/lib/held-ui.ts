// Held-changes UI model and op builders (IDENTITY §8.5; slice S2W; D-443 choke point).
// Core's `heldView` is the single source of truth about what waits; this pure module owns card
// assembly, badge/banner/notification copy, non-erasable explanations, and resolution batches/units.
// Matches `fixtures/identity/held/ui_cards.json` and Android's `HeldUi.kt` word for word.
import { deviceName } from './front-reviews';
import { changeLine, names, type Entry } from './remap';
import type { RemapPlan, RemapPlanEdit } from './remap-input';
import type { HeldChange, HeldItem, HeldOp, HeldView } from './sync/client';

export interface HeldUiInput {
  accountId: string;
  view: HeldView | null;
  status: string;
  isLeader?: boolean;
  names: Record<string, string>;
  devices: Record<string, string>;
  myDeviceId?: string;
  formatDate: (ms: number) => string;
  canErase: (itemId: string) => boolean;
}

export interface HeldDiscardSheet {
  title: string;
  choices: string[];
  lines: string[];
}

export interface HeldCardModel {
  op_id: string;
  op: HeldOp;
  items: HeldItem[];
  reasons: string[];
  actions: ('Apply' | 'Place this change' | 'Set aside')[];
  more: ('Apply up to this remap' | 'Delete forever')[];
  disabled: boolean;
  hasLineage: boolean;
  hasRestored: boolean;
  clashingSwitches: HeldOp[];
  discardSheet: HeldDiscardSheet | null;
  applyUpToConfirm: [string, string] | null;
  eraseItemIds: string[];
}

export interface HeldGroupModel {
  device: string;
  apply: string | null;
  cards: HeldCardModel[];
}

export interface HeldBulkModel {
  apply_all: boolean;
  note: string | null;
  discard_all: boolean;
}

export interface HeldUiModel {
  on: boolean;
  badge: string | null;
  badge_label: string | null;
  front_banner: string | null;
  notification: string | null;
  remap_banner: string | null;
  empty: string | null;
  banners: string[];
  bulk: HeldBulkModel | null;
  groups: HeldGroupModel[];
  discardAllConfirm: [string, string];
}

export interface HeldWriteOp {
  id: string;
  kind: string;
  scope: string;
  entity_id: string | null;
  payload: Record<string, unknown>;
}

export const OFFLINE_SAVED_TOAST = "Saved on this device. Your server checks it when you're online.";
export const CHECKING_BANNER = 'Checking held changes. Some may not be listed yet.';
export const QUARANTINED_BANNER = 'Held changes need a repair on your server. Ask whoever runs it. Your own front history still works here.';
export const PAUSED_BANNER = 'Held changes are paused on your server. What you chose here is saved and sent when it goes on.';
export const DISCARD_ALL_CONFIRM: [string, string] = [
  'Discard all waiting changes?',
  'Keep the last online state and set these aside in Trash?',
];
export const DELETE_FOREVER_CONFIRM: [string, string] = [
  'Delete this unsaved change forever?',
  "This can't be undone. It was never part of your history.",
];

const isOpenItem = (item: HeldItem): boolean => item.resolution === null || item.resolution === 'hold';
const isWholeOpItem = (item: HeldItem): boolean => item.reason !== 'locked';

function waitingOpsOf(view: HeldView | null): HeldOp[] {
  if (!view?.on) return [];
  const out: HeldOp[] = [];
  for (const [opId, outcome] of Object.entries(view.outcomes)) {
    if (outcome?.state === 'waiting' && view.ops[opId]) out.push(view.ops[opId]);
  }
  return out;
}

function deviceLabelOf(
  devices: Record<string, string> | ReadonlyMap<string, string>,
  id: string | null | undefined,
  myDeviceId?: string,
): string {
  const map = devices instanceof Map ? devices : new Map(Object.entries(devices));
  return deviceName(map, id, myDeviceId);
}

/** Fronting tab badge count and accessible label; null when held review is off or 0 wait. */
export function heldBadge(view: HeldView | null): { count: number; badge: string; label: string } | null {
  const count = waitingOpsOf(view).length;
  if (!count) return null;
  return {
    count,
    badge: count > 99 ? '99+' : String(count),
    label: `Fronting, ${count} waiting for you`,
  };
}

/** Compact Fronting screen banner text (followed by `Review ›`); null when off or 0 wait. */
export function heldFrontBanner(view: HeldView | null): string | null {
  const count = waitingOpsOf(view).length;
  if (!count) return null;
  return count === 1 ? '1 change waiting for you' : `${count} changes waiting for you`;
}

/** Notifications › Needs you combined row (no private text or member names); null when off or 0 wait. */
export function heldNotification(
  view: HeldView | null,
  devices: Record<string, string> | ReadonlyMap<string, string>,
  myDeviceId?: string,
): { title: string; at: number } | null {
  const waiting = waitingOpsOf(view);
  if (!waiting.length) return null;
  const labels = new Set(waiting.map((op) => deviceLabelOf(devices, op.device_id, myDeviceId)));
  const count = waiting.length;
  const at = Math.max(...waiting.map((op) => op.at));
  if (labels.size === 1) {
    const [dev] = labels;
    const title = count === 1
      ? `1 change from ${dev} is waiting for you`
      : `${count} changes from ${dev} are waiting for you`;
    return { title, at };
  }
  return { title: `${count} changes are waiting for you`, at };
}

/** Whether History shows the Waiting for you section (S0 amendment: not for `checking` alone). */
export function shouldShowWaitingSection(view: HeldView | null, deepLinked: boolean): boolean {
  if (!view?.on) return false;
  if (deepLinked || view.quarantined || view.paused) return true;
  return waitingOpsOf(view).length > 0;
}

function unique<T>(list: T[]): T[] {
  return [...new Set(list)];
}

function changeMemberIds(change: HeldChange | undefined): string[] {
  if (!change) return [];
  const ids: string[] = [];
  if (Array.isArray(change.entries)) {
    for (const raw of change.entries) {
      const e = raw as { subject_type?: string; subject_id?: string };
      if (e.subject_type === 'member' && typeof e.subject_id === 'string') ids.push(e.subject_id);
    }
  }
  const single = change.entry as { subject_type?: string; subject_id?: string } | undefined;
  if (single?.subject_type === 'member' && typeof single.subject_id === 'string') ids.push(single.subject_id);
  if (change.subject_type === 'member' && typeof change.subject_id === 'string') ids.push(change.subject_id);
  return unique(ids);
}

function remapEntryIds(op: HeldOp): { from: string[]; all: string[] } {
  const entries = Array.isArray(op.payload.entries) ? (op.payload.entries as Entry[]) : [];
  const from: string[] = [];
  const all: string[] = [];
  for (const e of entries) {
    for (const id of e.from ?? []) { from.push(id); all.push(id); }
    for (const id of e.to ?? []) all.push(id);
  }
  return { from: unique(from), all: unique(all) };
}

function switchMemberIds(op: HeldOp): Set<string> {
  const ids = new Set<string>(changeMemberIds(op.change));
  const payloadEntries = op.payload?.entries;
  if (Array.isArray(payloadEntries)) {
    for (const raw of payloadEntries) {
      const e = raw as { subject_type?: string; subject_id?: string };
      if (e.subject_type === 'member' && typeof e.subject_id === 'string') ids.add(e.subject_id);
    }
  }
  return ids;
}

function discardSheetFor(op: HeldOp, hasRestored: boolean): HeldDiscardSheet | null {
  if (op.kind !== 'remap.create') return null;
  const plan = op.payload.plan as RemapPlan | undefined;
  if (!plan || !Array.isArray(plan.edits) || plan.edits.length === 0) return null;
  const unpacked = op.unpacked ?? [];
  if (unpacked.length > 0) {
    return {
      title: 'Set this remap aside?',
      choices: [],
      lines: ['Edits already made stay as they are.'],
    };
  }
  const hasNewMembers = Array.isArray(op.payload.companion_ids) && op.payload.companion_ids.length > 0;
  return {
    title: 'Set this remap aside?',
    choices: ['Keep these edits aside', 'Make these edits anyway'],
    lines: [
      hasNewMembers
        ? "Nothing in this remap's plan is made. New members it created stay."
        : "Nothing in this remap's plan is made.",
      'Archives, handle moves and group changes only. Switches stay as they are.',
    ],
  };
}

/** Build the complete Waiting for you view model from core's `heldView`. */
export function heldUi(input: HeldUiInput): HeldUiModel {
  const { view, status, isLeader = true, formatDate, canErase } = input;
  const nameOf = (id: string) => input.names[id] ?? 'Someone';

  if (!view?.on) {
    return {
      on: false,
      badge: null,
      badge_label: null,
      front_banner: null,
      notification: null,
      remap_banner: null,
      empty: null,
      banners: [],
      bulk: null,
      groups: [],
      discardAllConfirm: DISCARD_ALL_CONFIRM,
    };
  }

  const waitingOps = waitingOpsOf(view);
  const badgeInfo = heldBadge(view);
  const frontBanner = heldFrontBanner(view);
  const notif = heldNotification(view, input.devices, input.myDeviceId);
  const remapBanner = view.waiting_remaps > 0
    ? (view.waiting_remaps === 1 ? '1 remap is waiting for you' : `${view.waiting_remaps} remaps are waiting for you`)
    : null;

  const banners: string[] = [];
  if (view.quarantined) banners.push(QUARANTINED_BANNER);
  if (view.paused) banners.push(PAUSED_BANNER);
  if (view.checking) banners.push(CHECKING_BANNER);

  const empty = waitingOps.length === 0 && !view.checking && !view.quarantined
    ? 'Nothing waiting for you.'
    : null;

  const itemsByOp = new Map<string, HeldItem[]>();
  for (const item of view.items) {
    if (!isOpenItem(item)) continue;
    const list = itemsByOp.get(item.op_id) ?? [];
    list.push(item);
    itemsByOp.set(item.op_id, list);
  }

  const byDevice = new Map<string, HeldOp[]>();
  for (const op of waitingOps) {
    const dev = deviceLabelOf(input.devices, op.device_id, input.myDeviceId);
    const list = byDevice.get(dev) ?? [];
    list.push(op);
    byDevice.set(dev, list);
  }

  // Groups: newest group first (max op.at descending, then device name). Within a group: oldest op first.
  const sortedDevices = [...byDevice.entries()].sort((a, b) => {
    const maxA = Math.max(...a[1].map((o) => o.at));
    const maxB = Math.max(...b[1].map((o) => o.at));
    return maxB - maxA || (a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : 0);
  });

  const groups: HeldGroupModel[] = sortedDevices.map(([device, ops]) => {
    const orderedOps = [...ops].sort((a, b) => a.at - b.at || (a.id < b.id ? -1 : a.id > b.id ? 1 : 0));
    const cards: HeldCardModel[] = orderedOps.map((op) => {
      const openItems = itemsByOp.get(op.id) ?? [];
      const hasLineage = openItems.some((i) => i.reason === 'lineage');
      const hasRestored = openItems.some((i) => i.reason === 'restored');
      const hasLocked = openItems.some((i) => i.reason === 'locked');
      const reasons: string[] = [];
      let clashingSwitches: HeldOp[] = [];

      for (const item of openItems) {
        if (item.reason === 'late') {
          const detailOps = item.detail.map((id) => view.ops[id]).filter((o): o is HeldOp => !!o);
          const remaps = detailOps.filter((d) => d.kind === 'remap.create');
          const switches = detailOps.filter((d) => d.kind !== 'remap.create' && !d.retracted);
          const mine = remapEntryIds(op);

          if (remaps.length) {
            const otherMembers = new Set(remaps.flatMap((r) => remapEntryIds(r).all));
            const touched = mine.all.filter((id) => otherMembers.has(id));
            const list = touched.length ? touched : mine.from;
            reasons.push(`Sent offline at the same time as another remap touching ${names(list.map(nameOf))}.`);
          }
          if (switches.length) {
            clashingSwitches = switches;
            const swMembers = new Set<string>();
            for (const sw of switches) for (const id of switchMemberIds(sw)) swMembers.add(id);
            const named = mine.from.filter((id) => swMembers.has(id));
            const list = named.length ? named : mine.from;
            const effAt = Number(op.payload.effective_at ?? op.at);
            const n = switches.length;
            reasons.push(`Sent offline for ${formatDate(effAt)}, before ${n} ${n === 1 ? 'switch' : 'switches'} naming ${names(list.map(nameOf))}.`);
          }
          if (!remaps.length && !switches.length) {
            reasons.push('Waiting for your review before applying.');
          }
        } else if (item.reason === 'lineage') {
          const heirs = item.heirs ?? {};
          const keys = item.detail;
          if (!keys.length) {
            reasons.push('Waiting for your review before applying.');
          } else {
            const inOrder = changeMemberIds(item.change).filter((id) => id in heirs);
            for (const k of keys) if (!inOrder.includes(k)) inOrder.push(k);
            for (const m of inOrder) {
              const h = heirs[m];
              const mName = nameOf(m);
              if (h.ended) {
                reasons.push(`Recorded as ${mName} after ${mName}'s lineage ended.`);
              } else if (h.ids.length >= 2) {
                reasons.push(`Recorded as ${mName} after ${mName} became ${names(h.ids.map(nameOf))}.`);
              } else {
                reasons.push(`Recorded as ${mName}. Check who this was.`);
              }
            }
          }
        } else if (item.reason === 'restored') {
          reasons.push('Recovered after a restore. Waiting for you to check.');
        } else {
          reasons.push('Waiting for your review before applying.');
        }
      }

      const actions: HeldCardModel['actions'] = hasLineage
        ? ['Place this change', 'Set aside']
        : ['Apply', 'Set aside'];

      const wholeItems = openItems.filter(isWholeOpItem);
      const eraseItemIds = wholeItems.map((i) => i.item_id);
      const erasable =
        !view.quarantined &&
        !view.paused &&
        status === 'live' &&
        isLeader &&
        !hasRestored &&
        !hasLocked &&
        eraseItemIds.length > 0 &&
        eraseItemIds.every((id) => canErase(id));

      const more: HeldCardModel['more'] = [];
      if (!hasRestored && clashingSwitches.length > 0) more.push('Apply up to this remap');
      if (erasable) more.push('Delete forever');

      const applyUpToConfirm: [string, string] | null = clashingSwitches.length > 0
        ? [
            `Apply remap and move ${clashingSwitches.length} ${clashingSwitches.length === 1 ? 'switch' : 'switches'} to Trash?`,
            `You can bring ${clashingSwitches.length === 1 ? 'it' : 'them'} back in Front history, under Saved entries.`,
          ]
        : null;

      return {
        op_id: op.id,
        op,
        items: openItems,
        reasons,
        actions,
        more,
        disabled: view.quarantined,
        hasLineage,
        hasRestored,
        clashingSwitches,
        discardSheet: discardSheetFor(op, hasRestored),
        applyUpToConfirm,
        eraseItemIds,
      };
    });

    const hasApplicable = cards.some((c) => !c.hasLineage);
    const apply = sortedDevices.length >= 2 && hasApplicable && !view.quarantined
      ? `Apply ${device}'s`
      : null;

    return { device, apply, cards };
  });

  let bulk: HeldBulkModel | null = null;
  if (waitingOps.length >= 2) {
    const allCards = groups.flatMap((g) => g.cards);
    const needPlacing = allCards.filter((c) => c.hasLineage).length;
    const applicable = allCards.length - needPlacing;
    bulk = {
      apply_all: applicable > 0 && !view.quarantined,
      note: needPlacing > 0 ? (needPlacing === 1 ? '1 needs placing first.' : `${needPlacing} need placing first.`) : null,
      discard_all: !view.quarantined,
    };
  }

  return {
    on: true,
    badge: badgeInfo?.badge ?? null,
    badge_label: badgeInfo?.label ?? null,
    front_banner: frontBanner,
    notification: notif?.title ?? null,
    remap_banner: remapBanner,
    empty,
    banners,
    bulk,
    groups,
    discardAllConfirm: DISCARD_ALL_CONFIRM,
  };
}

// ─── Resolution op builders ────────────────────────────────────────────────────────────────────

const resolveOp = (accountId: string, reviewId: string, resolution: string, nextId: () => string, extra: Record<string, unknown> = {}): HeldWriteOp => ({
  id: nextId(),
  kind: 'front.review_resolve',
  scope: `account:${accountId}`,
  entity_id: reviewId,
  payload: { review_id: reviewId, resolution, ...extra },
});

const offlineToast = (status: string): string | null => (status === 'live' ? null : OFFLINE_SAVED_TOAST);

export function buildApplyOpOps(accountId: string, card: HeldCardModel, status: string, nextId: () => string): { ops: HeldWriteOp[]; toast: string | null } {
  return {
    ops: card.items.map((item) => resolveOp(accountId, item.item_id, 'apply', nextId)),
    toast: offlineToast(status),
  };
}

export function buildDiscardOpOps(
  accountId: string,
  card: HeldCardModel,
  choice: number,
  status: string,
  nextId: () => string,
): { ops: HeldWriteOp[]; toast: string | null } {
  const release = choice === 1 && card.discardSheet !== null && card.discardSheet.choices.length > 1;
  return {
    ops: card.items.map((item) => {
      const isWhole = !item.item_id.includes('#');
      return resolveOp(accountId, item.item_id, 'discard', nextId, release && isWhole ? { companion_action: 'release' } : {});
    }),
    toast: offlineToast(status),
  };
}

export function buildApplyUpToOps(accountId: string, card: HeldCardModel, status: string, nextId: () => string): { ops: HeldWriteOp[]; toast: string | null } {
  const scope = `account:${accountId}`;
  const ops: HeldWriteOp[] = card.items.map((item) => resolveOp(accountId, item.item_id, 'apply', nextId));
  for (const sw of card.clashingSwitches) {
    const id = nextId();
    if (sw.kind === 'front.change') {
      ops.push({ id, kind: 'front.change', scope, entity_id: sw.entity_id ?? accountId, payload: { action: 'retract', target_op_id: sw.id } });
    } else {
      ops.push({ id, kind: 'front.retract', scope, entity_id: id, payload: { target_op_id: sw.id } });
    }
  }
  return { ops, toast: offlineToast(status) };
}

export function buildApplyAllOps(accountId: string, model: HeldUiModel, status: string, nextId: () => string): { ops: HeldWriteOp[]; toast: string | null } {
  const ops: HeldWriteOp[] = [];
  for (const group of model.groups) {
    for (const card of group.cards) {
      if (card.hasLineage) continue;
      for (const item of card.items) ops.push(resolveOp(accountId, item.item_id, 'apply', nextId));
    }
  }
  return { ops, toast: offlineToast(status) };
}

export function buildApplyDeviceOps(accountId: string, group: HeldGroupModel, status: string, nextId: () => string): { ops: HeldWriteOp[]; toast: string | null } {
  const ops: HeldWriteOp[] = [];
  for (const card of group.cards) {
    if (card.hasLineage) continue;
    for (const item of card.items) ops.push(resolveOp(accountId, item.item_id, 'apply', nextId));
  }
  return { ops, toast: offlineToast(status) };
}

export function buildDiscardAllOps(accountId: string, model: HeldUiModel, status: string, nextId: () => string): { ops: HeldWriteOp[]; toast: string | null } {
  const ops: HeldWriteOp[] = [];
  for (const group of model.groups) {
    for (const card of group.cards) {
      for (const item of card.items) ops.push(resolveOp(accountId, item.item_id, 'discard', nextId));
    }
  }
  return { ops, toast: offlineToast(status) };
}

export function buildEraseOpOps(accountId: string, itemIds: string[], nextId: () => string): { ops: HeldWriteOp[]; unit: boolean } {
  const ops = itemIds.map((id) => resolveOp(accountId, id, 'erase', nextId));
  return { ops, unit: ops.length > 1 };
}

/** Explanation when Delete forever can no longer proceed (M7, L3, L5, S0 amendment). */
export function nonErasableReason(
  op: HeldOp,
  view: HeldView | null,
  status: string,
  isLeader: boolean,
): string {
  if (view?.outcomes[op.id]?.state === 'applied') return 'It became part of your history on another device.';
  if (!isLeader) return 'Open Chorus in one tab to delete forever.';
  if (status !== 'live') return 'Connect to your server to delete forever.';
  if (view?.checking) return 'Checking with your server.';
  if (op.kind === 'remap.create') {
    const companions = Array.isArray(op.payload.companion_ids) ? op.payload.companion_ids : [];
    if (companions.length > 0) return "Can't be deleted forever: it created members.";
    if ((op.unpacked?.length ?? 0) > 0) return "Can't be deleted forever: its edits were already handled.";
  }
  return 'It became part of your history on another device.';
}

// ─── Card headings and plan summaries ──────────────────────────────────────────────────────────

/** Short human heading for a held op on its Waiting for you card. */
export function heldOpHeading(
  op: HeldOp,
  nameOf: (id: string) => string,
  layerName: (id: string) => string,
  formatDate: (ms: number) => string,
): { title: string; entries?: string[]; planSummary?: string; planDetails?: string[] } {
  if (op.kind === 'remap.create') {
    const rawEntries = Array.isArray(op.payload.entries) ? (op.payload.entries as Entry[]) : [];
    const entries = rawEntries.map((e) => changeLine(e, nameOf));
    const effAt = Number(op.payload.effective_at ?? op.at);
    const untilAt = typeof op.payload.until_at === 'number' ? op.payload.until_at : null;
    const title = untilAt !== null
      ? `Remap from ${formatDate(effAt)} until ${formatDate(untilAt)}`
      : `Remap from ${formatDate(effAt)}`;
    const plan = op.payload.plan as RemapPlan | undefined;
    let planSummary: string | undefined;
    let planDetails: string[] | undefined;
    if (plan && (plan.edits.length || plan.trash.length)) {
      const parts: string[] = [];
      if (plan.edits.length) parts.push(`${plan.edits.length} ${plan.edits.length === 1 ? 'edit' : 'edits'}`);
      if (plan.trash.length) parts.push(`${plan.trash.length} ${plan.trash.length === 1 ? 'switch' : 'switches'} to Trash`);
      planSummary = `Plan: ${parts.join(', ')}.`;
      planDetails = plan.edits.map((e: RemapPlanEdit) => {
        if (e.kind === 'member.archive') return `Archive ${nameOf(e.entity_id)}`;
        if (e.kind === 'handle.move') return `Move @${e.payload.handle} to ${nameOf(e.payload.to)}`;
        return `Add ${nameOf(e.payload.member_id)} to group`;
      });
    }
    return { title, entries, planSummary, planDetails };
  }
  if (op.kind === 'remap.reverse') {
    const reversed = op.payload.reversed === true;
    return { title: `${reversed ? 'Reverse' : 'Apply'} remap from ${formatDate(op.at)}` };
  }
  const change = op.change;
  const action = change?.action ?? (op.kind === 'front.switch' ? 'switch' : String(op.payload.action ?? 'switch'));
  const memberIds = changeMemberIds(change);
  const fallbackIds = memberIds.length ? memberIds : [...switchMemberIds(op)];
  const who = fallbackIds.length ? names(fallbackIds.map(nameOf)) : 'No one';
  const firstLayer = Array.isArray(change?.entries) && change.entries.length
    ? String((change.entries[0] as { layer_id?: string }).layer_id ?? '')
    : typeof change?.layer_id === 'string'
      ? change.layer_id
      : '';
  const layerSuffix = firstLayer ? ` · ${layerName(firstLayer)}` : '';
  if (action === 'add') return { title: `Add ${who}${layerSuffix}` };
  if (action === 'remove') return { title: `Remove ${who}${layerSuffix}` };
  if (action === 'update') return { title: `Update ${who}${layerSuffix}` };
  return { title: `Switch: ${who}${layerSuffix}` };
}
