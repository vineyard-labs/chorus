// Welcome capability acknowledgement (D-536, IDENTITY §11.1, SYNC §6.2). A writable welcome
// proves only that the account may write; it does not prove which capabilities this server release
// enables. `welcome.enabled_caps` is the server's explicit acknowledgement, bound to the server and
// account that answered. Absent on an older server is the empty set; never infer from `read_only`
// or a client release list. The server acknowledgement is kept separate from the welcome's
// writable state, the client's own `hello.caps` statement, and the active server/account.

/** Exact capability names this build implements and states in `hello.caps` (D-536). */
export const STATED_CAPS: readonly string[] = ['ident1', 'ident2', 'ident3', 'ident4', 'ident4m', 'access1'];

/** What a tab stated whose bus message doesn't say: every version before the message said it (D-556 (f)). */
export const STATED_BEFORE_IT_WAS_SAID: readonly string[] = ['ident2', 'ident4'];

/** A welcome's acknowledgement and writable state, bound to the server/account it came from. */
export interface CapabilityGrant {
  server: string;
  account: string;
  /** Exact names the server's release acknowledged in `welcome.enabled_caps`. */
  caps: readonly string[];
  /** The latest welcome's `read_only` value: null when writable; any string (known or not) is read-only. */
  readOnly: string | null;
  /** What the tab that syncs stated, if that is another one: an older version may sync for this one, and what it
   * never stated the server doesn't do on its connection. Absent: this tab syncs. */
  stated?: readonly string[];
}

/** What this build states and the tab that syncs stated too. */
const statedByBoth = (grant: CapabilityGrant | null | undefined, statedCaps: readonly string[]): string[] =>
  statedCaps.filter((c) => !grant?.stated || grant.stated.includes(c));

/** What a component copies from `sync.capabilityState` on `sync.subscribe` (D-536). */
export interface CapabilitySnapshot {
  /** Active server and account the snapshot is bound to. */
  server: string;
  account: string;
  /** Exact server acknowledgement for the active server/account (empty before a welcome/on mismatch). */
  caps: readonly string[];
  /** Latest active welcome's `read_only` value; null when writable or no active welcome. */
  readOnly: string | null;
  /** The latest active welcome was writable and the account is not signed out. */
  writable: boolean;
  /** Names this build states in `hello.caps`, but for those that the tab that syncs didn't. */
  statedCaps: readonly string[];
  /** Exact server support acknowledgement (for `needsForOps`); independent of read_only/signed-out. */
  acknowledges(cap: string): boolean;
  /** Editor writer gate: acknowledged by the server, writable welcome, stated by this build,
   * active server/account and not signed out. */
  mayWrite(cap: string): boolean;
}

/** Parse `welcome.enabled_caps`: absent, non-array, or any non-string entry grants nothing. */
export function parseWelcomeCaps(frame: unknown): string[] {
  if (!frame || typeof frame !== 'object' || Array.isArray(frame)) return [];
  const raw = (frame as { enabled_caps?: unknown }).enabled_caps;
  if (!Array.isArray(raw) || !raw.every((c): c is string => typeof c === 'string')) return [];
  return raw;
}

/** Parse `welcome.read_only`: absent/null is writable; any string is read-only; a malformed value
 * is treated as read-only (fail closed). */
export function parseWelcomeReadOnly(frame: unknown): string | null {
  if (!frame || typeof frame !== 'object' || Array.isArray(frame)) return null;
  const raw = (frame as { read_only?: unknown }).read_only;
  if (raw === undefined || raw === null) return null;
  return typeof raw === 'string' ? raw : 'invalid';
}

/** The grant a welcome yields for `deviceAccount` on `server`; a welcome for another account or a
 * malformed frame gives none. An absent/empty `enabled_caps` yields an empty acknowledgement with
 * the welcome's writable state preserved (it grants no capability). */
export function welcomeGrant(
  frame: unknown,
  server: string,
  deviceAccount: string | null | undefined,
): CapabilityGrant | null {
  if (!deviceAccount || !frame || typeof frame !== 'object' || Array.isArray(frame)) return null;
  if ((frame as { account_id?: unknown }).account_id !== deviceAccount) return null;
  return {
    server,
    account: deviceAccount,
    caps: parseWelcomeCaps(frame),
    readOnly: parseWelcomeReadOnly(frame),
  };
}

function grantMatches(
  grant: CapabilityGrant | null | undefined,
  server: string,
  deviceAccount: string | null | undefined,
): grant is CapabilityGrant {
  return !!grant && !!deviceAccount && grant.server === server && grant.account === deviceAccount;
}

/** Exact server support acknowledgement (D-536) for `needsForOps`; bound to server/account and
 * independent of `read_only` or whether this build states the capability. */
export function grantAcknowledges(
  grant: CapabilityGrant | null | undefined,
  server: string,
  deviceAccount: string | null | undefined,
  cap: string,
): boolean {
  return grantMatches(grant, server, deviceAccount) && grant.caps.includes(cap);
}

/** Latest welcome for this server/account is writable and the account is not signed out. */
export function grantIsWritable(
  grant: CapabilityGrant | null | undefined,
  server: string,
  deviceAccount: string | null | undefined,
  signedOut: boolean,
): boolean {
  return grantMatches(grant, server, deviceAccount) && !signedOut && grant.readOnly === null;
}

/** Editor-facing writer gate: all four conditions must hold (server ack, writable welcome, the
 * client build states the capability, and the active server/account is not signed out). */
export function grantMayWrite(
  grant: CapabilityGrant | null | undefined,
  server: string,
  deviceAccount: string | null | undefined,
  signedOut: boolean,
  cap: string,
  statedCaps: readonly string[] = STATED_CAPS,
): boolean {
  return grantIsWritable(grant, server, deviceAccount, signedOut) && grantAcknowledges(grant, server, deviceAccount, cap) && statedByBoth(grant, statedCaps).includes(cap);
}

/** Compare two grants including the writable (`read_only`) state, not just the cap names. */
export function sameCapabilityGrant(a: CapabilityGrant | null, b: CapabilityGrant | null): boolean {
  if (a === null || b === null) return a === b;
  const same = (x: readonly string[] = STATED_CAPS, y: readonly string[] = STATED_CAPS) => x.length === y.length && x.every((c, i) => c === y[i]);
  return a.server === b.server && a.account === b.account && a.readOnly === b.readOnly && same(a.caps, b.caps) && same(a.stated, b.stated);
}

/** Snapshot for reactive UI consumption (web copies it into component state on `sync.subscribe`). */
export function capabilitySnapshot(
  grant: CapabilityGrant | null | undefined,
  server: string,
  deviceAccount: string | null | undefined,
  signedOut: boolean,
  statedCaps: readonly string[] = STATED_CAPS,
): CapabilitySnapshot {
  const matched = grantMatches(grant, server, deviceAccount) ? grant : null;
  const caps = matched ? [...matched.caps] : [];
  const readOnly = matched ? matched.readOnly : null;
  const writable = matched !== null && !signedOut && readOnly === null;
  const stated = statedByBoth(matched, statedCaps);
  return {
    server,
    account: deviceAccount ?? '',
    caps,
    readOnly,
    writable,
    statedCaps: stated,
    acknowledges: (cap: string) => caps.includes(cap),
    mayWrite: (cap: string) => writable && stated.includes(cap) && caps.includes(cap),
  };
}
