// Welcome capability acknowledgement (D-536, SYNC §6.2) over the shared fixture
// fixtures/welcome_caps/cases.json. Android's CapabilityAckTest and the Rust welcome_caps test
// run the same cases.
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';
import { loadCore } from '../core';
import { WebReplica } from '../core/pkg/chorus_wasm.js';
import {
  STATED_CAPS,
  capabilitySnapshot,
  grantAcknowledges,
  grantIsWritable,
  grantMayWrite,
  parseWelcomeCaps,
  parseWelcomeReadOnly,
  sameCapabilityGrant,
  welcomeGrant,
} from './caps';

interface Case {
  name: string;
  welcome: Record<string, unknown>;
  expect: {
    welcome_caps: string[];
    granted_caps: string[];
    ident4: boolean;
    read_only: string | null;
    writable: boolean;
  };
}
interface Fixture {
  server: string;
  device_account: string;
  cases: Case[];
}

const fixture = JSON.parse(
  readFileSync(fileURLToPath(new URL('../../../../fixtures/welcome_caps/cases.json', import.meta.url)), 'utf8'),
) as Fixture;

describe('welcome capability acknowledgement (shared fixture welcome_caps/cases.json)', () => {
  it('has the shared cases and states every capability this build has the screens for', () => {
    expect(fixture.cases.length).toBeGreaterThanOrEqual(5);
    expect(STATED_CAPS).toEqual(['ident1', 'ident2', 'ident3', 'ident4', 'ident4m', 'access1']);
  });

  for (const c of fixture.cases) {
    it(c.name, () => {
      expect(parseWelcomeCaps(c.welcome)).toEqual(c.expect.welcome_caps);
      expect(parseWelcomeReadOnly(c.welcome)).toBe(c.expect.read_only);
      const grant = welcomeGrant(c.welcome, fixture.server, fixture.device_account);
      expect(grant?.caps ?? []).toEqual(c.expect.granted_caps);
      expect(grant?.readOnly ?? null).toBe(c.expect.read_only);
      expect(grantAcknowledges(grant, fixture.server, fixture.device_account, 'ident4')).toBe(c.expect.ident4);
      expect(grantAcknowledges(grant, fixture.server, fixture.device_account, 'ident2')).toBe(
        c.expect.granted_caps.includes('ident2'),
      );
      expect(grantIsWritable(grant, fixture.server, fixture.device_account, false)).toBe(c.expect.writable);
      expect(grantMayWrite(grant, fixture.server, fixture.device_account, false, 'ident4', ['ident2', 'ident4'])).toBe(
        c.expect.ident4 && c.expect.writable,
      );
      expect(grantMayWrite(grant, fixture.server, fixture.device_account, false, 'ident4', STATED_CAPS)).toBe(c.expect.ident4 && c.expect.writable);
      const snap = capabilitySnapshot(grant, fixture.server, fixture.device_account, false);
      expect(snap.caps).toEqual(c.expect.granted_caps);
      expect(snap.writable).toBe(c.expect.writable);
      expect(snap.acknowledges('ident4')).toBe(c.expect.ident4);
      expect(snap.mayWrite('ident4')).toBe(c.expect.ident4 && c.expect.writable);
    });
  }

  it('fails closed on malformed enabled_caps and read_only', () => {
    for (const bad of ['ident4', 7, { ident4: true }, ['ident4', 4], [null], [7]]) {
      const welcome = { account_id: fixture.device_account, enabled_caps: bad };
      expect(parseWelcomeCaps(welcome)).toEqual([]);
      const grant = welcomeGrant(welcome, fixture.server, fixture.device_account);
      expect(grant?.caps ?? []).toEqual([]);
      expect(grantAcknowledges(grant, fixture.server, fixture.device_account, 'ident4')).toBe(false);
      expect(grantMayWrite(grant, fixture.server, fixture.device_account, false, 'ident4', ['ident2', 'ident4'])).toBe(false);
    }
    expect(parseWelcomeReadOnly({ account_id: fixture.device_account, read_only: 7 })).toBe('invalid');
    expect(parseWelcomeReadOnly({ account_id: fixture.device_account, read_only: null })).toBeNull();
    expect(parseWelcomeReadOnly({ account_id: fixture.device_account })).toBeNull();
    expect(welcomeGrant(null, fixture.server, fixture.device_account)).toBeNull();
    expect(welcomeGrant({ account_id: 'a1' }, fixture.server, fixture.device_account)?.account).toBe('a1');
  });

  it('matches exact names only and requires the same server and account', () => {
    const welcome = { account_id: fixture.device_account, enabled_caps: ['ident2', 'ident4', 'seal1'] };
    const grant = welcomeGrant(welcome, fixture.server, fixture.device_account);
    expect(parseWelcomeCaps({ account_id: 'a1', enabled_caps: ['Ident4'] })).toEqual(['Ident4']);
    expect(grantAcknowledges(grant, fixture.server, fixture.device_account, 'ident4')).toBe(true);
    expect(grantAcknowledges(grant, fixture.server, fixture.device_account, 'Ident4')).toBe(false);
    expect(grantAcknowledges(grant, fixture.server, fixture.device_account, 'ident4m')).toBe(false);
    expect(grantAcknowledges(grant, 'http://other.test/api/v1', fixture.device_account, 'ident4')).toBe(false);
    expect(grantAcknowledges(grant, fixture.server, 'a2', 'ident4')).toBe(false);
    expect(grantAcknowledges(null, fixture.server, fixture.device_account, 'ident4')).toBe(false);
    expect(grantMayWrite(grant, fixture.server, fixture.device_account, false, 'ident4', ['ident4'])).toBe(true);
    expect(grantMayWrite(grant, fixture.server, fixture.device_account, true, 'ident4', ['ident4'])).toBe(false);
    expect(grantMayWrite(grant, 'http://other.test/api/v1', fixture.device_account, false, 'ident4', ['ident4'])).toBe(false);
  });

  it('keeps read_only suspended and upgrade_required from enabling an editor writer', () => {
    for (const reason of ['suspended', 'upgrade_required']) {
      const grant = welcomeGrant(
        { account_id: fixture.device_account, read_only: reason, enabled_caps: ['ident2', 'ident4'] },
        fixture.server,
        fixture.device_account,
      );
      expect(grantAcknowledges(grant, fixture.server, fixture.device_account, 'ident4')).toBe(true);
      expect(grantIsWritable(grant, fixture.server, fixture.device_account, false)).toBe(false);
      expect(grantMayWrite(grant, fixture.server, fixture.device_account, false, 'ident4', ['ident2', 'ident4'])).toBe(false);
    }
    const writable = welcomeGrant(
      { account_id: fixture.device_account, enabled_caps: ['ident2', 'ident4'] },
      fixture.server,
      fixture.device_account,
    );
    expect(grantMayWrite(writable, fixture.server, fixture.device_account, false, 'ident4', ['ident2', 'ident4'])).toBe(true);
    // Offline (no clear) keeps both the acknowledgement and the writable state.
    expect(grantAcknowledges(writable, fixture.server, fixture.device_account, 'ident4')).toBe(true);
    expect(grantMayWrite(writable, fixture.server, fixture.device_account, false, 'ident4', ['ident2', 'ident4'])).toBe(true);
    expect(grantMayWrite(writable, fixture.server, fixture.device_account, false, 'ident4', STATED_CAPS)).toBe(true);
    if (!writable) throw new Error("Expected a writable welcome");
    expect(sameCapabilityGrant(writable, writable)).toBe(true);
    expect(sameCapabilityGrant(writable, { ...writable, readOnly: 'suspended' })).toBe(false);
  });

  it('real wasm core refuses a malformed replacement welcome', async () => {
    const c = fixture.cases.find((x) => x.expect.ident4 && x.expect.writable)!;
    const good = JSON.stringify(c.welcome);
    const bad = JSON.stringify({ ...c.welcome, enabled_caps: ['ident4', 4] });
    await loadCore(readFileSync(fileURLToPath(new URL('../core/pkg/chorus_wasm_bg.wasm', import.meta.url))));
    const replica = WebReplica.begin('d1', 1, '', '');
    try {
      replica.setCaps(JSON.stringify(STATED_CAPS));
      replica.connect(JSON.stringify({ wall: 1000, mono: null, boot_id: null }), 'token');
      expect(() => replica.onFrameRecords(good, 1000)).not.toThrow();
      expect(() => replica.onFrameRecords(bad, 1001)).toThrow();
    } finally {
      replica.free();
    }
  });

  it('exposes a snapshot whose methods follow the copied values', () => {
    const grant = welcomeGrant(
      { account_id: fixture.device_account, enabled_caps: ['ident2', 'ident4'] },
      fixture.server,
      fixture.device_account,
    );
    const snap = capabilitySnapshot(grant, fixture.server, fixture.device_account, false);
    expect(snap.acknowledges('ident4')).toBe(true);
    expect(snap.mayWrite('ident4')).toBe(true);
    expect(snap.mayWrite('ident2')).toBe(true);
    expect(snap.statedCaps).toEqual(['ident1', 'ident2', 'ident3', 'ident4', 'ident4m', 'access1']);
    const future = capabilitySnapshot(grant, fixture.server, fixture.device_account, false, ['ident2', 'ident4']);
    expect(future.mayWrite('ident4')).toBe(true);
    const signedOut = capabilitySnapshot(grant, fixture.server, fixture.device_account, true, ['ident2', 'ident4']);
    expect(signedOut.acknowledges('ident4')).toBe(true);
    expect(signedOut.writable).toBe(false);
    expect(signedOut.mayWrite('ident4')).toBe(false);
  });

  // D-562: a server without the two is the way back. The app states them all the same, so it stays writable there.
  it('writes ident1 and ident4m only where the server names them', () => {
    const may = (enabled_caps: string[]) => {
      const grant = welcomeGrant({ account_id: fixture.device_account, enabled_caps }, fixture.server, fixture.device_account);
      const snap = capabilitySnapshot(grant, fixture.server, fixture.device_account, false);
      return [snap.writable, ...['ident1', 'ident4m', 'ident4'].map((c) => snap.mayWrite(c))];
    };
    expect(may(['ident1', 'ident2', 'ident3', 'ident4', 'ident4m', 'seal1'])).toEqual([true, true, true, true]);
    expect(may(['ident2', 'ident3', 'ident4', 'seal1'])).toEqual([true, false, false, true]);
  });
});
