// What the Sync issues page says about an op the server refused (Figma F10.4; Android SyncIssues;
// REMAP_SHEET §10; I2b S1W). One pure helper builds every card so copy, grouping and retry rules
// match `fixtures/identity/held/sync_issues.json` on both clients (D-443).
import { changeLine, type Entry } from './remap';
import type { RecordedRemap, RemapPlan, RemapPlanEdit, RemapUnpackedPart } from './remap-input';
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
  names: Record<string, string>;
  groups: Record<string, string>;
  remaps: Pick<RecordedRemap, 'id' | 'plan' | 'unpacked'>[];
  held_ops: Record<string, HeldOp>;
}

export interface SyncIssueCard {
  /** One or more SyncIssue ids dismissed together when the card is dismissed. */
  ids: string[];
  title: string;
  /** Visible body lines in order (up to 4 remap change lines on `made_before_update`). */
  lines: string[];
  /** Confirmation [title, message] before dismissing, or null for immediate Dismiss. */
  confirm: [string, string] | null;
  /** Whether Try again is offered on clients that support op retry. */
  retry: boolean;
  /** Copyable message/post text when present. */
  copyText?: string;
  /** For `made_before_update` cards with > 4 entries: prefix lines and full change lines for "Show all <N>". */
  prefixLines?: string[];
  allChangeLines?: string[];
  /** True for held/remap issues whose action button reads "Dismiss" rather than "Discard". */
  dismissLabel?: 'Dismiss' | 'Discard';
}

const HELD_PREFIX = 'held:';
const MADE_BEFORE_CONFIRM: [string, string] = ['Discard this remap?', 'It is removed from this device. Any new members stay.'];
const DEFAULT_CONFIRM: [string, string] = ['Discard this?', 'It is deleted from this device too.'];

/** Extract target op id from a `held:<op_id>[#<part>]` review id, or null. */
function heldTargetOp(reviewId: unknown): string | null {
  if (typeof reviewId !== 'string' || !reviewId.startsWith(HELD_PREFIX)) return null;
  const rest = reviewId.slice(HELD_PREFIX.length);
  const hash = rest.indexOf('#');
  return hash === -1 ? rest : rest.slice(0, hash);
}

function isReplacesChange(issue: SyncIssue): boolean {
  return issue.kind === 'front.change' && Array.isArray(issue.payload.replaces) && issue.payload.replaces.length > 0;
}

function unpackedEditLine(
  edit: RemapPlanEdit,
  why: string | undefined,
  name: (id: string) => string,
  group: (id: string) => string,
): string {
  if (edit.kind === 'handle.move') {
    const h = edit.payload.handle;
    const to = name(edit.payload.to);
    if (why === 'taken') return `Couldn't move @${h} to ${to}: @${h} is taken.`;
    if (why === 'gone') return `Couldn't move @${h} to ${to}: ${to} is no longer here.`;
    return `Couldn't apply moving @${h} to ${to}: it can't be made as things are now.`;
  }
  if (edit.kind === 'member.archive') {
    const m = name(edit.entity_id);
    if (why === 'deleted') return `Couldn't archive ${m}: ${m} was deleted.`;
    if (why === 'gone') return `Couldn't archive ${m}: ${m} is no longer here.`;
    return `Couldn't apply archiving ${m}: it can't be made as things are now.`;
  }
  const m = name(edit.payload.member_id);
  const g = group(edit.entity_id);
  if (why === 'deleted') return `Couldn't add ${m} to ${g}: ${m} was deleted.`;
  if (why === 'gone') return `Couldn't add ${m} to ${g}: ${m} is no longer here.`;
  return `Couldn't apply adding ${m} to ${g}: it can't be made as things are now.`;
}

function findRemapPlan(
  remapId: string | null,
  remaps: SyncIssueCardInput['remaps'],
  heldOps: Record<string, HeldOp>,
): RemapPlan | null {
  if (!remapId) return null;
  const fromList = remaps.find((r) => r.id === remapId)?.plan;
  if (fromList) return fromList;
  for (const op of Object.values(heldOps)) {
    if (op.kind === 'remap.create' && op.entity_id === remapId && op.payload?.plan) {
      return op.payload.plan as RemapPlan;
    }
  }
  return null;
}

function unpackedLines(
  issue: SyncIssue,
  remaps: SyncIssueCardInput['remaps'],
  heldOps: Record<string, HeldOp>,
  name: (id: string) => string,
  group: (id: string) => string,
): string[] {
  const plan = findRemapPlan(issue.entity_id, remaps, heldOps);
  if (!plan) return ["Some edits of a remap weren't made."];

  const parts = (issue.payload.unpacked as RemapUnpackedPart[] | undefined) ?? [];
  const lines: string[] = [];
  for (const part of parts) {
    for (const outcome of part.outcomes ?? []) {
      if (outcome.result !== 'refused') continue;
      if (part.part === 'trash') {
        const n = outcome.indexes.length;
        if (n === 1) {
          lines.push(
            outcome.why === 'gone'
              ? "Couldn't move a switch to Trash: it's no longer here."
              : "Couldn't apply moving a switch to Trash: it can't be made as things are now.",
          );
        } else if (n > 1) {
          lines.push(
            outcome.why === 'gone'
              ? `Couldn't move ${n} switches to Trash: they're no longer here.`
              : `Couldn't apply moving ${n} switches to Trash: it can't be made as things are now.`,
          );
        }
      } else if (part.part === 'edits') {
        for (const idx of outcome.indexes) {
          const edit = plan.edits[idx];
          if (edit) lines.push(unpackedEditLine(edit, outcome.why, name, group));
        }
      }
    }
  }
  return lines.length ? lines : ["Some edits of a remap weren't made."];
}

/** Build the ordered cards shown on Sync issues, grouping held `front.review_resolve` ops per target op (M6). */
export function syncIssueCards(input: SyncIssueCardInput): SyncIssueCard[] {
  const name = (id: string) => input.names[id] ?? 'Someone';
  const group = (id: string) => input.groups[id] ?? 'A group';

  const cards: SyncIssueCard[] = [];
  const heldResolveGroups = new Map<string, { index: number; issues: SyncIssue[] }>();

  for (const issue of input.issues) {
    if (issue.code === 'made_before_update') {
      const prefixLines = ['Made before the update: make this remap again.'];
      if (issue.payload.partial_sent === true) {
        prefixLines.push('Members it created or archived stay that way.');
      } else if (typeof issue.payload.new_members === 'number' && issue.payload.new_members > 0) {
        prefixLines.push('New members it created are already saved and ready to pick.');
      }
      const entries = Array.isArray(issue.payload.entries) ? (issue.payload.entries as Entry[]) : [];
      const allChangeLines = entries.map((e) => changeLine(e, name));
      const shownChanges = allChangeLines.length > 4 ? allChangeLines.slice(0, 4) : allChangeLines;
      cards.push({
        ids: [issue.id],
        title: 'Remap not recorded',
        lines: [...prefixLines, ...shownChanges],
        confirm: MADE_BEFORE_CONFIRM,
        retry: false,
        prefixLines,
        allChangeLines,
        dismissLabel: 'Dismiss',
      });
      continue;
    }

    if (issue.kind === 'remap.unpacked' || issue.code === 'remap_unpacked') {
      cards.push({
        ids: [issue.id],
        title: "Some remap edits weren't made",
        lines: unpackedLines(issue, input.remaps, input.held_ops, name, group),
        confirm: null,
        retry: false,
        dismissLabel: 'Dismiss',
      });
      continue;
    }

    if (issue.kind === 'remap.create') {
      const lines = [issueNote(issue)];
      if (issue.message) lines.push(issue.message);
      cards.push({
        ids: [issue.id],
        title: 'Remap not recorded',
        lines,
        confirm: null,
        retry: false,
        dismissLabel: 'Dismiss',
      });
      continue;
    }

    if (issue.kind === 'front.review_resolve') {
      const target = heldTargetOp(issue.payload.review_id);
      if (target) {
        const existing = heldResolveGroups.get(target);
        if (existing) {
          existing.issues.push(issue);
          const card = cards[existing.index];
          card.ids.push(issue.id);
          if (issue.payload.resolution === 'erase' && issue.code === 'already_applied') {
            card.title = 'Change not deleted';
            card.lines = ['It became part of your history on another device.'];
          }
        } else {
          const alreadyApplied = issue.payload.resolution === 'erase' && issue.code === 'already_applied';
          const index = cards.length;
          heldResolveGroups.set(target, { index, issues: [issue] });
          cards.push({
            ids: [issue.id],
            title: alreadyApplied ? 'Change not deleted' : 'Change not saved',
            lines: [
              alreadyApplied
                ? 'It became part of your history on another device.'
                : 'Not saved. Look at it again in Waiting for you.',
            ],
            confirm: null,
            retry: false,
            dismissLabel: 'Dismiss',
          });
        }
        continue;
      }
    }

    if (isReplacesChange(issue)) {
      const erased = issue.code === 'target_erased';
      cards.push({
        ids: [issue.id],
        title: erased ? 'Change not placed' : 'Change not saved',
        lines: [
          erased
            ? 'This change was deleted forever on another device.'
            : 'Not saved. Look at it again in Waiting for you.',
        ],
        confirm: null,
        retry: false,
        dismissLabel: 'Dismiss',
      });
      continue;
    }

    const lines: string[] = [];
    if (issue.message) lines.push(issue.message);
    const note = issueNote(issue);
    if (note) lines.push(note);
    const copyText = issueText(issue);
    cards.push({
      ids: [issue.id],
      title: issueTitle(issue),
      lines,
      confirm: DEFAULT_CONFIRM,
      retry: issue.kind !== 'front.review_resolve',
      ...(copyText ? { copyText } : {}),
      dismissLabel: 'Discard',
    });
  }

  return cards;
}
