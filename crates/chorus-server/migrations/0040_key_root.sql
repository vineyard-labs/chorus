-- Track E, stage 1 (docs/ENCRYPTION.md §4.8 "Server tables", §4.1, §5.2 step 6, §9.1; E2a): the
-- account's roots, the wraps of a root to a device or recovery key, the devices certified under a
-- root, the recovery keys, the Link a device invites carry, and the account's sealing state.
-- Stage 1's subset only: `op.auth`, `key_token`, `key_audience`, `key_carry`, `key_grant`,
-- `key_share`, `key_sealed`, `space_*`, `card`, `recovery_request`/`recovery_release` and
-- `op_reseal` belong to E4-E8 and come with their own migrations.
--
-- `key_root`, `key_roster`, `key_wrap`, `key_device` and `key_recovery` are projections of the `key.*` ops
-- (`project::DERIVED`): a rebuild clears and replays them, and the op log is the record (the
-- payload is not copied here; only what a server check or a device-facing read needs). Every
-- algorithm column (`exchange_alg`, `sign_alg`, `seal_alg`, `alg`; D-504, ENCRYPTION §4.9
-- "Algorithm names") is TEXT with NO CHECK on its value: a later stage adds a value without a
-- migration, and the server's own check (`keys.rs`) refuses anything but 'p256' today.
--
-- `device_link` is not a projection: `POST /devices/invite` writes it, `POST /auth/redeem` and a
-- root's projection change its state. Its `link` is the root wrapped under the Link secret, which
-- only the URL fragment carries, so the server can't open it (OPS.md: an older local backup still
-- holds an expired one, useless without the secret).
--
-- The new columns of `device` and `account` are added by `db::key_root_columns` in this migration's
-- transaction, each only if missing, so the migration stays replayable (the tests that rewind a
-- database one migration and migrate again; `ALTER TABLE ADD COLUMN` would fail the second time):
--   device.seal_key  TEXT  b64(SPKI(seal key)), NULL until `PUT /devices/seal-key` (§4.1)
--   device.seal_alg  TEXT  its algorithm ('p256' today, D-504)
--   device.seal_sig  TEXT  the device key's signature over the seal key (§4.1)
--                          The three are one registration: all NULL (an enrolled device that has
--                          not registered one, every device enrolled before E2a) or all set (a
--                          CHECK on seal_sig). D-504 / Astra's review: no NOT NULL on seal_alg.
--   device.approve   TEXT  the tag of a device waiting to be approved by its code (§4.9),
--                          replaceable; only beside a registered seal key (CHECK)
--   device.caps      TEXT NOT NULL DEFAULT '[]'  the capabilities of the device's latest `hello`
--                          (a JSON array; §9.1), which its REST writes meet the version gate with
--   account.sealed_at INTEGER  the time (ms, the op's HLC) of the account's first applied root; NULL
--                              while plain; first wins, never cleared but by a rebuild that replays
--                              no root
--   account.needs    TEXT NOT NULL DEFAULT '[]'  the capabilities a device must state in
--                              `hello.caps` to write (§9.1, D-185): a JSON array of strings, sorted
--                              by ASCII text with none twice, as §9.1 writes `["seal1"]`; read only
--                              through `accounts::needs`.

CREATE TABLE IF NOT EXISTS key_root (
    account_id TEXT NOT NULL,
    epoch INTEGER NOT NULL,          -- payload `epoch`; one row per (account, epoch), first wins
    scope TEXT NOT NULL,             -- 'account:<id>'
    op_id TEXT NOT NULL,             -- the op that applied it
    kid TEXT NOT NULL,               -- kid(RK), 22 characters
    p TEXT NOT NULL,                 -- kid(P): the account's private key under this root (§8.2)
    reason TEXT NOT NULL,            -- setup | signout | token | recovery | code | reset
    at TEXT NOT NULL,                -- the writing device's HLC (26 characters)
    kid_prev TEXT,                   -- kid of the root of epoch - 1; NULL at epoch 1 and at a reset
    exchange_alg TEXT NOT NULL,      -- D-504: 'p256' today
    exchange_public TEXT NOT NULL,   -- b64(SPKI(X))
    sign_alg TEXT NOT NULL,          -- D-504: 'p256' today
    sign_public TEXT NOT NULL,       -- b64(SPKI(G))
    revoked TEXT NOT NULL,           -- JSON [name, ...] as the record has it
    PRIMARY KEY (account_id, epoch)
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS key_root_kid ON key_root (account_id, kid);

-- Who each applied root was made for (payload `roster`), by name first: "is this name in any root's
-- roster" is one seek however many rotations the account has had.
CREATE TABLE IF NOT EXISTS key_roster (
    account_id TEXT NOT NULL,
    to_name TEXT NOT NULL,           -- 'device:<id>' | 'recovery:<rid>'
    epoch INTEGER NOT NULL,          -- the root's
    kid TEXT NOT NULL,               -- the id of the key its wrap is addressed to
    PRIMARY KEY (account_id, to_name, epoch)
) WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS key_wrap (
    account_id TEXT NOT NULL,
    kid TEXT NOT NULL,               -- one of the account's applied roots
    to_name TEXT NOT NULL,           -- 'device:<id>' | 'recovery:<rid>' (| 'token:<id>' from E8)
    c TEXT NOT NULL,                 -- the wrap: ECIES (167) or symmetric (80)
    proof TEXT,                      -- only on the wrap a `key.device.approval` carried (§5.1 step 7)
    op_id TEXT NOT NULL,
    PRIMARY KEY (account_id, kid, to_name)
) WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS key_device (
    account_id TEXT NOT NULL,        -- in the key: a restore replay may name a device whose row the
    device_id TEXT NOT NULL,         --   restore lost, and must not take another account's place
    epoch INTEGER NOT NULL,          -- the root it was added under
    seal_alg TEXT NOT NULL,          -- D-504: equal to device.seal_alg
    seal_public TEXT NOT NULL,       -- equal to device.seal_key
    link TEXT,                       -- the `chorus-linked/1` tag of a device that redeemed a Link
    mac TEXT NOT NULL,
    op_id TEXT NOT NULL,
    PRIMARY KEY (account_id, device_id)
) WITHOUT ROWID;

-- Shares (`kind = 'shares'`, threshold, holders) are stage 4 (E7), which brings its own migration.
CREATE TABLE IF NOT EXISTS key_recovery (
    account_id TEXT NOT NULL,
    rid TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('code')),
    alg TEXT NOT NULL,               -- D-504: 'p256' today
    public_key TEXT NOT NULL,        -- b64(SPKI(the code key))
    epoch INTEGER NOT NULL,          -- the root it was made under
    mac TEXT NOT NULL,
    op_id TEXT NOT NULL,
    PRIMARY KEY (account_id, rid)
) WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS device_link (
    code_hash TEXT PRIMARY KEY,      -- the device invite's code hash
    account_id TEXT NOT NULL,
    link TEXT NOT NULL,              -- RK wrapped under HKDF(L): the server can't open it
    link_kid TEXT NOT NULL,          -- kid(RK) of the root it wraps
    state TEXT NOT NULL DEFAULT 'pending' CHECK (state IN ('pending','redeemed','expired')),
    device_id TEXT,                  -- the device that redeemed it, once `redeemed`
    created_at INTEGER NOT NULL
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS device_link_account ON device_link (account_id, state);
