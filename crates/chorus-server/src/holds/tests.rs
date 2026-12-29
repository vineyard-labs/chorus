use super::*;

const MINUTE: i64 = 60_000;

fn conn() -> Connection {
    let conn = crate::db::open_memory().unwrap();
    conn.execute_batch("CREATE TABLE done(x)").unwrap();
    conn
}

fn count(conn: &Connection) -> i64 {
    conn.query_row("SELECT count(*) FROM done", [], |r| r.get(0)).unwrap()
}

fn attempt(holds: &mut Holds, conn: &Connection, key: &str, now: i64, ok: bool) -> anyhow::Result<Option<()>> {
    let keys = [key.to_string()];
    holds.run(conn, now, &Unit { part: Part::Switches, account: "a", keys: &keys }, || {
        conn.execute("INSERT INTO done VALUES (1)", [])?;
        anyhow::ensure!(ok, "no");
        Ok(())
    })
}

/// The pause doubles from a minute to an hour; success ends it, and the next failure starts over.
#[test]
fn the_pause_doubles_to_an_hour_and_success_ends_it() {
    let (conn, mut holds) = (conn(), Holds::default());
    let key = ["k".to_string()];
    let mut now = 1_000;
    for minutes in [1, 2, 4, 8, 16, 32, 60, 60, 60] {
        assert!(attempt(&mut holds, &conn, "k", now, false).unwrap().is_none());
        assert!(holds.end_pass(now).is_some());
        assert!(holds.holds(Part::Switches, &key, now + minutes * MINUTE - 1), "{minutes}");
        assert_eq!(holds.keys(Part::Switches, now), key);
        assert!(holds.keys(Part::Activity, now).is_empty());
        now += minutes * MINUTE;
        assert!(!holds.holds(Part::Switches, &key, now), "{minutes}");
    }
    assert_eq!(count(&conn), 0, "a failed unit leaves nothing");
    assert!(attempt(&mut holds, &conn, "k", now, true).unwrap().is_some());
    assert!(holds.held.is_empty() && holds.end_pass(now).is_none() && count(&conn) == 1);
    attempt(&mut holds, &conn, "k", now, false).unwrap();
    assert!(!holds.holds(Part::Switches, &key, now + MINUTE));
}

/// What never comes up again is forgotten, and a clock set back holds nothing for longer than a pause.
#[test]
fn a_hold_does_not_outlive_its_use() {
    let (conn, mut holds) = (conn(), Holds::default());
    let now = 100 * LONGEST_PAUSE_MS;
    attempt(&mut holds, &conn, "k", now, false).unwrap();
    assert!(!holds.holds(Part::Switches, &["k".into()], now - 50 * LONGEST_PAUSE_MS));
    holds.end_pass(now + MINUTE);
    assert_eq!(holds.held.len(), 1, "it can still fail again, for longer");
    holds.end_pass(now + MINUTE + LONGEST_PAUSE_MS);
    assert!(holds.held.is_empty());
}

/// A failure in what the account's units share holds the account, once; another failure its own keys.
#[test]
fn an_accounts_own_failure_holds_the_account() {
    let (conn, mut holds) = (conn(), Holds::default());
    let keys = ["line".to_string()];
    let unit = Unit { part: Part::Switches, account: "a", keys: &keys };
    let shared = || Err::<(), _>(of_account(anyhow::anyhow!("no")));
    assert!(holds.run(&conn, 0, &unit, shared).unwrap().is_none());
    assert_eq!(holds.keys(Part::Switches, 0), ["a"]);
}

/// The database's own failure holds nothing back and ends the pass; a panic is the unit's failure, and
/// leaves no transaction open.
#[test]
fn the_databases_failure_is_nobodys_and_a_panic_is_its_units() {
    let (conn, mut holds) = (conn(), Holds::default());
    let keys = ["k".to_string()];
    let unit = Unit { part: Part::Spaces, account: "a", keys: &keys };
    for code in [rusqlite::ErrorCode::DiskFull, rusqlite::ErrorCode::DatabaseCorrupt, rusqlite::ErrorCode::DatabaseBusy]
    {
        let error = || rusqlite::Error::SqliteFailure(rusqlite::ffi::Error { code, extended_code: 0 }, None);
        assert!(holds.run(&conn, 0, &unit, || Err::<(), _>(error().into())).is_err());
        assert!(holds.part(Part::Spaces, Err::<(), _>(error().into())).is_err());
    }
    assert!(holds.held.is_empty() && holds.first.is_none());
    let panics = || -> anyhow::Result<()> {
        conn.execute("INSERT INTO done VALUES (1)", [])?;
        panic!("injected")
    };
    assert!(holds.run(&conn, 0, &unit, panics).unwrap().is_none());
    assert!(conn.is_autocommit() && count(&conn) == 0 && holds.holds(Part::Spaces, &keys, 1));
}

/// The log says what sort of failure it was, never what it quotes.
#[test]
fn the_log_quotes_nothing() {
    let conn = conn();
    let json = serde_json::from_str::<u8>("\"Kai\"").unwrap_err();
    assert!(json.to_string().contains("Kai"), "the trap");
    let sql = conn.execute("SELECT Kai", []).unwrap_err();
    for (error, said) in [
        (anyhow::Error::from(json).context("Kai"), "json"),
        (sql.into(), "sqlite 1"),
        (anyhow::anyhow!("Kai"), "other"),
    ] {
        assert_eq!(kind(&error), said);
    }
}
