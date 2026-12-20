//! Engagements (PRD §7.2): the app.db index plus one folder and database per engagement.

use crate::db::{self, APP_MIGRATIONS, ENGAGEMENT_MIGRATIONS};
use crate::error::{AppError, AppResult, ErrorCode};
use crate::limits;
use crate::program::{self, ProgramProfile, ProgramSaved};
use crate::scope::{Effect, Kind, Rule, parse};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use ts_rs::TS;

pub const NAME_MAX: usize = 100;

#[derive(Debug, Clone, Serialize, TS)]
#[ts(export)]
pub struct Engagement {
    pub id: String,
    pub name: String,
    pub client: Option<String>,
    pub notes: Option<String>,
    #[ts(type = "number")]
    pub created_at: i64,
    #[ts(type = "number | null")]
    pub last_opened_at: Option<i64>,
}

/// Who attested that they are authorized to test this scope, and when (ENG-03).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export)]
pub struct Attestation {
    pub by: String,
    /// When the engagement was first attested.
    #[ts(type = "number")]
    pub first_at: i64,
    /// When it was last confirmed (creation, or adding in-scope rules).
    #[ts(type = "number")]
    pub at: i64,
}

#[derive(Debug, Clone, Deserialize, TS)]
#[ts(export)]
pub struct NewEngagement {
    pub name: String,
    pub client: Option<String>,
    pub notes: Option<String>,
    pub in_text: String,
    pub out_text: String,
    /// The "I am authorized to test this scope" checkbox (ENG-04 / ONB-04).
    pub authorized: bool,
}

fn clean_opt(s: Option<String>) -> Option<String> {
    s.map(|x| x.trim().to_string()).filter(|x| !x.is_empty())
}

pub fn os_user() -> String {
    let u = whoami::username();
    if u.trim().is_empty() { "unknown user".into() } else { u }
}

/// Checks the free-text fields of an engagement.
fn check_texts(client: &Option<String>, notes: &Option<String>) -> AppResult<()> {
    limits::text_chars("The client name", client.as_deref().unwrap_or(""), limits::CLIENT_MAX)?;
    limits::text_chars("The notes", notes.as_deref().unwrap_or(""), limits::NOTES_MAX)
}

fn check_name(name: &str) -> AppResult<String> {
    limits::text_chars("The name", name, limits::SHORT_INPUT_MAX)?;
    let n = name.trim();
    if n.is_empty() {
        return Err(AppError::new(ErrorCode::Invalid, "Enter a name."));
    }
    if n.chars().count() > NAME_MAX {
        return Err(AppError::new(ErrorCode::Invalid, format!("Use at most {NAME_MAX} characters.")));
    }
    Ok(n.to_string())
}

pub struct Store {
    root: PathBuf,
    app: Connection,
}

impl Store {
    pub fn open(root: &Path) -> AppResult<Store> {
        std::fs::create_dir_all(root.join("engagements"))?;
        let mut app = db::open(&root.join("app.db"))?;
        db::migrate(&mut app, APP_MIGRATIONS, Some(&root.join("backups")))?;
        let store = Store { root: root.to_path_buf(), app };
        store.finish_deletes();
        Ok(store)
    }

    /// ENG-06: a delete that was cut short (a crash, a file in use) leaves a tombstone row. Finish it.
    fn finish_deletes(&self) {
        let ids: Vec<String> = self
            .app
            .prepare("SELECT id FROM engagement WHERE archived_at IS NOT NULL")
            .and_then(|mut st| st.query_map([], |r| r.get(0))?.collect::<Result<_, _>>())
            .unwrap_or_default();
        for id in ids {
            // The id names a folder: only a real UUID is ever joined to a path.
            if uuid::Uuid::parse_str(&id).is_ok() {
                let folder = self.folder(&id);
                if !folder.exists() || std::fs::remove_dir_all(&folder).is_ok() {
                    let _ = self.app.execute("DELETE FROM engagement WHERE id = ?1", [&id]);
                    let _ = self.app.execute("DELETE FROM setting WHERE key = 'last_engagement' AND value = ?1", [&id]);
                }
            }
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn row(r: &rusqlite::Row) -> rusqlite::Result<Engagement> {
        Ok(Engagement { id: r.get(0)?, name: r.get(1)?, client: r.get(2)?, notes: r.get(3)?, created_at: r.get(4)?, last_opened_at: r.get(5)? })
    }

    const COLS: &'static str = "id, name, client, notes, created_at, last_opened_at";

    /// Active engagements, most recently opened first.
    pub fn list(&self) -> AppResult<Vec<Engagement>> {
        let mut st = self.app.prepare(&format!(
            "SELECT {} FROM engagement WHERE archived_at IS NULL ORDER BY last_opened_at IS NULL, last_opened_at DESC, name COLLATE NOCASE",
            Self::COLS
        ))?;
        let rows = st.query_map([], Self::row)?.collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn get(&self, id: &str) -> AppResult<Engagement> {
        self.app
            .query_row(&format!("SELECT {} FROM engagement WHERE id = ?1 AND archived_at IS NULL", Self::COLS), [id], Self::row)
            .optional()?
            .ok_or_else(|| AppError::new(ErrorCode::NotFound, "That engagement no longer exists."))
    }

    fn name_taken(&self, name: &str, except: Option<&str>) -> AppResult<bool> {
        let n: i64 = self.app.query_row(
            "SELECT COUNT(*) FROM engagement WHERE archived_at IS NULL AND name = ?1 COLLATE NOCASE AND id IS NOT ?2",
            params![name, except],
            |r| r.get(0),
        )?;
        Ok(n > 0)
    }

    pub fn folder(&self, id: &str) -> PathBuf {
        self.root.join("engagements").join(id)
    }

    /// ENG-01: creates the engagement, its folder and database, and saves its scope.
    pub fn create(&mut self, input: NewEngagement) -> AppResult<Engagement> {
        let name = check_name(&input.name)?;
        check_texts(&input.client, &input.notes)?;
        limits::scope_text(&input.in_text, &input.out_text)?;
        if !input.authorized {
            return Err(AppError::new(ErrorCode::AttestationRequired, "Confirm that you are authorized to test this scope."));
        }
        if self.name_taken(&name, None)? {
            return Err(AppError::new(ErrorCode::NameTaken, format!("An engagement called {name} already exists. Choose another name.")));
        }
        let id = uuid::Uuid::new_v4().to_string();
        let folder = self.folder(&id);
        let result = (|| -> AppResult<()> {
            std::fs::create_dir_all(folder.join("logs"))?;
            let mut e = EngagementDb::open(&folder, &id)?;
            e.set_attestation(&os_user())?;
            let preview = parse::preview(&input.in_text, &input.out_text, &[]);
            let rules: Vec<Rule> = preview.rules.iter().map(|r| r.to_rule()).collect();
            e.scope_add(&rules)?;
            drop(e);
            self.app.execute(
                "INSERT INTO engagement (id, name, client, notes, path, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![id, name, clean_opt(input.client), clean_opt(input.notes), format!("engagements/{id}"), db::now()],
            )?;
            Ok(())
        })();
        if let Err(e) = result {
            let _ = std::fs::remove_dir_all(&folder);
            return Err(e);
        }
        self.get(&id)
    }

    pub fn update(&self, id: &str, name: &str, client: Option<String>, notes: Option<String>) -> AppResult<Engagement> {
        let name = check_name(name)?;
        check_texts(&client, &notes)?;
        self.get(id)?;
        if self.name_taken(&name, Some(id))? {
            return Err(AppError::new(ErrorCode::NameTaken, format!("An engagement called {name} already exists. Choose another name.")));
        }
        self.app.execute("UPDATE engagement SET name = ?2, client = ?3, notes = ?4 WHERE id = ?1", params![id, name, clean_opt(client), clean_opt(notes)])?;
        self.get(id)
    }

    /// Opens an engagement's database and records it as the last opened (ENG-08).
    pub fn open_engagement(&self, id: &str) -> AppResult<(Engagement, EngagementDb)> {
        self.get(id)?;
        let edb = EngagementDb::open(&self.folder(id), id)?;
        self.mark_opened(id)?;
        Ok((self.get(id)?, edb))
    }

    /// Records an engagement as the last one opened. The slow part of opening (the integrity check,
    /// an upgrade) happens before this, with no lock held, so a failed open changes nothing.
    pub fn mark_opened(&self, id: &str) -> AppResult<()> {
        self.app.execute("UPDATE engagement SET last_opened_at = ?2 WHERE id = ?1", params![id, db::now()])?;
        self.app.execute("INSERT OR REPLACE INTO setting (key, value) VALUES ('last_engagement', ?1)", [id])?;
        Ok(())
    }

    pub fn setting(&self, key: &str) -> AppResult<Option<String>> {
        Ok(self.app.query_row("SELECT value FROM setting WHERE key = ?1", [key], |r| r.get(0)).optional()?)
    }

    pub fn set_setting(&self, key: &str, value: &str) -> AppResult<()> {
        self.app.execute("INSERT OR REPLACE INTO setting (key, value) VALUES (?1, ?2)", [key, value])?;
        Ok(())
    }

    /// App settings, with defaults for anything not saved yet.
    pub fn settings(&self) -> AppResult<crate::settings::Settings> {
        // Whatever is stored is checked again: a value that is out of range (an edited database, an
        // older version) must not reach a tool's arguments. Invalid settings fall back to defaults.
        Ok(self
            .setting("settings")?
            .and_then(|v| serde_json::from_str::<crate::settings::Settings>(&v).ok())
            .and_then(|mut s| s.validate().ok().map(|_| s))
            .unwrap_or_default())
    }

    pub fn save_settings(&self, mut s: crate::settings::Settings) -> AppResult<crate::settings::Settings> {
        s.validate()?;
        let json = serde_json::to_string(&s).map_err(|e| AppError::new(ErrorCode::Invalid, format!("Settings could not be saved: {e}")))?;
        self.set_setting("settings", &json)?;
        Ok(s)
    }

    pub fn last_engagement(&self) -> AppResult<Option<String>> {
        Ok(self.app.query_row("SELECT value FROM setting WHERE key = 'last_engagement'", [], |r| r.get(0)).optional()?)
    }

    /// ENG-06: checks that the engagement exists and that the name typed is its name.
    pub fn confirm_delete(&self, id: &str, typed_name: &str) -> AppResult<Engagement> {
        let e = self.get(id)?;
        limits::text_chars("The name", typed_name, limits::SHORT_INPUT_MAX)?;
        if typed_name.trim() != e.name {
            return Err(AppError::new(ErrorCode::ConfirmMismatch, "The name you typed does not match. Nothing was deleted."));
        }
        Ok(e)
    }

    /// ENG-06: deletes the engagement's folder, database and logs. The caller must close the
    /// engagement's database first, and pass the name exactly as the user typed it.
    pub fn delete(&self, id: &str, typed_name: &str) -> AppResult<()> {
        self.confirm_delete(id, typed_name)?;
        // Tombstone first: from here the engagement is gone from every list and its name is free, so a
        // crash or a locked file can leave files behind but never a listed engagement without its
        // files. `Store::open` finishes a delete that was cut short.
        self.app.execute("UPDATE engagement SET archived_at = ?2 WHERE id = ?1", params![id, db::now()])?;
        self.app.execute("DELETE FROM setting WHERE key = 'last_engagement' AND value = ?1", [id])?;
        let folder = self.folder(id);
        if folder.exists()
            && let Err(e) = std::fs::remove_dir_all(&folder)
        {
            return Err(AppError::new(
                ErrorCode::Io,
                format!(
                    "Some of the engagement's files could not be removed ({e}). It is gone from the list, and Reconio removes the rest the next time it starts."
                ),
            ));
        }
        self.app.execute("DELETE FROM engagement WHERE id = ?1", [id])?;
        Ok(())
    }
}

/// Every scope rule of an engagement database, out-of-scope rules first.
pub fn load_rules(conn: &Connection) -> AppResult<Vec<Rule>> {
    let mut st = conn.prepare("SELECT id, kind, effect, pattern, normalized, note FROM scope_rule ORDER BY effect, id")?;
    let rows = st
        .query_map([], |r| {
            let kind: String = r.get(1)?;
            let effect: String = r.get(2)?;
            Ok(Rule {
                id: Some(r.get(0)?),
                kind: Kind::parse(&kind).unwrap_or(Kind::Domain),
                effect: Effect::parse(&effect).unwrap_or(Effect::Out),
                pattern: r.get(3)?,
                normalized: r.get(4)?,
                note: r.get(5)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// Total size of the files in a folder, recursively.
pub fn folder_size(path: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(path) else { return 0 };
    entries
        .flatten()
        .map(|e| match e.metadata() {
            Ok(m) if m.is_dir() => folder_size(&e.path()),
            Ok(m) => m.len(),
            Err(_) => 0,
        })
        .sum()
}

/// Written while an engagement is open and removed when it is closed, so a file left behind
/// means Reconio ended without closing it (a crash, a kill, a power cut). NFR-R3.
pub const OPEN_MARKER: &str = "engagement.open";

/// Why an engagement opened read-only (NFR-R3).
#[derive(Debug, Clone, Serialize, TS)]
#[ts(export)]
pub struct Integrity {
    /// The first problem SQLite's `quick_check` reported.
    pub detail: String,
    /// Copies in the engagement's `backups` folder that a restore could use.
    pub backups: u32,
}

fn count_backups(folder: &Path) -> u32 {
    std::fs::read_dir(folder.join("backups")).map(|d| d.flatten().filter(|e| e.path().extension().is_some_and(|x| x == "db")).count() as u32).unwrap_or(0)
}

/// One engagement's database. Only one is open for writing at a time (§9.2).
pub struct EngagementDb {
    pub id: String,
    conn: Connection,
    folder: PathBuf,
    integrity: Option<Integrity>,
    /// Set by `close` when a run is still writing in this folder: the marker then stays.
    keep_marker: bool,
}

/// How many `EngagementDb` hold each folder open. Switching to the engagement that is already open
/// briefly makes two, and the marker belongs to the last one to let go.
static HOLDERS: Mutex<Vec<(PathBuf, usize)>> = Mutex::new(Vec::new());

fn holders() -> std::sync::MutexGuard<'static, Vec<(PathBuf, usize)>> {
    HOLDERS.lock().unwrap_or_else(|p| p.into_inner())
}

fn hold(folder: &Path) {
    let mut h = holders();
    match h.iter_mut().find(|(f, _)| f == folder) {
        Some((_, n)) => *n += 1,
        None => h.push((folder.to_path_buf(), 1)),
    }
}

/// Lets go of a folder. True when nobody else holds it.
fn release(folder: &Path) -> bool {
    let mut h = holders();
    if let Some(i) = h.iter().position(|(f, _)| f == folder) {
        h[i].1 -= 1;
        if h[i].1 == 0 {
            h.swap_remove(i);
            return true;
        }
        return false;
    }
    true
}

fn held(folder: &Path) -> bool {
    holders().iter().any(|(f, _)| f == folder)
}

impl Drop for EngagementDb {
    fn drop(&mut self) {
        let last = release(&self.folder);
        // A damaged engagement keeps its marker, so the next open checks it again until the user
        // has restored a good copy. So does one a run is still writing to: if Reconio dies now,
        // that run's database must be checked on the next start. The marker also stays while
        // another handle on the same folder is open.
        if last && self.integrity.is_none() && !self.keep_marker {
            let _ = std::fs::remove_file(self.folder.join(OPEN_MARKER));
        }
        if last {
            db::set_read_only(&self.folder, false);
        }
    }
}

/// The id a database file says it belongs to, read without changing it. None for a file that has
/// none or cannot be read.
fn recorded_id(path: &Path) -> Option<String> {
    let c = db::open_read_only(path).ok()?;
    c.query_row("SELECT value FROM meta WHERE key = 'engagement_id'", [], |r| r.get(0)).optional().ok().flatten()
}

impl EngagementDb {
    /// Closes the engagement. `run_active` says a run is still writing in its folder: the open marker
    /// then stays, so a crash is noticed and the database checked on the next start (NFR-R3).
    pub fn close(mut self, run_active: bool) {
        self.keep_marker = run_active;
    }

    /// Opens the engagement's database. The database is checked first (NFR-R3) after an unclean
    /// exit (the marker is still there) and when the file is not one this install wrote for this
    /// engagement (it names no engagement, or another one: a copy someone handed over or a restored
    /// backup). One that fails opens read-only, without migration.
    pub fn open(folder: &Path, id: &str) -> AppResult<EngagementDb> {
        let path = folder.join("engagement.db");
        let marker = folder.join(OPEN_MARKER);
        let unclean = marker.exists();
        let foreign = path.exists() && recorded_id(&path).as_deref() != Some(id);
        let problem = if (unclean || foreign) && path.exists() { db::quick_check(&path) } else { None };
        // Best effort: without the marker a crash is not noticed, but the engagement still opens.
        let _ = std::fs::write(&marker, format!("{}\n{}\n", std::process::id(), db::now()));
        if let Some(detail) = problem {
            db::set_read_only(folder, true);
            let integrity = Integrity { detail: detail.lines().next().unwrap_or("").chars().take(200).collect(), backups: count_backups(folder) };
            return match db::open_read_only(&path) {
                Ok(conn) => {
                    hold(folder);
                    Ok(EngagementDb { id: id.to_string(), conn, folder: folder.to_path_buf(), integrity: Some(integrity), keep_marker: false })
                }
                Err(e) => {
                    db::set_read_only(folder, false);
                    Err(e)
                }
            };
        }
        db::set_read_only(folder, false);
        let opened = (|| -> AppResult<Connection> {
            let mut conn = db::open(&path)?;
            db::migrate(&mut conn, ENGAGEMENT_MIGRATIONS, Some(&folder.join("backups")))?;
            conn.execute("INSERT OR IGNORE INTO meta (key, value) VALUES ('engagement_id', ?1)", [id])?;
            Ok(conn)
        })();
        match opened {
            Ok(conn) => {
                hold(folder);
                Ok(EngagementDb { id: id.to_string(), conn, folder: folder.to_path_buf(), integrity: None, keep_marker: false })
            }
            Err(e) => {
                // Not opened, so not left "open"; a marker from a crash stays for the next try, and
                // so does the marker of a handle that is still open on this folder.
                if !unclean && !held(folder) {
                    let _ = std::fs::remove_file(&marker);
                }
                Err(e)
            }
        }
    }

    /// Set when the database failed its integrity check and is open read-only.
    pub fn integrity(&self) -> Option<&Integrity> {
        self.integrity.as_ref()
    }

    pub fn attestation(&self) -> AppResult<Option<Attestation>> {
        attestation(&self.conn)
    }

    pub fn set_attestation(&self, by: &str) -> AppResult<Attestation> {
        set_attestation(&self.conn, by)
    }

    /// Re-confirms the attestation as the current OS user.
    pub fn reconfirm_attestation(&self) -> AppResult<Attestation> {
        self.set_attestation(&os_user())
    }

    pub fn scope_list(&self) -> AppResult<Vec<Rule>> {
        load_rules(&self.conn)
    }

    /// The program profile, caps and headers (ENG-09, ENG-10).
    pub fn program(&self) -> AppResult<ProgramProfile> {
        program::load(&self.conn)
    }

    /// Validates and saves the program profile. Problems come back as data and nothing is saved.
    pub fn set_program(&mut self, input: &ProgramProfile) -> AppResult<ProgramSaved> {
        program::set(&mut self.conn, input)
    }

    /// Adds rules, skipping any the engagement already has. Returns how many were added.
    pub fn scope_add(&mut self, rules: &[Rule]) -> AppResult<usize> {
        Ok(scope_add(&mut self.conn, rules)?.added)
    }

    pub fn scope_delete(&mut self, id: i64) -> AppResult<()> {
        scope_delete(&mut self.conn, id).map(|_| ())
    }
}

fn meta(c: &Connection, key: &str) -> AppResult<Option<String>> {
    Ok(c.query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0)).optional()?)
}

fn set_meta(c: &Connection, key: &str, value: &str) -> AppResult<()> {
    c.execute("INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)", [key, value])?;
    Ok(())
}

/// Who attested to being authorized, and when (ENG-03), read from an engagement database.
pub fn attestation(c: &Connection) -> AppResult<Option<Attestation>> {
    let (Some(by), Some(at)) = (meta(c, "authorized_by")?, meta(c, "authorized_at")?) else { return Ok(None) };
    let at = at.parse().unwrap_or(0);
    let first_at = meta(c, "first_authorized_at")?.and_then(|v| v.parse().ok()).unwrap_or(at);
    Ok(Some(Attestation { by, first_at, at }))
}

pub fn set_attestation(c: &Connection, by: &str) -> AppResult<Attestation> {
    let at = db::now();
    set_meta(c, "authorized_by", by)?;
    set_meta(c, "authorized_at", &at.to_string())?;
    c.execute("INSERT OR IGNORE INTO meta (key, value) VALUES ('first_authorized_at', ?1)", [at.to_string()])?;
    Ok(attestation(c)?.unwrap_or(Attestation { by: by.to_string(), first_at: at, at }))
}

/// What a change to the scope rules did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ScopeChange {
    /// Rules added.
    pub added: usize,
    /// Which stored hosts the new rules hid or showed again (SCOPE-07).
    pub impact: crate::results::hidden::Impact,
}

/// Adds rules, skipping any the engagement already has, and hides or shows the stored hosts under
/// the new rule set (SCOPE-07), all in one transaction.
pub fn scope_add(conn: &mut Connection, rules: &[Rule]) -> AppResult<ScopeChange> {
    let tx = conn.transaction()?;
    let mut added = 0;
    {
        let mut st = tx.prepare("INSERT OR IGNORE INTO scope_rule (kind, effect, pattern, normalized, note, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)")?;
        let at = db::now();
        for r in rules {
            added += st.execute(params![r.kind.as_str(), r.effect.as_str(), r.pattern, r.normalized, r.note, at])?;
        }
    }
    let impact = crate::results::hidden::recompute(&tx, &load_rules(&tx)?)?;
    tx.commit()?;
    Ok(ScopeChange { added, impact })
}

/// Removes a rule and recomputes which stored hosts are hidden (SCOPE-07).
pub fn scope_delete(conn: &mut Connection, id: i64) -> AppResult<ScopeChange> {
    let tx = conn.transaction()?;
    let n = tx.execute("DELETE FROM scope_rule WHERE id = ?1", [id])?;
    if n == 0 {
        return Err(AppError::new(ErrorCode::NotFound, "That rule no longer exists."));
    }
    let impact = crate::results::hidden::recompute(&tx, &load_rules(&tx)?)?;
    tx.commit()?;
    Ok(ScopeChange { added: 0, impact })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn new(name: &str) -> NewEngagement {
        NewEngagement {
            name: name.into(),
            client: Some(" Acme Corp ".into()),
            notes: Some("  ".into()),
            in_text: "acme.example\n*.acme.example\n203.0.113.0/24".into(),
            out_text: "- *.legacy.acme.example".into(),
            authorized: true,
        }
    }

    #[test]
    fn create_open_update_delete() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = Store::open(dir.path()).unwrap();
        let e = s.create(new("acme.example")).unwrap();
        assert_eq!((e.client.as_deref(), e.notes.as_deref()), (Some("Acme Corp"), None));
        let folder = dir.path().join("engagements").join(&e.id);
        assert!(folder.join("engagement.db").is_file());

        let (_, edb) = s.open_engagement(&e.id).unwrap();
        let rules = edb.scope_list().unwrap();
        assert_eq!(rules.len(), 4);
        assert_eq!(rules.iter().filter(|r| r.effect == Effect::Out).count(), 1);
        assert!(edb.attestation().unwrap().is_some());
        assert_eq!(s.last_engagement().unwrap().as_deref(), Some(e.id.as_str()));
        drop(edb);

        let u = s.update(&e.id, "Acme main", None, Some("notes".into())).unwrap();
        assert_eq!((u.name.as_str(), u.client, u.notes.as_deref()), ("Acme main", None, Some("notes")));

        assert_eq!(s.delete(&e.id, "acme main").unwrap_err().code, ErrorCode::ConfirmMismatch);
        assert!(folder.exists());
        s.delete(&e.id, "Acme main").unwrap();
        assert!(!folder.exists());
        assert!(s.list().unwrap().is_empty());
        assert_eq!(s.last_engagement().unwrap(), None);
    }

    #[test]
    fn names_are_unique_and_authorization_is_required() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = Store::open(dir.path()).unwrap();
        s.create(new("acme.example")).unwrap();
        assert_eq!(s.create(new("ACME.example")).unwrap_err().code, ErrorCode::NameTaken);
        let mut n = new("globex.example");
        n.authorized = false;
        assert_eq!(s.create(n).unwrap_err().code, ErrorCode::AttestationRequired);
        assert_eq!(s.create(new("  ")).unwrap_err().code, ErrorCode::Invalid);
        assert_eq!(s.list().unwrap().len(), 1);
        // A failed create leaves no folder behind.
        assert_eq!(std::fs::read_dir(dir.path().join("engagements")).unwrap().count(), 1);
    }

    #[test]
    fn oversized_input_is_refused_with_the_limit() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = Store::open(dir.path()).unwrap();
        let mut big = new("big");
        big.in_text = "a.example\n".repeat(limits::SCOPE_TEXT_MAX / 10 + 1);
        let e = s.create(big).unwrap_err();
        assert_eq!(e.code, ErrorCode::TooLarge);
        assert!(e.message.contains("limit is 2 MB"), "{}", e.message);

        let mut long = new("long");
        long.client = Some("c".repeat(limits::CLIENT_MAX + 1));
        assert_eq!(s.create(long).unwrap_err().code, ErrorCode::TooLarge);
        let mut notes = new("notes");
        notes.notes = Some("n".repeat(limits::NOTES_MAX + 1));
        assert_eq!(s.create(notes).unwrap_err().code, ErrorCode::TooLarge);
        assert_eq!(s.create(new(&"n".repeat(limits::SHORT_INPUT_MAX + 1))).unwrap_err().code, ErrorCode::TooLarge);
        // Nothing was created, and nothing is left on disk.
        assert!(s.list().unwrap().is_empty());
        assert_eq!(std::fs::read_dir(dir.path().join("engagements")).unwrap().count(), 0);

        let e = s.create(new("ok")).unwrap();
        assert_eq!(s.update(&e.id, "ok", None, Some("n".repeat(limits::NOTES_MAX + 1))).unwrap_err().code, ErrorCode::TooLarge);
        assert_eq!(s.delete(&e.id, &"x".repeat(limits::SHORT_INPUT_MAX + 1)).unwrap_err().code, ErrorCode::TooLarge);
        // At the limit is fine.
        s.update(&e.id, "ok", Some("c".repeat(limits::CLIENT_MAX)), Some("n".repeat(limits::NOTES_MAX))).unwrap();
    }

    /// A folder with a saved engagement and enough rows to have several pages, closed again.
    fn folder_with_data(dir: &Path) -> (Store, Engagement, PathBuf) {
        let mut s = Store::open(dir).unwrap();
        let e = s.create(new("acme.example")).unwrap();
        let folder = s.folder(&e.id);
        let (_, mut edb) = s.open_engagement(&e.id).unwrap();
        let rules: Vec<Rule> = (0..1500).map(|i| Rule::from_input(&format!("host{i}.acme.example"), Effect::In).unwrap()).collect();
        edb.scope_add(&rules).unwrap();
        drop(edb);
        (s, e, folder)
    }

    /// NFR-R3: after an unclean exit a damaged database opens read-only, says why, and refuses writes.
    #[test]
    fn a_damaged_database_opens_read_only_after_an_unclean_exit() {
        let dir = tempfile::tempdir().unwrap();
        let (s, e, folder) = folder_with_data(dir.path());
        let db = folder.join("engagement.db");
        // A clean close leaves no marker.
        assert!(!folder.join(OPEN_MARKER).exists());
        // Keep a good copy, as a pre-migration backup would be.
        std::fs::create_dir_all(folder.join("backups")).unwrap();
        std::fs::copy(&db, folder.join("backups").join("before-v2-1.db")).unwrap();
        crate::db::tests::damage(&db);

        // Simulate the crash: the marker is still there.
        std::fs::write(folder.join(OPEN_MARKER), "123\n1\n").unwrap();
        let (_, mut edb) = s.open_engagement(&e.id).unwrap();
        let why = edb.integrity().expect("the damage is found");
        assert_eq!(why.backups, 1);
        assert!(!why.detail.is_empty());
        // Writes are refused with the read-only code, through the active database and through a run's.
        let rule = Rule::from_input("new.acme.example", Effect::In).unwrap();
        assert_eq!(edb.scope_add(&[rule]).unwrap_err().code, ErrorCode::ReadOnly);
        assert!(crate::db::is_read_only(&folder));
        let run_db = crate::pipeline::store::RunDb::open(&folder).unwrap();
        let e2: AppError = run_db.conn.execute("DELETE FROM scope_rule", []).unwrap_err().into();
        assert_eq!(e2.code, ErrorCode::ReadOnly);
        drop(run_db);
        drop(edb);

        // A damaged engagement stays read-only on the next open, even though that session ended
        // normally, until the user puts a good copy back.
        assert!(folder.join(OPEN_MARKER).exists());
        assert!(!crate::db::is_read_only(&folder));
        let (_, edb) = s.open_engagement(&e.id).unwrap();
        assert!(edb.integrity().is_some());
        drop(edb);

        // Restore: replace engagement.db with the backup.
        let _ = std::fs::remove_file(folder.join("engagement.db-wal"));
        let _ = std::fs::remove_file(folder.join("engagement.db-shm"));
        std::fs::copy(folder.join("backups").join("before-v2-1.db"), &db).unwrap();
        let (_, mut edb) = s.open_engagement(&e.id).unwrap();
        assert!(edb.integrity().is_none());
        assert!(!crate::db::is_read_only(&folder));
        edb.scope_add(&[Rule::from_input("new.acme.example", Effect::In).unwrap()]).unwrap();
        drop(edb);
        assert!(!folder.join(OPEN_MARKER).exists(), "closed cleanly again");
    }

    #[test]
    fn an_unclean_exit_with_a_sound_database_opens_normally() {
        let dir = tempfile::tempdir().unwrap();
        let (s, e, folder) = folder_with_data(dir.path());
        std::fs::write(folder.join(OPEN_MARKER), "123\n1\n").unwrap();
        let (_, edb) = s.open_engagement(&e.id).unwrap();
        assert!(edb.integrity().is_none());
        assert_eq!(edb.scope_list().unwrap().len(), 1504);
        // While it is open the marker is there; closing removes it.
        assert!(folder.join(OPEN_MARKER).exists());
        drop(edb);
        assert!(!folder.join(OPEN_MARKER).exists());
    }

    /// With no marker the check is skipped, which keeps a normal open fast on a large database.
    #[test]
    fn a_clean_exit_skips_the_check() {
        let dir = tempfile::tempdir().unwrap();
        let (s, e, folder) = folder_with_data(dir.path());
        assert!(!folder.join(OPEN_MARKER).exists());
        let (_, edb) = s.open_engagement(&e.id).unwrap();
        assert!(edb.integrity().is_none());
    }

    /// A database that cannot be opened is reported, and the engagement is not left marked open.
    #[test]
    fn a_failed_open_does_not_leave_the_engagement_marked_open() {
        let dir = tempfile::tempdir().unwrap();
        let (s, e, folder) = folder_with_data(dir.path());
        // A database from a newer Reconio cannot be opened.
        {
            let c = Connection::open(folder.join("engagement.db")).unwrap();
            c.pragma_update(None, "user_version", 99).unwrap();
        }
        let err = s.open_engagement(&e.id).err().unwrap();
        assert!(err.message.contains("newer Reconio"), "{}", err.message);
        assert!(!folder.join(OPEN_MARKER).exists());
    }

    /// Switching to the engagement that is already open briefly holds it twice. The marker belongs to
    /// the last holder, so the first one letting go cannot erase it while the other is writing.
    #[test]
    fn the_marker_stays_until_the_last_holder_lets_go() {
        let dir = tempfile::tempdir().unwrap();
        let (s, e, folder) = folder_with_data(dir.path());
        let (_, first) = s.open_engagement(&e.id).unwrap();
        let (_, second) = s.open_engagement(&e.id).unwrap();
        assert!(folder.join(OPEN_MARKER).exists());
        drop(first);
        assert!(folder.join(OPEN_MARKER).exists(), "the second handle is still open");
        drop(second);
        assert!(!folder.join(OPEN_MARKER).exists());

        // A run is still writing in the folder when the engagement is closed: the marker stays, so
        // a crash is noticed and checked on the next start (NFR-R3). Opening again and closing
        // with no run clears it.
        let (_, edb) = s.open_engagement(&e.id).unwrap();
        edb.close(true);
        assert!(folder.join(OPEN_MARKER).exists());
        let (_, edb) = s.open_engagement(&e.id).unwrap();
        edb.close(false);
        assert!(!folder.join(OPEN_MARKER).exists());
    }

    /// NFR-R3 also covers a database that this install did not write for this engagement (a copy
    /// someone handed over, a restored backup), even with no marker.
    #[test]
    fn a_database_this_install_did_not_write_is_checked_on_first_open() {
        let dir = tempfile::tempdir().unwrap();
        let (s, e, folder) = folder_with_data(dir.path());
        let db = folder.join("engagement.db");
        {
            // The database now names no engagement, and is damaged.
            let c = Connection::open(&db).unwrap();
            c.execute("DELETE FROM meta WHERE key = 'engagement_id'", []).unwrap();
        }
        crate::db::tests::damage(&db);
        assert!(!folder.join(OPEN_MARKER).exists());
        let (_, edb) = s.open_engagement(&e.id).unwrap();
        assert!(edb.integrity().is_some(), "damage found without an unclean exit");
        drop(edb);

        // A sound database that names another engagement is checked too, and opens normally.
        let dir2 = tempfile::tempdir().unwrap();
        let (s2, e2, folder2) = folder_with_data(dir2.path());
        Connection::open(folder2.join("engagement.db")).unwrap().execute("UPDATE meta SET value = 'someone-else' WHERE key = 'engagement_id'", []).unwrap();
        let (_, edb) = s2.open_engagement(&e2.id).unwrap();
        assert!(edb.integrity().is_none());
    }

    /// ENG-06: the catalog row goes first (as a tombstone), so a crash never leaves a listed
    /// engagement without its files. The next start finishes the delete.
    #[test]
    fn a_cut_short_delete_is_finished_on_the_next_start() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = Store::open(dir.path()).unwrap();
        let e = s.create(new("acme.example")).unwrap();
        let folder = s.folder(&e.id);
        // The crash: the tombstone is written, the files are still there.
        s.app.execute("UPDATE engagement SET archived_at = 1 WHERE id = ?1", [&e.id]).unwrap();
        assert!(s.list().unwrap().is_empty(), "already gone from the list");
        assert_eq!(s.get(&e.id).unwrap_err().code, ErrorCode::NotFound);
        assert!(s.open_engagement(&e.id).is_err());
        assert!(folder.exists());
        // Its name is free again.
        s.create(new("acme.example")).unwrap();
        drop(s);

        let s = Store::open(dir.path()).unwrap();
        assert!(!folder.exists(), "the files were removed");
        assert_eq!(s.app.query_row("SELECT COUNT(*) FROM engagement WHERE id = ?1", [&e.id], |r| r.get::<_, i64>(0)).unwrap(), 0);
        assert_eq!(s.list().unwrap().len(), 1);
        // A tombstone whose id is not a UUID never names a path.
        s.app.execute("INSERT INTO engagement (id, name, path, created_at, archived_at) VALUES ('../../elsewhere', 'x', 'x', 1, 1)", []).unwrap();
        drop(s);
        let s = Store::open(dir.path()).unwrap();
        assert_eq!(s.app.query_row("SELECT COUNT(*) FROM engagement WHERE id = '../../elsewhere'", [], |r| r.get::<_, i64>(0)).unwrap(), 1);
    }

    /// SCOPE-07: adding an out-of-scope rule hides the stored hosts it covers, in the same
    /// transaction as the rule, and deleting the rule shows them again.
    #[test]
    fn scope_changes_hide_and_show_stored_hosts() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = Store::open(dir.path()).unwrap();
        let e = s.create(new("acme.example")).unwrap();
        let folder = s.folder(&e.id);
        let (_, mut edb) = s.open_engagement(&e.id).unwrap();
        {
            let db = crate::pipeline::store::RunDb::open(&folder).unwrap();
            for h in ["a.acme.example", "b.acme.example", "x.legacy.acme.example"] {
                db.conn
                    .execute(
                        "INSERT INTO subdomain (host, root_domain, first_seen_run, last_seen_run, first_seen_at, last_seen_at) VALUES (?1, 'acme.example', 1, 1, 1, 1)",
                        [h],
                    )
                    .unwrap();
            }
        }
        let hidden = |folder: &Path| -> Vec<String> {
            let db = crate::pipeline::store::RunDb::open(folder).unwrap();
            let mut st = db.conn.prepare("SELECT host FROM subdomain WHERE hidden_by_scope = 1 ORDER BY host").unwrap();
            st.query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect()
        };
        // The scope the engagement was created with already excludes *.legacy.acme.example, but the
        // host was stored earlier: adding any rule re-decides every stored host.
        let change = scope_add(&mut edb.conn, &[Rule::from_input("b.acme.example", Effect::Out).unwrap()]).unwrap();
        assert_eq!((change.added, change.impact.newly_hidden, change.impact.hidden), (1, 2, 2));
        assert_eq!(hidden(&folder), ["b.acme.example", "x.legacy.acme.example"]);

        let rule_id: i64 = edb.conn.query_row("SELECT id FROM scope_rule WHERE normalized = 'b.acme.example'", [], |r| r.get(0)).unwrap();
        let change = scope_delete(&mut edb.conn, rule_id).unwrap();
        assert_eq!((change.impact.shown_again, change.impact.hidden), (1, 1));
        assert_eq!(hidden(&folder), ["x.legacy.acme.example"]);
        assert_eq!(scope_delete(&mut edb.conn, rule_id).unwrap_err().code, ErrorCode::NotFound);

        // Deleting the wildcard that brought the hosts in: the scope still has an address range, so
        // an unresolved host could yet be brought in by its address and stays visible (pending).
        let wild: i64 = edb.conn.query_row("SELECT id FROM scope_rule WHERE normalized = '*.acme.example'", [], |r| r.get(0)).unwrap();
        scope_delete(&mut edb.conn, wild).unwrap();
        assert_eq!(hidden(&folder), ["x.legacy.acme.example"]);
        // Without that range every host that no rule brings in is out of scope. Nothing is deleted.
        let range: i64 = edb.conn.query_row("SELECT id FROM scope_rule WHERE normalized LIKE '203.0.113.%'", [], |r| r.get(0)).unwrap();
        let change = scope_delete(&mut edb.conn, range).unwrap();
        assert_eq!((change.impact.newly_hidden, change.impact.hidden), (2, 3));
        assert_eq!(edb.conn.query_row("SELECT COUNT(*) FROM subdomain", [], |r| r.get::<_, i64>(0)).unwrap(), 3);
    }

    #[test]
    fn engagements_keep_separate_scope() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = Store::open(dir.path()).unwrap();
        let a = s.create(new("a")).unwrap();
        let mut nb = new("b");
        nb.in_text = "globex.example".into();
        nb.out_text = String::new();
        let b = s.create(nb).unwrap();
        let (_, mut eb) = s.open_engagement(&b.id).unwrap();
        assert_eq!(eb.scope_list().unwrap().len(), 1);
        assert_eq!(eb.scope_add(&[Rule::from_input("globex.example", Effect::In).unwrap()]).unwrap(), 0);
        let (_, ea) = s.open_engagement(&a.id).unwrap();
        assert_eq!(ea.scope_list().unwrap().len(), 4);
        assert_eq!(s.list().unwrap()[0].id, a.id);
    }
}
