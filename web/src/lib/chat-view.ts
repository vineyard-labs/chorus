import type { ComposerDraft } from './chat-composer';
import type { MessageRow } from './data';

const EMOJI_TOKEN = /(?:^|\s):([a-z0-9_]{1,32})$/;

export function draftKey(accountId: string, channelId: string): string {
  return `chorus.chat.draft:${accountId}:${channelId}`;
}

export function parseStoredDraft(raw: string | null): ComposerDraft {
  try {
    const value = JSON.parse(raw ?? 'null');
    return value && typeof value.text === 'string' && Array.isArray(value.entities)
      ? value
      : { text: '', entities: [] };
  } catch {
    return { text: '', entities: [] };
  }
}

export function emojiCompletionQuery(draft: string, at: number): string | null {
  const match = draft.slice(0, at).match(EMOJI_TOKEN);
  return match ? match[1] : null;
}

export function emojiInsertFrom(draft: string, at: number): number {
  const match = draft.slice(0, at).match(EMOJI_TOKEN);
  return match ? at - match[1].length - 1 : at;
}

export function emojiDrawRect(
  imgWidth: number,
  imgHeight: number,
  zoom: number,
  panX: number,
  panY: number,
): { x: number; y: number; width: number; height: number } {
  const scale = Math.max(128 / imgWidth, 128 / imgHeight) * zoom;
  const width = imgWidth * scale;
  const height = imgHeight * scale;
  const x = (128 - width) / 2 + (panX * (width - 128)) / 2;
  const y = (128 - height) / 2 + (panY * (height - 128)) / 2;
  return { x, y, width, height };
}

export function sharingOutward(
  targetId: string,
  currentId: string | undefined,
  targetSpaceId: string,
  sourceSpaceId: string,
  spaces: { id: string; kind: string }[],
  sensitive: boolean,
  hasPrivacyMembers: boolean,
): boolean {
  if (targetId === currentId) return false;
  const sourceSpace = spaces.find((s) => s.id === sourceSpaceId);
  return (sourceSpace?.kind === 'internal' && targetSpaceId !== sourceSpaceId) || sensitive || hasPrivacyMembers;
}

export function slowModeLabel(s: number): string {
  return s < 60 ? `${s} s` : s < 3600 ? `${s / 60} min` : `${s / 3600} h`;
}

export function formatHeadTitle(
  lockedOut: boolean,
  current: { kind: string; special?: string | null; name: string } | undefined,
  spaceKind: string | undefined,
  roomTitle: string,
): string {
  return !lockedOut &&
    current &&
    current.kind !== 'thread' &&
    current.kind !== 'member_dm' &&
    !current.special &&
    roomTitle === current.name &&
    spaceKind !== 'dm'
    ? `# ${roomTitle}`
    : roomTitle;
}

export function formatTagOf(
  m: { account_id?: string | null },
  spaceKind: string | undefined,
  accountId: string,
  accounts: { id: string; display_name?: string | null; handle?: string | null }[] | undefined,
  authors: string[],
  shownFrontEntries: { subject_type: string; subject_id: string; level: string }[],
  innermost: string | undefined,
  layerNames: Map<string, string>,
): string | undefined {
  if (spaceKind !== 'internal') {
    if (!m.account_id || m.account_id === accountId) return undefined;
    const a = accounts?.find((x) => x.id === m.account_id);
    return a?.display_name ?? (a?.handle ? `@${a.handle}` : undefined);
  }
  if (authors.length !== 1) return undefined;
  const e = shownFrontEntries.find((f) => f.subject_type === 'member' && f.subject_id === authors[0]);
  return e && e.level !== innermost ? layerNames.get(e.level)?.toLowerCase() : undefined;
}

export function extractRoomLinks(messages: MessageRow[]): { id: string; url: string; label: string }[] {
  return messages
    .filter((m) => !m.deleted && !m.cw)
    .flatMap((m) =>
      m.entities.flatMap((e) => {
        if (
          !['url', 'text_link'].includes(e.type) ||
          m.entities.some((s) => s.type === 'spoiler' && s.offset < e.offset + e.length && s.offset + s.length > e.offset)
        ) {
          return [];
        }
        const url = e.type === 'url' ? m.text.slice(e.offset, e.offset + e.length) : String(e.url ?? '');
        return /^https?:\/\//i.test(url)
          ? [{ id: `${m.id}:${e.offset}`, url, label: m.text.slice(e.offset, e.offset + e.length) }]
          : [];
      }),
    )
    .reverse();
}
