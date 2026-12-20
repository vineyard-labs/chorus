import { hasRelationRows } from './duals';
import { authorshipPool, deviceIdentity, purposePool } from './identity-device';
import { core, type SpeakerContext } from './core';
import type { Lineage } from './lineage';
import type { Projection } from './sync/client';

/** A channel's selected front (D-080/D-085) is a private account pref, separate from the
 * channel's autoproxy pref so changing one never overwrites the other. Body when unset. */
export const channelFrontKey = (channel: string) => `authorship_front:${channel}`;

export function channelFrontId(p: Projection, account: string, channel: string): string {
  const rows = p.rows.pref ?? {};
  const key = channelFrontKey(channel);
  const v = (rows[`||${key}`] ?? rows[`${account}||${key}`])?.fields.value;
  return typeof v === 'string' && v ? v : account;
}

/** Fronts a channel can select; empty for an unconfigured account (the picker stays hidden). */
export function channelFrontChoices(p: Projection, account: string): { id: string; name: string }[] {
  const named = p.front_systems?.[account];
  if (!named) return [];
  return Object.values(named.system.fronts)
    .filter((f) => !f.deleted)
    .map((f) => ({ id: f.id, name: f.id === account ? (f.name || 'Body') : f.name }))
    .sort((a, b) => (a.id === account ? -1 : b.id === account ? 1 : a.name.localeCompare(b.name)));
}

/** Default speaker through the one core rule (`default_speaker_for_front_with_lineage`): configured
 * accounts apply the channel front's authorship pool; lineage & `members`-mode choices resolve in core. */
export function channelSpeaker(
  p: Projection,
  account: string,
  channel: string,
  context: SpeakerContext,
  lineage: Lineage | null = null,
  choices: readonly string[] | null = null,
): string[] {
  const named = p.front_systems?.[account];
  if (hasRelationRows(p)) {
    // R2r's pool already contains Current ids. Only sticky choices and the last authors
    // are recorded ids. Ask core for those first, with an empty fallback, so a swap
    // cannot be applied twice when those choices run out.
    const selected = core.defaultSpeakerForFrontWithLineage(
      { ...context, fronting: [], eligible_fronting: [] }, null, '', '',
      lineage?.rawRowsJson ?? '', choices, lineage?.at ?? 0,
    );
    if (selected.length || context.mode === 'off') return selected;
    const pool = authorshipPool(p, account, channelFrontId(p, account, channel));
    return core.defaultSpeakerForFrontWithLineage(
      { mode: 'front', members: context.members, ...pool }, null, '', '', '', null, 0,
    );
  }
  return core.defaultSpeakerForFrontWithLineage(
    context,
    named?.system ?? null,
    named ? account : '',
    named ? channelFrontId(p, account, channel) : '',
    lineage ? lineage.rawRowsJson : '',
    choices,
    lineage ? lineage.at : 0,
  );
}

/** Who a read marks: the account plus, with per-member tracking, the channel front's `reading`
 * pool (configured) or the legacy fronting/co-conscious members. */
export function channelReaders(
  p: Projection, account: string, channel: string, perMember: boolean,
  fronting: NonNullable<SpeakerContext['fronting']>, ownMembers: string[],
): string[] {
  const named = p.front_systems?.[account];
  if (hasRelationRows(p)) {
    const pool = purposePool(p, account, channelFrontId(p, account, channel), 'reading');
    const excluded = new Set(deviceIdentity(p, account).resolution(channel).deviceExcluded);
    return core.readReadersForFront(perMember, pool.map(e => ({
      subject_type: 'member', subject_id: e.member, layer_id: e.layers?.[0] ?? '', is_primary: !!e.primary,
    })), ownMembers.filter(id => !excluded.has(id)));
  }
  if (!named) return core.readReaders(perMember, fronting);
  const front = named.resolved[channelFrontId(p, account, channel)];
  const pool = front && !front.deleted ? front.purpose_candidates.reading ?? [] : [];
  return core.readReadersForFront(perMember, pool, ownMembers);
}
