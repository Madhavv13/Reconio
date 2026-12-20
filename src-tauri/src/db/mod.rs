//! SQLite storage (PRD §10). Layout under the data folder:
//!
//! ```text
//! Reconio/
//!   app.db
//!   engagements/<uuid>/engagement.db, logs/, backups/
//! ```

use crate::error::{AppError, AppResult, ErrorCode};
use rusqlite::config::DbConfig;
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

pub const APP_MIGRATIONS: &[&str] = &[include_str!("sql/app_v1.sql")];
pub const ENGAGEMENT_MIGRATIONS: &[&str] = &[
    include_str!("sql/engagement_v1.sql"),
    include_str!("sql/engagement_v2.sql"),
    include_str!("sql/engagement_v3.sql"),
    include_str!("sql/engagement_v4.sql"),
];

pub fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// The default data folder: `<OS data dir>/Reconio`. `RECONIO_DATA_DIR` overrides it (tests, portable use).
pub fn default_data_dir(os_data_dir: PathBuf) -> PathBuf {
    std::env::var_os("RECONIO_DATA_DIR").map(PathBuf::from).unwrap_or_else(|| os_data_dir.join("Reconio"))
}

/// Hardening for a database file that may not be Reconio's own (a copy someone hands over, a restored
/// backup): the schema is not trusted to run application functions, and defensive mode refuses
/// writes to shadow tables and to the schema through `writable_schema`.
fn harden(conn: &Connection) -> AppResult<()> {
    conn.pragma_update(None, "trusted_schema", "OFF")?;
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true)?;
    Ok(())
}

/// Opens a database with Reconio's settings: WAL and synchronous=NORMAL (NFR-R1), foreign keys on.
pub fn open(path: &Path) -> AppResult<Connection> {
    let conn = Connection::open(path)?;
    harden(&conn)?;
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    // Switching to WAL while another connection does the same fails at once with "locked", without
    // waiting on the busy timeout, so wait here.
    let give_up = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        match conn.pragma_update(None, "journal_mode", "WAL") {
            Err(rusqlite::Error::SqliteFailure(f, _)) if f.code == rusqlite::ErrorCode::DatabaseBusy && std::time::Instant::now() < give_up => {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            other => break other?,
        }
    }
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    Ok(conn)
}

fn user_version(conn: &Connection) -> AppResult<usize> {
    Ok(conn.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))?.max(0) as usize)
}

/// A copy of the database for UPD-04, in `dir`. The name carries the target version and the time;
/// a second copy in the same second gets a number, so a retry after a failure is never blocked.
fn backup(conn: &Connection, dir: &Path, target: usize) -> AppResult<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let stamp = now();
    let mut file = dir.join(format!("before-v{target}-{stamp}.db"));
    let mut n = 1;
    while file.exists() {
        n += 1;
        file = dir.join(format!("before-v{target}-{stamp}-{n}.db"));
    }
    conn.execute("VACUUM INTO ?1", [file.to_string_lossy()])?;
    Ok(file)
}

/// Brings a database up to the latest schema. Migrations are forward only. An existing database is
/// copied to `backup_dir` first (UPD-04), then every pending migration runs in one transaction:
/// if any statement fails, the transaction rolls back and the database is exactly as it was
/// (SQLite DDL is transactional, and so is `user_version`). The error says so.
pub fn migrate(conn: &mut Connection, migrations: &[&str], backup_dir: Option<&Path>) -> AppResult<()> {
    let target = migrations.len();
    if user_version(conn)? == target {
        return Ok(());
    }
    // One opener at a time per process: the active engagement and a run open the same file when
    // Reconio starts. The second one waits here, then finds the schema current and writes no copy.
    let _one_at_a_time = MIGRATING.lock().unwrap_or_else(|p| p.into_inner());
    let version = user_version(conn)?;
    if version > target {
        return Err(AppError::new(ErrorCode::Db, format!("This database was written by a newer Reconio (schema v{version}). Update Reconio to open it.")));
    }
    if version == target {
        return Ok(());
    }
    let mut saved: Option<PathBuf> = None;
    if version > 0
        && let Some(dir) = backup_dir
    {
        // `VACUUM INTO` cannot run inside a transaction, so the copy is made just before the write lock
        // is taken. If another process migrated in between, the copy is removed again below.
        saved = Some(backup(conn, dir, target).map_err(|e| {
            AppError::new(ErrorCode::Db, format!("Reconio could not copy the database before upgrading it ({}). Nothing was changed.", e.message))
        })?);
    }
    // Foreign keys are off while the schema changes (the pragma does nothing inside a transaction)
    // and checked in full before the commit; see engagement_v4.sql.
    let keys_were_on = conn.pragma_query_value(None, "foreign_keys", |r| r.get::<_, i64>(0))? == 1;
    if keys_were_on {
        conn.pragma_update(None, "foreign_keys", "OFF")?;
    }
    let result = apply(conn, migrations, saved.as_deref());
    if keys_were_on {
        conn.pragma_update(None, "foreign_keys", "ON")?;
    }
    result
}

/// The transactional half of `migrate`: all pending migrations, or none.
fn apply(conn: &mut Connection, migrations: &[&str], saved: Option<&Path>) -> AppResult<()> {
    let target = migrations.len();
    // IMMEDIATE takes the write lock now, and the version is read again under it: two connections
    // that start together must not both apply the same migration.
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let version = user_version(&tx)?;
    if version >= target {
        drop(tx);
        if let Some(copy) = saved {
            let _ = std::fs::remove_file(copy);
        }
        return Ok(());
    }
    for (i, m) in migrations.iter().enumerate().skip(version) {
        tx.execute_batch(m).map_err(|e| {
            let kept = match &saved {
                Some(_) => " A copy from before the upgrade is in the backups folder.",
                None => "",
            };
            AppError::new(
                ErrorCode::Db,
                format!("Upgrading the database to schema v{} failed ({e}). Reconio undid the upgrade, so your data is unchanged.{kept} Please report this problem.", i + 1),
            )
        })?;
    }
    let broken: Option<String> = tx.query_row("PRAGMA foreign_key_check", [], |r| r.get(0)).optional()?;
    if let Some(table) = broken {
        return Err(AppError::new(
            ErrorCode::Db,
            format!(
                "Upgrading the database left rows in {table} that point at rows which do not exist. Reconio undid the upgrade, so your data is unchanged. Please report this problem."
            ),
        ));
    }
    tx.pragma_update(None, "user_version", target as i64)?;
    tx.commit()?;
    Ok(())
}

/// Serializes migrations inside this process (see `migrate`).
static MIGRATING: Mutex<()> = Mutex::new(());

/// NFR-R3: `PRAGMA quick_check`. None when the database is sound, else the first problem found
/// (a database too damaged to read counts as unsound).
pub fn quick_check(path: &Path) -> Option<String> {
    let result = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).and_then(|c| {
        c.busy_timeout(std::time::Duration::from_secs(5))?;
        let mut st = c.prepare("PRAGMA quick_check")?;
        let rows = st.query_map([], |r| r.get::<_, String>(0))?.collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    });
    match result {
        Ok(rows) if rows.len() == 1 && rows[0] == "ok" => None,
        Ok(rows) => Some(rows.into_iter().next().unwrap_or_else(|| "no result from the check".into())),
        Err(e) => Some(e.to_string()),
    }
}

/// Engagement folders whose database failed the integrity check. Every connection that Reconio
/// opens for such a folder is read-only (`open_for`), so nothing can write to a damaged file.
static READ_ONLY: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

fn read_only_list() -> std::sync::MutexGuard<'static, Vec<PathBuf>> {
    READ_ONLY.lock().unwrap_or_else(|p| p.into_inner())
}

pub fn set_read_only(folder: &Path, on: bool) {
    let mut list = read_only_list();
    list.retain(|f| f != folder);
    if on {
        list.push(folder.to_path_buf());
    }
}

pub fn is_read_only(folder: &Path) -> bool {
    read_only_list().iter().any(|f| f == folder)
}

/// A read-only connection: no pragmas that write, no migration.
pub fn open_read_only(path: &Path) -> AppResult<Connection> {
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    harden(&conn)?;
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    Ok(conn)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn fresh_databases_reach_the_latest_version() {
        let dir = tempfile::tempdir().unwrap();
        for (name, migs) in [("app.db", APP_MIGRATIONS), ("engagement.db", ENGAGEMENT_MIGRATIONS)] {
            let mut c = open(&dir.path().join(name)).unwrap();
            migrate(&mut c, migs, Some(dir.path())).unwrap();
            let v: i64 = c.pragma_query_value(None, "user_version", |r| r.get(0)).unwrap();
            assert_eq!(v as usize, migs.len());
            // Running again is a no-op.
            migrate(&mut c, migs, Some(dir.path())).unwrap();
        }
    }

    /// Schema v3 (program rules): an engagement database written by v2 keeps its data, gets the
    /// header table, and is copied to backups first (UPD-04).
    #[test]
    fn engagement_v2_upgrades_to_v3_and_keeps_its_data() {
        let dir = tempfile::tempdir().unwrap();
        let mut c = open(&dir.path().join("engagement.db")).unwrap();
        migrate(&mut c, &ENGAGEMENT_MIGRATIONS[..2], None).unwrap();
        c.execute("INSERT INTO meta (key, value) VALUES ('engagement_id', 'e1')", []).unwrap();
        c.execute("INSERT INTO scope_rule (kind, effect, pattern, normalized, created_at) VALUES ('domain', 'in', 'acme.example', 'acme.example', 1)", [])
            .unwrap();
        assert!(c.prepare("SELECT name FROM program_header").is_err(), "v2 has no program_header");

        let backups = dir.path().join("backups");
        migrate(&mut c, &ENGAGEMENT_MIGRATIONS[..3], Some(&backups)).unwrap();
        assert_eq!(c.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0)).unwrap(), 3);
        assert_eq!(std::fs::read_dir(&backups).unwrap().count(), 1, "the v2 database was copied first");
        c.execute("INSERT INTO program_header (name, value, position) VALUES ('X-A', '1', 0)", []).unwrap();
        let rules: i64 = c.query_row("SELECT COUNT(*) FROM scope_rule", [], |r| r.get(0)).unwrap();
        let id: String = c.query_row("SELECT value FROM meta WHERE key = 'engagement_id'", [], |r| r.get(0)).unwrap();
        assert_eq!((rules, id.as_str()), (1, "e1"));
        assert_eq!(crate::program::load(&c).unwrap().headers.len(), 1);
    }

    #[test]
    fn upgrades_take_a_backup_and_newer_schemas_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let mut c = open(&dir.path().join("x.db")).unwrap();
        migrate(&mut c, &["CREATE TABLE a (x)"], None).unwrap();
        migrate(&mut c, &["CREATE TABLE a (x)", "CREATE TABLE b (y)"], Some(&dir.path().join("backups"))).unwrap();
        assert_eq!(std::fs::read_dir(dir.path().join("backups")).unwrap().count(), 1);
        let e = migrate(&mut c, &["CREATE TABLE a (x)"], None).unwrap_err();
        assert!(e.message.contains("newer Reconio"));
    }

    fn version(c: &Connection) -> i64 {
        c.pragma_query_value(None, "user_version", |r| r.get(0)).unwrap()
    }

    fn has_table(c: &Connection, name: &str) -> bool {
        c.query_row("SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1", [name], |r| r.get::<_, i64>(0)).unwrap() == 1
    }

    /// UPD-04: when migration N+1 fails, the database is exactly as it was before, the error says
    /// so, and the pre-upgrade copy is there.
    #[test]
    fn a_failed_migration_leaves_the_database_as_it_was() {
        let dir = tempfile::tempdir().unwrap();
        let backups = dir.path().join("backups");
        let mut c = open(&dir.path().join("x.db")).unwrap();
        let v1 = "CREATE TABLE a (x INTEGER); INSERT INTO a VALUES (1), (2)";
        migrate(&mut c, &[v1], None).unwrap();
        // v2 changes things first and then fails on its last statement.
        let v2 = "CREATE TABLE b (y); INSERT INTO a VALUES (3); ALTER TABLE a ADD COLUMN z; INSERT INTO missing VALUES (1)";
        let e = migrate(&mut c, &[v1, v2], Some(&backups)).unwrap_err();
        assert!(e.message.contains("schema v2 failed") && e.message.contains("your data is unchanged"), "{}", e.message);
        assert!(e.message.contains("backups folder"), "{}", e.message);

        assert_eq!(version(&c), 1, "the version did not move");
        assert!(!has_table(&c, "b"), "the new table was rolled back");
        let rows: Vec<i64> = c.prepare("SELECT x FROM a ORDER BY x").unwrap().query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect();
        assert_eq!(rows, vec![1, 2], "the inserted row and the new column are gone");
        assert!(c.prepare("SELECT z FROM a").is_err());
        assert_eq!(quick_check(&dir.path().join("x.db")), None);

        // The copy holds the data as it was, and a second attempt in the same second is not blocked by it.
        let copies: Vec<_> = std::fs::read_dir(&backups).unwrap().flatten().collect();
        assert_eq!(copies.len(), 1);
        let copy = Connection::open(copies[0].path()).unwrap();
        assert_eq!(copy.query_row("SELECT COUNT(*) FROM a", [], |r| r.get::<_, i64>(0)).unwrap(), 2);
        assert!(migrate(&mut c, &[v1, v2], Some(&backups)).is_err());
        assert_eq!(std::fs::read_dir(&backups).unwrap().count(), 2);

        // A corrected migration then applies cleanly on the same database.
        migrate(&mut c, &[v1, "CREATE TABLE b (y); INSERT INTO a VALUES (3)"], Some(&backups)).unwrap();
        assert_eq!(version(&c), 2);
        assert!(has_table(&c, "b"));
    }

    /// Several pending migrations are one step: if the last fails, the first is undone too.
    #[test]
    fn several_pending_migrations_apply_all_or_none() {
        let dir = tempfile::tempdir().unwrap();
        let mut c = open(&dir.path().join("x.db")).unwrap();
        migrate(&mut c, &["CREATE TABLE a (x)"], None).unwrap();
        let e = migrate(&mut c, &["CREATE TABLE a (x)", "CREATE TABLE b (y)", "CREATE TABLE c (z)", "oops"], None).unwrap_err();
        assert!(e.message.contains("schema v4 failed"), "{}", e.message);
        assert_eq!(version(&c), 1);
        assert!(!has_table(&c, "b") && !has_table(&c, "c"));

        // A brand-new database that fails stays empty, and there is no copy to take.
        let mut fresh = open(&dir.path().join("fresh.db")).unwrap();
        let e = migrate(&mut fresh, &["CREATE TABLE a (x)", "oops"], Some(&dir.path().join("fresh-backups"))).unwrap_err();
        assert!(e.message.contains("schema v2 failed") && !e.message.contains("backups folder"), "{}", e.message);
        assert_eq!(version(&fresh), 0);
        assert!(!has_table(&fresh, "a"));
        assert!(!dir.path().join("fresh-backups").exists());
    }

    /// The active engagement and a run both open the same file at launch; the migration must run once,
    /// and only one pre-upgrade copy is written.
    #[test]
    fn connections_opening_together_migrate_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.db");
        let migrations = ["CREATE TABLE a (x)", "CREATE TABLE b (y)"];
        migrate(&mut open(&path).unwrap(), &migrations[..1], None).unwrap();
        let handles: Vec<_> = (0..6)
            .map(|_| {
                let (path, backups) = (path.clone(), dir.path().join("backups"));
                std::thread::spawn(move || {
                    let mut c = open(&path).unwrap();
                    migrate(&mut c, &migrations, Some(&backups)).unwrap();
                    version(&c)
                })
            })
            .collect();
        for h in handles {
            assert_eq!(h.join().unwrap(), 2);
        }
        assert_eq!(std::fs::read_dir(dir.path().join("backups")).unwrap().count(), 1, "one copy for the one upgrade that ran");
    }

    /// A v3 database with a few hosts, records and responses, ids with a gap at the top.
    fn v3_with_data(path: &Path) -> Connection {
        let mut c = open(path).unwrap();
        migrate(&mut c, &ENGAGEMENT_MIGRATIONS[..3], None).unwrap();
        for i in 1..=5 {
            c.execute(
                "INSERT INTO subdomain (host, root_domain, resolved, first_seen_run, last_seen_run, first_seen_at, last_seen_at, third_party, decided_by)
                 VALUES (?1, 'acme.example', 1, 1, 1, 10, 10, 'Shopify', 'tester')",
                [format!("h{i}.acme.example")],
            )
            .unwrap();
            c.execute(
                "INSERT INTO dns_record (subdomain_id, type, value, last_seen_run) VALUES (?1, 'A', ?2, 1)",
                rusqlite::params![i, format!("203.0.113.{i}")],
            )
            .unwrap();
            c.execute(
                "INSERT INTO http_service (subdomain_id, url, scheme, port, title, first_seen_run, last_seen_run, last_seen_at) VALUES (?1, ?2, 'https', 443, 'T', 1, 1, 10)",
                rusqlite::params![i, format!("https://h{i}.acme.example")],
            )
            .unwrap();
        }
        c
    }

    /// Schema v4: ids are never reused, rows and ids survive the rebuild, and the foreign keys hold.
    #[test]
    fn engagement_v3_upgrades_to_v4_and_ids_are_never_reused() {
        let dir = tempfile::tempdir().unwrap();
        let mut c = v3_with_data(&dir.path().join("engagement.db"));
        // Before v4 the id of a deleted last row comes back.
        c.execute("DELETE FROM http_service WHERE subdomain_id = 5", []).unwrap();
        c.execute(
            "INSERT INTO http_service (subdomain_id, url, scheme, port, first_seen_run, last_seen_run, last_seen_at) VALUES (1, 'https://again.example', 'https', 443, 1, 1, 1)",
            [],
        )
        .unwrap();
        assert_eq!(c.last_insert_rowid(), 5, "v3 reuses the id of the highest deleted row");

        let backups = dir.path().join("backups");
        migrate(&mut c, ENGAGEMENT_MIGRATIONS, Some(&backups)).unwrap();
        assert_eq!(version(&c), 4);
        assert_eq!(std::fs::read_dir(&backups).unwrap().count(), 1, "the v3 database was copied first");
        let n = |sql: &str| c.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
        assert_eq!((n("SELECT COUNT(*) FROM subdomain"), n("SELECT COUNT(*) FROM dns_record"), n("SELECT COUNT(*) FROM http_service")), (5, 5, 5));
        // Ids, links and columns that later migrations added all came through.
        assert_eq!(
            n("SELECT COUNT(*) FROM http_service h JOIN subdomain s ON s.id = h.subdomain_id WHERE s.third_party = 'Shopify' AND s.decided_by = 'tester'"),
            5
        );
        assert_eq!(n("SELECT MAX(id) FROM subdomain"), 5);
        let violations = c.prepare("PRAGMA foreign_key_check").unwrap().query_map([], |_| Ok(())).unwrap().count();
        assert_eq!(violations, 0);
        assert_eq!(quick_check(&dir.path().join("engagement.db")), None);

        // After v4 deleting the highest row never frees its id.
        for (table, delete) in [
            ("subdomain", "DELETE FROM subdomain WHERE id = 5"),
            ("dns_record", "DELETE FROM dns_record WHERE id = 5"),
            ("http_service", "DELETE FROM http_service WHERE id = 5"),
        ] {
            let before = n(&format!("SELECT MAX(id) FROM {table}"));
            c.execute_batch("PRAGMA foreign_keys = OFF").unwrap();
            c.execute(delete, []).unwrap();
            c.execute_batch("PRAGMA foreign_keys = ON").unwrap();
            let id = match table {
                "subdomain" => {
                    c.execute("INSERT INTO subdomain (host, root_domain, first_seen_run, last_seen_run, first_seen_at, last_seen_at) VALUES ('new.acme.example', 'x', 1, 1, 1, 1)", []).unwrap();
                    c.last_insert_rowid()
                }
                "dns_record" => {
                    c.execute("INSERT INTO dns_record (subdomain_id, type, value, last_seen_run) VALUES (1, 'A', '203.0.113.99', 1)", []).unwrap();
                    c.last_insert_rowid()
                }
                _ => {
                    c.execute("INSERT INTO http_service (subdomain_id, url, scheme, port, first_seen_run, last_seen_run, last_seen_at) VALUES (1, 'https://n.example', 'https', 443, 1, 1, 1)", []).unwrap();
                    c.last_insert_rowid()
                }
            };
            assert!(id > before, "{table}: new id {id} must be above the deleted {before}");
        }

        // The indexes of v1, v2 and v4 are all there.
        let have = |name: &str| n(&format!("SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = '{name}'")) == 1;
        for ix in [
            "ix_sub_root",
            "ix_sub_firstrun",
            "ix_sub_third",
            "ix_http_status",
            "ix_http_sub",
            "ix_dns_value",
            "ix_sub_lastrun",
            "ix_http_lastrun",
            "ix_dns_sub_run",
            "ix_sub_hidden",
            "ix_sub_pending",
        ] {
            assert!(have(ix), "{ix}");
        }
    }

    /// A v4 that fails on its last statement leaves the v3 database exactly as it was (UPD-04).
    #[test]
    fn a_failing_v4_rolls_back_to_v3() {
        let dir = tempfile::tempdir().unwrap();
        let mut c = v3_with_data(&dir.path().join("engagement.db"));
        let mut broken: Vec<&str> = ENGAGEMENT_MIGRATIONS.to_vec();
        let last = format!("{}\nINSERT INTO no_such_table VALUES (1);", ENGAGEMENT_MIGRATIONS[3]);
        broken[3] = &last;
        let e = migrate(&mut c, &broken, Some(&dir.path().join("backups"))).unwrap_err();
        assert!(e.message.contains("schema v4 failed") && e.message.contains("your data is unchanged"), "{}", e.message);
        assert_eq!(version(&c), 3);
        assert!(!has_table(&c, "subdomain_new") && !has_table(&c, "dns_record_new") && !has_table(&c, "http_service_new"));
        let n = |sql: &str| c.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
        assert_eq!((n("SELECT COUNT(*) FROM subdomain"), n("SELECT COUNT(*) FROM dns_record"), n("SELECT COUNT(*) FROM http_service")), (5, 5, 5));
        // Still a v3 table: no AUTOINCREMENT sequence was created, and a retry with the real v4 works.
        assert_eq!(n("SELECT COUNT(*) FROM sqlite_master WHERE name = 'sqlite_sequence'"), 0);
        migrate(&mut c, ENGAGEMENT_MIGRATIONS, Some(&dir.path().join("backups"))).unwrap();
        assert_eq!(version(&c), 4);
    }

    /// A copy someone hands over cannot use the schema to run functions, or write its own shadow tables.
    #[test]
    fn databases_are_opened_hardened() {
        let dir = tempfile::tempdir().unwrap();
        let c = open(&dir.path().join("x.db")).unwrap();
        assert_eq!(c.pragma_query_value(None, "trusted_schema", |r| r.get::<_, i64>(0)).unwrap(), 0);
        assert!(c.db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE).unwrap());
        // Defensive mode: the schema cannot be edited through `writable_schema`.
        c.execute_batch("CREATE TABLE a (x)").unwrap();
        let _ = c.execute_batch("PRAGMA writable_schema = ON");
        assert!(c.execute_batch("UPDATE sqlite_master SET sql = 'CREATE TABLE a (y)' WHERE name = 'a'").is_err());
        let ro = open_read_only(&dir.path().join("x.db")).unwrap();
        assert_eq!(ro.pragma_query_value(None, "trusted_schema", |r| r.get::<_, i64>(0)).unwrap(), 0);
    }

    #[test]
    fn quick_check_finds_damage_and_garbage() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.db");
        {
            let mut c = open(&path).unwrap();
            migrate(&mut c, &["CREATE TABLE a (x TEXT); CREATE INDEX ia ON a(x)"], None).unwrap();
            for i in 0..2000 {
                c.execute("INSERT INTO a VALUES (?1)", [format!("row {i} {}", "x".repeat(40))]).unwrap();
            }
        }
        assert_eq!(quick_check(&path), None);
        damage(&path);
        assert!(quick_check(&path).is_some());
        std::fs::write(&path, b"this is not a database at all").unwrap();
        assert!(quick_check(&path).is_some());
        assert!(quick_check(&dir.path().join("missing.db")).is_some());
    }

    /// Overwrites the middle of the file with junk, as a failing disk or a torn write might.
    pub(crate) fn damage(path: &Path) {
        let _ = std::fs::remove_file(path.with_extension("db-wal"));
        let _ = std::fs::remove_file(path.with_extension("db-shm"));
        let mut bytes = std::fs::read(path).unwrap();
        assert!(bytes.len() > 3 * 4096, "needs a few pages to damage");
        for b in bytes.iter_mut().skip(4096).take(2 * 4096) {
            *b = 0xA5;
        }
        std::fs::write(path, bytes).unwrap();
    }
}
