//! `chorus-server` — see docs/OPS.md §4 for the commands.

use std::path::PathBuf;

use clap::{Parser, Subcommand};

use chorus_server::{backup, config::Config, db, exports, seed};

/// mimalloc instead of the system allocator: the projections allocate a great deal per op, and a
/// 1M-op rebuild spent ~⅓ of its time in glibc's malloc and free (R26, NOTES.md).
#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[derive(Parser)]
#[command(name = "chorus-server", version, about = "Chorus server")]
struct Cli {
    /// Path to chorus.toml (defaults apply when missing).
    #[arg(long, global = true, default_value = "chorus.toml")]
    config: PathBuf,
    /// Development profile: port 5251, data in ./data-dev.
    #[arg(long, global = true)]
    dev: bool,
    /// No command: Chorus Home's double-click (install if needed, then open Chorus).
    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Subcommand)]
enum HeldCmd {
    Pause,
    Resume,
}

#[derive(Subcommand)]
enum Cmd {
    /// Pause or resume new decisions about held changes on this server.
    Held {
        #[command(subcommand)]
        action: HeldCmd,
    },
    /// Run the server (what the service runs).
    Serve,
    /// Run pending schema migrations (also done automatically by `serve`).
    Migrate,
    /// Integrity check and a short status report.
    Check,
    /// May this program use the data in a directory? It only reads, and may run beside the server. Exit code 0: yes,
    /// or there is no database yet. Anything else: no, and why. Ask it before you replace the program.
    MayUse {
        /// The data directory, or a backup; defaults to the configured data_dir.
        #[arg(long)]
        data: Option<PathBuf>,
    },
    /// After a restore: is the restore window open, and which devices are back (SYNC.md §7.3)?
    ReconcileStatus,
    /// Close the restore window: from now on, restore pushes count as the pusher's own ops.
    ReconcileClose,
    /// Rebuild every projection from the op log (with the server stopped: into a fresh file,
    /// then swapped in).
    Rebuild {
        /// Rewrite the live file in one big transaction instead (the old way; slower).
        #[arg(long)]
        in_place: bool,
    },
    /// Take an online SQLite and blob snapshot.
    Backup {
        /// Snapshot parent directory (defaults to backup.dir).
        #[arg(long)]
        to: Option<PathBuf>,
    },
    /// Verify a snapshot and restore it into a directory that does not exist yet.
    Restore {
        #[arg(long)]
        from: PathBuf,
        #[arg(long)]
        into: PathBuf,
        /// The data directory that the restored one replaces. It is only read: its purge.log goes on in the
        /// new directory, and what people deleted for good after the backup was taken stays deleted.
        #[arg(long)]
        old_data: Option<PathBuf>,
    },
    /// Export one account's op log, CSV tables or filtered SQLite copy.
    Export {
        #[arg(long)]
        account: String,
        #[arg(long, value_enum)]
        kind: ExportKind,
        /// Output directory; defaults to a new directory under data/exports.
        #[arg(long)]
        to: Option<PathBuf>,
    },
    /// Import an account from an export bundle made on another server (the server stopped):
    /// its history keeps its ids, authors and times; a clash or a damaged file refuses it all.
    ImportAccount {
        /// The bundle (`chorus-<handle>-<date>.zip` from Settings → Export).
        #[arg(long)]
        from: PathBuf,
        /// Use this handle here instead of the bundle's.
        #[arg(long)]
        handle: Option<String>,
        /// Check the bundle and this server and report; import nothing.
        #[arg(long)]
        check: bool,
    },
    /// Create representative ops in a new data directory for manual performance checks.
    Seed {
        #[arg(long, default_value_t = 300)]
        members: usize,
        #[arg(long, default_value_t = 20_000)]
        switches: usize,
        #[arg(long, default_value_t = 100_000)]
        messages: usize,
        /// New data directory; defaults to the configured data_dir and refuses an existing one.
        #[arg(long)]
        to: Option<PathBuf>,
    },
    /// Figma chat demo for visual checks only. Never use the real server's data directory.
    SeedDemo {
        /// Required new, isolated data directory; refuses even an empty existing directory.
        #[arg(long)]
        to: PathBuf,
    },
    /// Erase a message or an op for good (D-053): the op ids stay, their contents don't.
    /// Asks for confirmation unless --yes; logged to <data_dir>/purge.log.
    Purge {
        /// A message: all of its ops, ops that point at it, and reactions to it.
        #[arg(long, conflicts_with_all = ["op", "account"])]
        message: Option<String>,
        /// A whole non-admin account (e.g. a test account) and everything it wrote.
        #[arg(long, conflicts_with = "op")]
        account: Option<String>,
        /// One op.
        #[arg(long)]
        op: Option<String>,
        /// Go on even though the server is running: every server write fails for the duration
        /// (about a minute per GB), so prefer a quiet time or stopping the service.
        #[arg(long)]
        online: bool,
        #[arg(long)]
        yes: bool,
    },
    /// Chorus Home (D-071): install or update on this Windows PC (as administrator).
    Install {
        /// Don't open the browser afterwards.
        #[arg(long)]
        no_browser: bool,
    },
    /// Chorus Home: remove the service, shortcut and firewall rule. Data stays unless asked.
    Uninstall {
        #[arg(long)]
        delete_data: bool,
    },
    /// Chorus Home: run as the Windows service (the Service Control Manager starts this).
    Service,
    /// Create an invite link for a new system, person or device.
    Invite {
        #[arg(long, value_enum, default_value = "system")]
        kind: InviteArg,
        /// For device invites: the account to add a device to.
        #[arg(long)]
        account: Option<String>,
        /// Days until it expires.
        #[arg(long, default_value_t = 7)]
        days: i64,
        #[arg(long, default_value_t = 1)]
        uses: u32,
    },
    /// Operator powers (D-167): suspend, resume, set a file quota, or show an account.
    Account {
        #[command(subcommand)]
        action: AccountCmd,
    },
}

#[derive(Subcommand)]
enum AccountCmd {
    /// Read and export only; nothing is deleted, and every write is refused until `resume`.
    Suspend {
        /// The account id (or its handle, with or without @).
        account: String,
        /// Why: kept with the suspension and shown in `account show`.
        #[arg(long, default_value = "")]
        reason: String,
    },
    /// Let the account write again (idempotent).
    Resume { account: String },
    /// Set the account's stored-file quota in MiB, or `none` to go back to the config default;
    /// `0` means no limit for this account. Files already stored are untouched.
    Quota { account: String, value: String },
    /// What is recorded about the account: suspension, quota, file use and the operator log.
    Show { account: String },
    /// Rebuild a quarantined account's held-evidence ledger from its op log (D-546; server stopped).
    RepairHeld {
        /// The account id (or its handle, with or without @).
        account: String,
    },
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum InviteArg {
    System,
    Person,
    Device,
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum ExportKind {
    Full,
    Csv,
    Sqlite,
}

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    if matches!(cli.cmd, Some(Cmd::Service)) {
        // no console under the service manager: log next to chorus.toml
        let log = cli.config.parent().map(|d| d.join("chorus.log")).unwrap_or_else(|| "chorus.log".into());
        let file = std::fs::OpenOptions::new().create(true).append(true).open(log)?;
        tracing_subscriber::fmt()
            .with_env_filter(
                tracing_subscriber::EnvFilter::try_from_default_env()
                    .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
            )
            .with_ansi(false)
            .with_writer(std::sync::Mutex::new(file))
            .init();
    } else {
        // colour only on a terminal: the journal (systemd) and NSSM's log files get plain text
        tracing_subscriber::fmt()
            .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
            .with_ansi(std::io::IsTerminal::is_terminal(&std::io::stdout()))
            .init();
    }
    let Some(cmd) = cli.cmd else { return home_launcher() };
    let mut cfg = if cli.dev { Config::dev() } else { Config::load(Some(&cli.config))? };
    match cmd {
        // Chorus Home's settings page restarts the server with the new file (home.rs)
        Cmd::Serve => {
            // one server per data directory, and a lock the purge CLI can ask: a WAL-mode
            // `BEGIN EXCLUSIVE` cannot tell an idle server from a stopped one (round 3 finding 9)
            let _server_lock = chorus_server::server_lock::ServerLock::hold(&cfg)?;
            loop {
                let conn = chorus_server::open_for_server(&cfg, &_server_lock)?;
                if cli.dev && conn.query_row("SELECT count(*) = 0 FROM account", [], |r| r.get::<_, bool>(0))? {
                    let code = chorus_server::auth::create_invite(
                        &conn,
                        chorus_server::auth::InviteKind::System,
                        None,
                        "dev",
                        7 * 86_400_000,
                        10,
                        chorus_server::now_ms(),
                    )?;
                    println!("dev invite: {}/i/{code}", cfg.server.public_url.trim_end_matches('/'));
                }
                let fixed = chorus_server::auth::backfill_self_members(&conn, chorus_server::now_ms())?;
                if fixed > 0 {
                    tracing::info!(accounts = fixed, "gave person accounts their self member (D-003)");
                }
                let told = chorus_server::handles::backfill_account_handles(&conn, chorus_server::now_ms())?;
                if told > 0 {
                    tracing::info!(accounts = told, "wrote account handles into the op log (D-126)");
                }
                let made = chorus_server::handover::backfill(&conn, chorus_server::now_ms())?;
                if made > 0 {
                    tracing::info!(channels = made, "made Handover and Notes channels (D-132)");
                }
                let state = chorus_server::app::Shared::new(conn, cfg.clone())?;
                // a fresh runtime each time: dropping it ends the last run's background tasks
                cfg.server.runtime()?.block_on(chorus_server::app::serve(state))?;
                if !chorus_server::home::take_restart() {
                    break;
                }
                cfg = Config::load(Some(&cli.config))?;
            }
        }
        Cmd::Install { no_browser } => home_install(no_browser)?,
        Cmd::Uninstall { delete_data } => home_uninstall(delete_data)?,
        Cmd::Service => home_service(cli.config)?,
        Cmd::Migrate => {
            let conn = chorus_server::open_for_cli(&cfg)?;
            println!("schema version {}", db::schema_version(&conn)?);
            conn.execute_batch("PRAGMA optimize")?;
        }
        Cmd::Held { action } => {
            let mut conn = chorus_server::open_live_existing(&cfg)?;
            let tx = conn.transaction()?;
            let paused = matches!(action, HeldCmd::Pause);
            db::set_meta(&tx, chorus_server::held::PAUSE_KEY, if paused { "1" } else { "0" })?;
            tx.commit()?;
            println!(
                "Held review {}. Database: {}",
                if paused { "paused" } else { "resumed" },
                cfg.db_path().display()
            );
        }
        Cmd::Check => {
            let conn = chorus_server::open_live_existing(&cfg)?;
            let ok: String = conn.query_row("PRAGMA integrity_check", [], |r| r.get(0))?;
            let ops: i64 = conn.query_row("SELECT count(*) FROM op", [], |r| r.get(0)).unwrap_or(0);
            println!("integrity: {ok}\nschema version: {}\nops: {ops}", db::schema_version(&conn)?);
            println!("Held review paused: {}", chorus_server::held::review_paused(&conn)?);
            if chorus_server::reconcile::open(&conn, chorus_server::now_ms())? {
                println!("restore window: open (see chorus-server reconcile-status)");
            }
            // D-167: the same disk alarm /metrics and /admin/health carry; an alarm fails `check`,
            // so a nightly check on the server notices a filling disk.
            let report = chorus_server::disk::report(&cfg);
            let gib = |bytes: u64| bytes as f64 / (1u64 << 30) as f64;
            println!("disk alarm: below {:.1} GiB", gib(report.threshold_bytes));
            let mut alarmed = false;
            for (name, volume) in report.volumes() {
                match volume.free_bytes {
                    Some(free) => {
                        let on = volume.alarm == Some(true);
                        alarmed |= on;
                        println!("  {name}: {:.1} GiB free{}", gib(free), if on { " (ALARM)" } else { "" });
                    }
                    None => println!("  {name}: free space not reported on this platform"),
                }
            }
            if alarmed {
                anyhow::bail!(
                    "disk alarm: a volume is below {:.1} GiB free (D-167; `[server] disk_alarm_gb`)",
                    gib(report.threshold_bytes)
                );
            }
        }
        Cmd::MayUse { data } => {
            let dir = data.unwrap_or(cfg.server.data_dir);
            anyhow::ensure!(dir.is_dir(), "there is no directory {}", dir.display());
            match chorus_server::may_use_data(&dir)? {
                0 => println!("there is no database in {} yet", dir.display()),
                _ => println!("this program can use the data in {}", dir.display()),
            }
        }
        Cmd::ReconcileStatus => {
            use chorus_server::reconcile;
            let conn = chorus_server::open_for_cli(&cfg)?;
            let now = chorus_server::now_ms();
            let ago = |t: i64| {
                let days = (now - t) as f64 / 86_400_000.0;
                if days < 1.0 { format!("{:.0} h ago", days * 24.0) } else { format!("{days:.0} d ago") }
            };
            match reconcile::closes_at(&conn, now)? {
                None => println!("restore window: closed"),
                Some(end) => println!(
                    "restore window: open; closes by itself in {:.1} days (or: chorus-server reconcile-close)",
                    (end - now) as f64 / 86_400_000.0
                ),
            }
            let devices = reconcile::devices(&conn)?;
            let waiting = devices.iter().filter(|d| d.back_at.is_none()).count();
            for d in &devices {
                let seen = d.last_seen_at.map_or("never seen".to_string(), |t| format!("seen {}", ago(t)));
                let back = d.back_at.map_or("not back yet".to_string(), |t| format!("back {}", ago(t)));
                println!("  {:<16} {:<20} {:<8} {seen:<16} {back}", d.account, d.name, d.platform);
            }
            println!("{} of {} devices back", devices.len() - waiting, devices.len());
        }
        Cmd::ReconcileClose => {
            let conn = chorus_server::open_for_cli(&cfg)?;
            chorus_server::reconcile::close(&conn)?;
            println!("restore window closed");
        }
        Cmd::Rebuild { in_place } => {
            let _server_lock = chorus_server::server_lock::ServerLock::try_hold(&cfg)?;
            let t = std::time::Instant::now();
            let (mut conn, auto_rebuilt) = chorus_server::open_for_rebuild(&cfg, &_server_lock, in_place)?;
            let n = if let Some(ops) = auto_rebuilt {
                ops
            } else if in_place {
                chorus_server::project::rebuild(&mut conn)?
            } else {
                drop(conn);
                chorus_server::project::rebuild_swap(&cfg.db_path())?
            };
            println!("re-projected {n} ops in {:.1?}", t.elapsed());
        }
        Cmd::Backup { to } => {
            // A snapshot of a database this build has not migrated would be one only a migrating
            // restore can read; the server migrates at start, so the operator starts it once and
            // backs up after (round 4 finding 2). One plain message, before anything is written.
            let live = chorus_server::open_live_existing(&cfg)?;
            let pending = db::pending_migrations(&live)?;
            drop(live);
            anyhow::ensure!(pending == 0, "the database needs migrating first: start the server once, then back up");
            // Always a copy, even with nothing new since the last one (D-484): rotation bounds the
            // copies, not a skip.
            let snapshot = backup::create(&cfg, to.as_deref())?;
            println!("{}", snapshot.display());
            if to.is_none() {
                if let Err(error) = backup::rotate(&cfg) {
                    eprintln!("warning: the backup was published but rotation kept every copy: {error:#}");
                }
                if let Err(error) = backup::rotate_pre_migration(&cfg) {
                    eprintln!(
                        "warning: the backup was published but old pre-migration copies were not rotated: {error:#}"
                    );
                }
            }
        }
        Cmd::Restore { from, into, old_data } => {
            let held = backup::restore_over(&from, &into, old_data.as_deref())?;
            println!("restored to {}", into.display());
            println!("{}", chorus_server::remap::share::RESTORE_NOTE);
            for line in held.report() {
                println!("{line}");
            }
        }
        Cmd::Export { account, kind, to } => {
            let conn = chorus_server::open_live_existing(&cfg)?;
            let exists: bool =
                conn.query_row("SELECT EXISTS(SELECT 1 FROM account WHERE id = ?1)", [&account], |r| r.get(0))?;
            anyhow::ensure!(exists, "account does not exist: {account}");
            let export = exports::Export::begin(&cfg, &account, to.as_deref())?;
            if to.is_some() {
                // (in the default place the next deletion takes it away)
                eprintln!(
                    "writing to {} first; if this command is stopped, delete that folder yourself",
                    export.staging().display()
                );
            }
            let sqlite = export.sqlite();
            let out = export.write(&conn, |write| {
                match kind {
                    ExportKind::Full => write("ops.jsonl", exports::ops_jsonl(&conn, &account)?)?,
                    ExportKind::Csv => {
                        for name in exports::CSV_NAMES {
                            write(&format!("{name}.csv"), exports::csv(&conn, &account, name)?.expect("known CSV"))?;
                        }
                    }
                    ExportKind::Sqlite => {
                        write("account.sqlite", sqlite(&conn)?)?;
                    }
                }
                Ok(())
            })?;
            println!("{}", out.display());
        }
        Cmd::ImportAccount { from, handle, check } => {
            let mut conn = chorus_server::open_for_cli(&cfg)?;
            // the server must be stopped: it would otherwise miss what arrives under it
            conn.execute_batch("PRAGMA busy_timeout = 0; PRAGMA main.locking_mode = EXCLUSIVE")?;
            conn.execute_batch("BEGIN EXCLUSIVE; COMMIT")
                .map_err(|_| anyhow::anyhow!("the database is in use (is the server running?); stop it first"))?;
            let opts = chorus_server::import::Options { handle, check_only: check };
            let report = chorus_server::import::import_account(&cfg, &mut conn, &from, &opts, chorus_server::now_ms())?;
            if check {
                println!("the bundle is sound and nothing clashes; it would import:");
            } else {
                println!("imported:");
            }
            print!("{report}");
        }
        Cmd::Seed { members, switches, messages, to } => {
            let mut seed_cfg = cfg;
            if let Some(path) = to {
                seed_cfg.server.data_dir = path;
            }
            let result = seed::run(&seed_cfg, seed::Counts { members, switches, messages })?;
            println!(
                "seeded {} ops for account {} in {}",
                result.ops,
                result.account_id,
                seed_cfg.server.data_dir.display()
            );
        }
        Cmd::SeedDemo { to } => {
            let mut seed_cfg = cfg;
            seed_cfg.server.data_dir = to;
            let result = seed::demo::run(&seed_cfg)?;
            println!("DEMO ONLY — never use this data on the real server.");
            println!("seeded {} ops in {}", result.ops, seed_cfg.server.data_dir.display());
            for (handle, account) in &result.accounts {
                println!("account {handle}: {account}");
            }
            println!("Configure an isolated server with data_dir pointing to this directory, then run:");
            println!("chorus-server --config <toml> invite --kind device --account {}", result.accounts[0].1);
            println!("<toml> must be the isolated demo server's config (see docs/OPS.md).");
            println!("Quiet room: notifications off. Amarynthe: 12 General messages after her read mark.");
            println!("Account unread badges count other accounts only: see shared spaces and the Junipers DM.");
            println!("Skipped: internal account unread badges (same-account messages are excluded by clients).");
        }
        Cmd::Purge { message, op, account, online, yes } => {
            use chorus_server::purge::{self, Target};
            let (target, asked) = match (message, op, account) {
                (Some(m), None, None) => (Target::Message(m.clone()), format!("message {m}")),
                (None, Some(o), None) => (Target::Op(o.clone()), format!("op {o}")),
                (None, None, Some(a)) => (Target::Account(a.clone()), format!("account {a}")),
                _ => anyhow::bail!("say what to purge: --message <id>, --op <id> or --account <id>"),
            };
            // never migrate here: the pre-migration snapshot would keep what this erases (D-458)
            let mut conn = chorus_server::open_live_existing(&cfg)?;
            anyhow::ensure!(
                db::pending_migrations(&conn)? == 0,
                "the database needs migrating first: start the server once (it backs up and migrates), then purge"
            );
            // A running server holds `.server.lock` for its whole run: ask it before anything is
            // finished or written, so an idle server is never missed (a WAL-mode BEGIN EXCLUSIVE
            // succeeds against it) and an earlier purge's work is not run under it (round 3
            // finding 9). `--online` is the operator saying they know.
            if !online && chorus_server::server_lock::held(&cfg)? {
                anyhow::bail!(
                    "a server is running on this data directory (it holds {}). A purge while it runs stops \
                     every server write for about a minute per GB; stop the service first, or pass --online \
                     to go on anyway",
                    cfg.server.data_dir.join(chorus_server::server_lock::FILE).display()
                );
            }
            // A purge an earlier run could not finish is finished here first, whatever this
            // command then finds to purge (D-462).
            let finished = purge::finish_pending(&cfg, &conn)?;
            if let Some(p) = &finished {
                println!(
                    "finished an earlier purge ({} op(s), asked {}): its files, its audit line and the scrub are done",
                    p.ids.len(),
                    p.asked
                );
            }
            if let Err(error) = purge::check(&conn, &target) {
                // "purged before" only when it was THIS account that the finished purge erased: an
                // untouched admin id or a typo must still report its own error (round 3 finding 9)
                if matches!(target, Target::Account(a) if finished.as_ref().and_then(|p| p.account.as_deref()) == Some(a.as_str()))
                {
                    println!("nothing left to purge for {asked}: it was purged before");
                    return Ok(());
                }
                return Err(error);
            }
            let ids = purge::ops_for(&conn, &target)?;
            let whole_account = matches!(target, Target::Account(_));
            if whole_account {
                println!("This removes account {} with its devices, sessions, tokens and webhooks.", asked);
                println!("Shared spaces it created disappear for everyone in them.");
            }
            if ids.is_empty() && !whole_account {
                println!("nothing to purge for {asked}");
                return Ok(());
            }
            println!("This erases {} op(s) for {asked} from the server for good.", ids.len());
            println!("Devices that already synced them keep their copies. Projections are rebuilt.");
            // what a purge cannot reach, said plainly (M4, M5, D-460, round 7 finding 3)
            let (nightly, pre, checks) = backup::snapshots_before_purge(&cfg);
            let aside_copies = chorus_server::project::archived_set_aside_copies(&cfg.db_path());
            let listed: std::collections::HashSet<std::path::PathBuf> = nightly.iter().cloned().collect();
            if !nightly.is_empty() || !pre.is_empty() || !checks.is_empty() {
                println!(
                    "{} backup snapshot(s), {} pre-migration snapshot(s) and {} restore check(s) predate this purge \
                     and keep a copy of it until rotation removes them (see docs/OPS.md §5).",
                    nightly.len(),
                    pre.len(),
                    checks.len()
                );
            }
            if !aside_copies.is_empty() {
                println!(
                    "{} archived pre-rebuild database copy/copies in {} predate this purge and keep a copy of it \
                     until you delete them (see docs/OPS.md §5).",
                    aside_copies.len(),
                    cfg.server.data_dir.display()
                );
            }
            // A running server holds the database: every write of it fails for the whole purge
            // (about a minute per GB), so refusing unless the operator asked for it is the safe
            // default (M3).
            let live = {
                let free = conn.execute_batch("PRAGMA busy_timeout = 0; BEGIN EXCLUSIVE; COMMIT").is_ok();
                let _ = conn.execute_batch("PRAGMA busy_timeout = 5000");
                !free
            };
            if live && !online {
                anyhow::bail!(
                    "the database is in use (is the server running?). A purge while it runs stops every server \
                     write for about a minute per GB; run it at a quiet time, stop the service first, or pass \
                     --online to go on anyway"
                );
            }
            println!(
                "Writes stop for the whole purge: about a minute per GB of database. Devices retry; web \
                 actions fail. The scrub rebuilds the database on disk, so free about twice its size \
                 there; it does not need that much RAM."
            );
            println!("Quotes and forwards of a purged message are other people's own copies and stay (D-460).");
            if !yes {
                print!("Type purge to go on: ");
                std::io::Write::flush(&mut std::io::stdout())?;
                let mut answer = String::new();
                std::io::stdin().read_line(&mut answer)?;
                if answer.trim() != "purge" {
                    println!("nothing changed");
                    return Ok(());
                }
            }
            let done = purge::run(&cfg, &mut conn, &target, &asked)?;
            // A snapshot published while this purge was pending - after the listing above, before
            // the commit - also keeps a copy of it: name it, so the operator knows every copy that
            // predates the commit (Astra R6-6).
            let cutoff = backup::generation(&conn).unwrap_or(0);
            let late: Vec<_> = backup::snapshots(&cfg.backup_dir())
                .unwrap_or_default()
                .into_iter()
                .filter(|path| !listed.contains(path) && backup::snapshot_generation(path).is_some_and(|g| g < cutoff))
                .collect();
            if !late.is_empty() {
                println!(
                    "{} backup snapshot(s) were published while this purge was pending and keep a copy of it until \
                     rotation removes them (see docs/OPS.md 5).",
                    late.len()
                );
            }
            println!("purged {} op(s); logged to {}", done.len(), cfg.server.data_dir.join("purge.log").display());
        }
        Cmd::Invite { kind, account, days, uses } => {
            use chorus_server::auth::{self, InviteKind};
            let conn = chorus_server::open_for_cli(&cfg)?;
            let kind = match kind {
                InviteArg::System => InviteKind::System,
                InviteArg::Person => InviteKind::Person,
                InviteArg::Device => InviteKind::Device,
            };
            if kind == InviteKind::Device && account.is_none() {
                anyhow::bail!("--account is required for device invites");
            }
            // D-167 (G5): a suspended account enrolls no new device (its existing devices still
            // sign in and read). The operator is told plainly; the API's answer stays an
            // indistinguishable invalid code.
            let mut invite_account = account.clone();
            if kind == InviteKind::Device {
                let given = account.as_deref().unwrap_or_default();
                let (id, _) = chorus_server::accounts::resolve(&conn, given)?;
                anyhow::ensure!(
                    !chorus_server::accounts::suspended(&conn, &id)?,
                    "{id} is suspended: its devices can sign in and read, but no new device may be enrolled \
                     until it is resumed"
                );
                // Store the id, not what the operator typed: they may know the handle, but the
                // invite's account (and the link's, D-153) has to name the account itself.
                invite_account = Some(id);
            }
            let code = auth::create_invite(
                &conn,
                kind,
                invite_account.as_deref(),
                "cli",
                days * 24 * 3_600_000,
                uses,
                chorus_server::now_ms(),
            )?;
            println!("{}/i/{code}", cfg.server.public_url.trim_end_matches('/'));
            if let Some(lan) = chorus_server::tls::home_invite(&cfg, &code) {
                println!("on the home wifi (phones): {lan}");
            }
        }
        Cmd::Account { action } => account_command(&cfg, action)?,
    }
    Ok(())
}

/// `chorus-server account …` (D-167). Resolves a handle or an id, refuses an admin account (the
/// operator would shut themselves out of the server's own administration), and prints what changed.
fn account_command(cfg: &Config, action: AccountCmd) -> anyhow::Result<()> {
    use chorus_server::accounts;
    let conn = chorus_server::open_for_cli(cfg)?;
    let now = chorus_server::now_ms();
    let resolve = |given: &str| accounts::resolve(&conn, given);
    match action {
        AccountCmd::Suspend { account, reason } => {
            let (id, admin) = resolve(&account)?;
            anyhow::ensure!(
                !admin,
                "{id} is an admin account: suspending it would shut the operator out of the server"
            );
            let changed = accounts::suspend(&conn, &id, &reason, now)?;
            if changed {
                tracing::info!(account = %id, %reason, "account suspended (D-167: read and export only)");
                println!("{id}: suspended{}", if reason.is_empty() { String::new() } else { format!(" ({reason})") });
            } else {
                println!("{id}: already suspended");
            }
        }
        AccountCmd::Resume { account } => {
            let (id, _) = resolve(&account)?;
            if accounts::resume(&conn, &id, now)? {
                tracing::info!(account = %id, "account resumed");
                println!("{id}: resumed");
            } else {
                println!("{id}: not suspended");
            }
        }
        AccountCmd::Quota { account, value } => {
            let (id, _) = resolve(&account)?;
            let quota = match value.to_lowercase().as_str() {
                "none" | "default" => None,
                other => {
                    let mb: u64 = other
                        .parse()
                        .map_err(|_| anyhow::anyhow!("quota is MiB (whole number, 0 = no limit) or `none`"))?;
                    Some(mb.saturating_mul(1024 * 1024))
                }
            };
            accounts::set_quota(&conn, &id, quota, now)?;
            let effective = accounts::quota_bytes(&conn, cfg, &id)?;
            println!("{id}: quota {}", if effective == 0 { "none".to_string() } else { format!("{effective} bytes") });
        }
        AccountCmd::Show { account } => {
            let (id, admin) = resolve(&account)?;
            let status = accounts::status(&conn, &id)?.unwrap_or(accounts::Status {
                suspended_at: None,
                reason: String::new(),
                quota_bytes: None,
            });
            let (used, files) = accounts::usage(&conn, &id)?;
            let effective = accounts::quota_bytes(&conn, cfg, &id)?;
            let source = match status.quota_bytes {
                Some(0) => "override:none",
                Some(_) => "override",
                None => "config",
            };
            let recent: Vec<serde_json::Value> = accounts::records(&conn, &id, 10)?
                .into_iter()
                .map(|r| serde_json::json!({"at": r.at, "action": r.action, "detail": r.detail}))
                .collect();
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "account": id,
                    "admin": admin,
                    "suspended": status.suspended_at.is_some(),
                    "suspended_at": status.suspended_at,
                    "suspend_reason": status.reason,
                    "quota_bytes": effective,
                    "quota_source": source,
                    "used_bytes": used,
                    "files": files,
                    "operator_log": recent,
                }))?
            );
        }
        AccountCmd::RepairHeld { account } => {
            anyhow::ensure!(
                !chorus_server::server_lock::held(cfg)?,
                "a server is running on this data directory; stop the service before running `account repair-held`"
            );
            let (id, _) = resolve(&account)?;
            let r = chorus_server::held::repair_account(&conn, &id)?;
            if let Some(why) = r.still_quarantined {
                anyhow::bail!(
                    "{id}: held ledger could not be repaired without showing something that was held ({why}). \
                     The account stays quarantined: its owner sees their history, followers and spaces see nothing, \
                     and backups go on. Restoring an earlier backup is the only other way back"
                );
            }
            if r.repaired {
                println!(
                    "{id}: held ledger repaired ({} item(s), erase fence seq {}); restart the server to resume sharing",
                    r.items, r.fence_seq
                );
                if r.withheld > 0 {
                    println!(
                        "{} change(s) could not be proven and stay hidden from followers and spaces until the owner \
                         confirms them or records a new switch",
                        r.withheld
                    );
                }
            } else {
                println!("{id}: held ledger is in order (nothing to repair)");
            }
        }
    }
    Ok(())
}

// ─── Chorus Home (D-071, docs/HOME.md) ───────────────────────────────────────

#[cfg(windows)]
fn home_launcher() -> anyhow::Result<()> {
    use chorus_server::home_install as hi;
    let layout = hi::Layout::windows();
    if !hi::installed() {
        println!("Installing Chorus Home… Windows will ask for permission.");
        anyhow::ensure!(hi::run_elevated(&["install", "--no-browser"])?, "Chorus Home wasn't installed");
    }
    // opened from this (not elevated) process: the browser runs as the person, not as admin
    let port = hi::installed_port(&layout).unwrap_or(5250);
    std::thread::sleep(std::time::Duration::from_secs(2));
    hi::open_browser(port);
    Ok(())
}

#[cfg(not(windows))]
fn home_launcher() -> anyhow::Result<()> {
    anyhow::bail!("give a command (chorus-server --help); Chorus Home's installer is Windows-only for now")
}

#[cfg(windows)]
fn home_install(no_browser: bool) -> anyhow::Result<()> {
    use chorus_server::home_install as hi;
    if !hi::elevated() {
        let mut args = vec!["install"];
        if no_browser {
            args.push("--no-browser");
        }
        anyhow::ensure!(hi::run_elevated(&args)?, "Chorus Home wasn't installed");
        return Ok(());
    }
    let port = hi::install(&hi::Layout::windows())?;
    println!("Chorus Home is running: http://localhost:{port}/");
    if !no_browser {
        hi::open_browser(port);
    }
    Ok(())
}

#[cfg(windows)]
fn home_uninstall(delete_data: bool) -> anyhow::Result<()> {
    use chorus_server::home_install as hi;
    if !hi::elevated() {
        let mut args = vec!["uninstall"];
        if delete_data {
            args.push("--delete-data");
        }
        anyhow::ensure!(hi::run_elevated(&args)?, "Chorus Home wasn't removed");
        return Ok(());
    }
    let layout = hi::Layout::windows();
    hi::uninstall(&layout, delete_data)?;
    if delete_data {
        println!("Chorus Home and its data were removed.");
    } else {
        println!("Chorus Home was removed. Your data is still in {}.", layout.data_root.display());
    }
    Ok(())
}

#[cfg(windows)]
fn home_service(config: PathBuf) -> anyhow::Result<()> {
    chorus_server::home_install::run_service(config)
}

#[cfg(not(windows))]
fn home_install(_: bool) -> anyhow::Result<()> {
    anyhow::bail!("Chorus Home's installer is Windows-only for now (docs/HOME.md)")
}

#[cfg(not(windows))]
fn home_uninstall(_: bool) -> anyhow::Result<()> {
    anyhow::bail!("Chorus Home's installer is Windows-only for now (docs/HOME.md)")
}

#[cfg(not(windows))]
fn home_service(_: PathBuf) -> anyhow::Result<()> {
    anyhow::bail!("the service mode is Windows-only")
}
