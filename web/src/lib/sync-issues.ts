// What the Sync issues page says about an op the server refused (Figma F10.4; Android `SyncIssues`; REMAP_SHEET §10).
// `syncIssueCards` makes every card, as `fixtures/identity/held/sync_issues.json` has them for both apps.
import { changeLine, type Entry } from './remap';
import type { RecordedRemap, RemapPlan, RemapUnpackedPart } from './remap-input';
import type { HeldOp, SyncIssue } from './sync/client';

const TITLES: Record<string, string> = {
  'message.create': 'Message not sent', 'message.edit': 'Edit not saved', 'post.create': 'Post not saved',
  'post.edit': 'Edit not saved', 'reaction.add': 'Reaction not sent',
  'remap.create': 'Remap not recorded', 'remap.reverse': 'Remap not reversed',
  'remap.unpacked': "Some remap edits weren't made",
};

export const issueTitle = (issue: SyncIssue): string => TITLES[issue.kind] ?? `${issue.kind.replaceAll('.', ' ')} not saved`;

/** What a refusal leaves behind, when that isn't plain from the title (IDENTITY §4.11, M5). */
export const issueNote = (issue: SyncIssue): string => {
  if (issue.kind !== 'remap.create') return '';
  if (issue.payload.plan != null) {
    const hasHeirs = Array.isArray(issue.payload.companion_ids) && issue.payload.companion_ids.length > 0;
    return hasHeirs
      ? 'Nobody reads as anyone else. New members it created stay.'
      : 'Nobody reads as anyone else.';
  }
  return 'Nobody reads as anyone else. Members it created or archived stay that way.';
};

export const issueText = (issue: SyncIssue): string => (typeof issue.payload.text === 'string' ? issue.payload.text : '');

export interface SyncIssueCardInput {
  issues: SyncIssue[];
  /** Our members by id, deleted ones too. */
  names: Record<string, string>;
  groups: Record<string, string>;
  /** The recorded ones and those of the held view: a remap whose edits weren't all made is in one or the other. */
  remaps: Pick<RecordedRemap, 'id' | 'plan'>[];
  held_ops: Record<string, HeldOp>;
  held_on: boolean;
}

export interface SyncIssueCard {
  /** The issues it stands for, which go together. */
  ids: string[];
  title: string;
  /** Each its own sentence. */
  lines: string[];
  /** A list that can be long (`folded`): a remap's changes, or its edits that weren't made. */
  more: string[];
  /** Asked before it goes: title and message. */
  confirm: [string, string] | null;
  /** Sending it again as it is could help (the web app has no button for that). */
  retry: boolean;
  /** Dismiss: nothing of ours is thrown away with it. */
  button: 'Dismiss' | 'Discard';
  copyText?: string;
}

const LET_GO: [string, string] = ['Discard this remap?', 'It is removed from this device. Any new members stay.'];
const DISCARD: [string, string] = ['Discard this?', 'It is deleted from this device too.'];
const SENT_STAYS = 'Members it created or archived stay that way.';
const CANT = "it can't be made as things are now.";

/** What a held change's card says when the change became something else meanwhile. The cards of Waiting for you say the same. */
export const ERASED_ELSEWHERE = 'This change was deleted forever on another device.';
export const NOT_ERASED = 'It became part of your history on another device.';
export const HELD_REFUSED = 'Not saved. Look at it again in Waiting for you.';

const strings = (v: unknown): string[] => (Array.isArray(v) ? v.filter((x): x is string => typeof x === 'string') : []);

/** The held change an item is of: a held item's id is `held:<op>`, or `held:<op>#<reason>`. */
const heldOp = (item: unknown): string | null => (typeof item === 'string' && item.startsWith('held:') ? item.slice('held:'.length).split('#')[0] : null);

/** The held change an issue is about: an answer to it, or what was to take its place. */
function about(issue: SyncIssue): string | null {
  if (issue.kind === 'front.review_resolve') return heldOp(issue.payload.review_id);
  if (issue.kind === 'front.change') return strings(issue.payload.replaces).map(heldOp).find((op) => op !== null) ?? null;
  return null;
}

/** The same, for one among the others: placing a change can define the account's body on the spot, in one unit with what
 *  takes the change's place (D-547). Core lists the two one after the other, and only one of a unit has a reason of its own. */
function aboutAmong(issues: SyncIssue[], n: number): string | null {
  const issue = issues[n];
  if (issue.kind !== 'front.define') return about(issue);
  const next = issues.slice(n + 1).find((i) => i.kind === 'front.change' && i.entity_id === issue.entity_id);
  return next && [issue.code, next.code].includes('unit_refused') ? about(next) : null;
}

/** The server's own words, if it gave any, as a sentence: a code is not one of them. */
function sentence(message: string): string[] {
  const text = message.trim().replace(/\.+$/, '');
  return text ? [`${text[0].toUpperCase()}${text.slice(1)}.`] : [];
}

function notMoved(n: number, why: string | undefined): string {
  const what = n === 1 ? 'a switch' : `${n} switches`;
  return why === 'gone' ? `Couldn't move ${what} to Trash: ${n === 1 ? "it's" : "they're"} no longer here.` : `Couldn't apply moving ${what} to Trash: ${CANT}`;
}

type AnyEdit = { kind: string; entity_id?: string | null; payload?: Record<string, unknown> };

function notMade(edit: AnyEdit, why: string | undefined, name: (id: unknown) => string, group: (id: unknown) => string): string {
  const p = edit.payload ?? {};
  const lost = why === 'deleted' ? 'was deleted.' : why === 'gone' ? 'is no longer here.' : null;
  if (edit.kind === 'handle.move') {
    const handle = `@${p.handle}`;
    const to = name(p.to);
    if (why === 'taken') return `Couldn't move ${handle} to ${to}: ${handle} is taken.`;
    return why === 'gone' ? `Couldn't move ${handle} to ${to}: ${to} is no longer here.` : `Couldn't apply moving ${handle} to ${to}: ${CANT}`;
  }
  if (edit.kind === 'member.archive') {
    const who = name(edit.entity_id);
    return lost ? `Couldn't archive ${who}: ${who} ${lost}` : `Couldn't apply archiving ${who}: ${CANT}`;
  }
  if (edit.kind === 'group.add_member') {
    const who = name(p.member_id);
    const into = group(edit.entity_id);
    return lost ? `Couldn't add ${who} to ${into}: ${who} ${lost}` : `Couldn't apply adding ${who} to ${into}: ${CANT}`;
  }
  return `Couldn't apply an edit: ${CANT}`;
}

/** What of a remap's plan the server refused, an entry at a time (REMAP_SHEET §10); what was only changed since says
 *  nothing. A line that can't name its edit can't be left out: then one line covers them all. */
function unpackedLines(issue: SyncIssue, input: SyncIssueCardInput, name: (id: unknown) => string, group: (id: unknown) => string): string[] {
  const plan = input.remaps.find((r) => r.id === issue.entity_id)?.plan
    ?? (Object.values(input.held_ops).find((op) => op.kind === 'remap.create' && op.entity_id === issue.entity_id)?.payload?.plan as RemapPlan | undefined);
  const edits = (plan?.edits ?? []) as AnyEdit[];
  const lines = ((issue.payload.unpacked as RemapUnpackedPart[] | undefined) ?? []).flatMap((done) =>
    (done.outcomes ?? []).filter((o) => o.result === 'refused').flatMap((o) =>
      done.part === 'trash' ? [notMoved(o.indexes.length, o.why)] : o.indexes.map((i) => (edits[i] ? notMade(edits[i], o.why, name, group) : null))));
  return !plan || !lines.length || lines.includes(null) ? ["Some edits of a remap weren't made."] : (lines as string[]);
}

/** The cards in the order core lists the issues. One for a held change, whatever of it was refused: its answers, what was
 *  to take its place, and the answer that said so. They are let go of as one. */
export function syncIssueCards(input: SyncIssueCardInput): SyncIssueCard[] {
  const name = (id: unknown) => input.names[String(id)] ?? 'Someone';
  const group = (id: unknown) => input.groups[String(id)] ?? 'a group';
  const grouped = new Map<string, { op: string | null; issues: SyncIssue[] }>();
  input.issues.forEach((issue, n) => {
    const op = aboutAmong(input.issues, n);
    const key = op === null ? `issue ${issue.id}` : `change ${op}`;
    grouped.set(key, { op, issues: [...(grouped.get(key)?.issues ?? []), issue] });
  });
  return [...grouped.values()].map(({ op, issues }) => {
    const issue = issues[0];
    const p = issue.payload;
    const card = (title: string, lines: string[], more: string[] = [], confirm: [string, string] | null = null): SyncIssueCard =>
      ({ ids: issues.map((i) => i.id), title, lines, more, confirm, retry: false, button: 'Dismiss' });
    const changes = () => (Array.isArray(p.entries) ? (p.entries as Entry[]).map((e) => changeLine(e, name)) : []);
    if (issue.code === 'made_before_update') {
      const made = p.partial_sent === true ? [SENT_STAYS] : Number(p.new_members) > 0 ? ['New members it created are already saved and ready to pick.'] : [];
      return card(issueTitle(issue), ['Made before the update: make this remap again.', ...made], changes(), LET_GO);
    }
    if (issue.code === 'remap_unpacked') return card("Some remap edits weren't made", [], unpackedLines(issue, input, name, group));
    // with held review a remap is made again in its sheet, where what changed since is seen first
    if (issue.kind === 'remap.create' && (p.plan != null || input.held_on)) return card(issueTitle(issue), [issueNote(issue), ...sentence(issue.message)], changes(), LET_GO);
    if (op !== null) {
      // a change that is gone can't be looked at again
      if (issues.some((i) => i.code === 'already_erased')) return card('Change not placed', [ERASED_ELSEWHERE]);
      if (issues.some((i) => i.code === 'already_applied')) return card('Change not deleted', [NOT_ERASED]);
      return card('Change not saved', [HELD_REFUSED]);
    }
    const copyText = issueText(issue);
    return {
      ...card(issueTitle(issue), [issue.message, issueNote(issue)].filter(Boolean), [], DISCARD),
      retry: true, button: 'Discard', ...(copyText ? { copyText } : {}),
    };
  });
}

export const FOLD = 4;
/** A long list shows four of its lines, and how many there are (`all`) until it is opened. */
export const folded = (lines: string[], open: boolean): { visible: string[]; all: number | null } =>
  open || lines.length <= FOLD ? { visible: lines, all: null } : { visible: lines.slice(0, FOLD), all: lines.length };
