// The names and words core's relationship sentences use (IDENTITY_STEP2 §5.4, §6.3).
import { groups, type MemberRow } from './data';
import type { PreviewWords } from './identity-device';
import { memberNames, wordsFor } from './remap-words';
import type { Projection } from './sync/client';
import { parseWords } from './words';

/** `cards` and `title` name private chats with friends, once fetched. A chat this device isn't
 *  showing is named by who is in it, as the remap preview does. */
export function previewWords(
  p: Projection, account: string,
  cards: Map<string, MemberRow> = new Map(), title: (spaceId: string) => string | undefined = () => undefined,
): PreviewWords {
  const { chat } = wordsFor(p, account, new Map(), [], cards, title);
  const own = parseWords(p.rows.system?.[account]?.fields.terminology as Parameters<typeof parseWords>[0]);
  const types = Object.entries(p.rows.relationship_type ?? {}).map(([id, t]) => [id, String(t.fields.name ?? 'Relationship')]);
  return {
    names: Object.fromEntries([
      ...Object.keys(p.rows.channel ?? {}).map((id) => [id, chat(id)]), ...types,
      ...groups(p).map((g) => [g.id, g.name]), ...memberNames(p, account),
    ]),
    terminology: { system: own.system, front: own.front, fronting: own.fronting },
  };
}
