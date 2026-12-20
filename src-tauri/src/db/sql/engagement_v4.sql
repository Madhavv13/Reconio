-- engagement.db v4 (S2 review): row ids that are never reused, and the indexes the results queries need.
--
-- A results snapshot is `id <= <highest id>` (RES-10). With a plain INTEGER PRIMARY KEY SQLite hands the
-- id of a deleted last row to the next insert, so a row added after a snapshot could carry an id below
-- it. AUTOINCREMENT keeps the highest id ever used in sqlite_sequence, so ids only grow. SQLite cannot
-- add AUTOINCREMENT to an existing table, so the three tables are rebuilt (https://sqlite.org/lang_altertable.html,
-- "making other kinds of table schema changes"). The migration runs in one IMMEDIATE transaction
-- (db::migrate), so a failure leaves v3 exactly as it was.
--
-- Rows keep their ids, so dns_record and http_service still point at the right subdomain. A parent
-- table cannot be dropped while foreign keys are enforced, so db::migrate runs every migration with
-- them off (the procedure SQLite documents), checks PRAGMA foreign_key_check before it commits, and
-- turns them on again.

CREATE TABLE subdomain_new (
  id              INTEGER PRIMARY KEY AUTOINCREMENT,
  host            TEXT NOT NULL UNIQUE,
  root_domain     TEXT NOT NULL,
  sources         TEXT,
  resolved        INTEGER NOT NULL DEFAULT 0,
  wildcard        INTEGER NOT NULL DEFAULT 0,
  hidden_by_scope INTEGER NOT NULL DEFAULT 0,
  scope_state     TEXT NOT NULL DEFAULT 'in'
                  CHECK (scope_state IN ('in','pending')),
  third_party     TEXT,
  third_party_target TEXT,
  probe_decision  TEXT CHECK (probe_decision IN ('held','probe','skip')),
  first_seen_run  INTEGER NOT NULL, last_seen_run INTEGER NOT NULL,
  first_seen_at   INTEGER NOT NULL, last_seen_at  INTEGER NOT NULL,
  decided_by      TEXT,
  decided_at      INTEGER,
  decided_how     TEXT
);
INSERT INTO subdomain_new (id, host, root_domain, sources, resolved, wildcard, hidden_by_scope, scope_state, third_party,
                           third_party_target, probe_decision, first_seen_run, last_seen_run, first_seen_at, last_seen_at,
                           decided_by, decided_at, decided_how)
  SELECT id, host, root_domain, sources, resolved, wildcard, hidden_by_scope, scope_state, third_party,
         third_party_target, probe_decision, first_seen_run, last_seen_run, first_seen_at, last_seen_at,
         decided_by, decided_at, decided_how
  FROM subdomain;

CREATE TABLE dns_record_new (
  id           INTEGER PRIMARY KEY AUTOINCREMENT,
  subdomain_id INTEGER NOT NULL REFERENCES subdomain(id),
  type         TEXT NOT NULL,
  value        TEXT NOT NULL,
  last_seen_run INTEGER NOT NULL,
  UNIQUE (subdomain_id, type, value)
);
INSERT INTO dns_record_new (id, subdomain_id, type, value, last_seen_run)
  SELECT id, subdomain_id, type, value, last_seen_run FROM dns_record;

CREATE TABLE http_service_new (
  id             INTEGER PRIMARY KEY AUTOINCREMENT,
  subdomain_id   INTEGER NOT NULL REFERENCES subdomain(id),
  url            TEXT NOT NULL UNIQUE,
  scheme         TEXT NOT NULL, port INTEGER NOT NULL,
  status_code    INTEGER, title TEXT, web_server TEXT,
  content_type   TEXT, content_length INTEGER, response_ms INTEGER,
  tech           TEXT,
  ip             TEXT, cdn TEXT,
  location       TEXT,
  error          TEXT,
  first_seen_run INTEGER NOT NULL, last_seen_run INTEGER NOT NULL,
  last_seen_at   INTEGER NOT NULL
);
INSERT INTO http_service_new (id, subdomain_id, url, scheme, port, status_code, title, web_server, content_type,
                              content_length, response_ms, tech, ip, cdn, location, error, first_seen_run, last_seen_run, last_seen_at)
  SELECT id, subdomain_id, url, scheme, port, status_code, title, web_server, content_type,
         content_length, response_ms, tech, ip, cdn, location, error, first_seen_run, last_seen_run, last_seen_at
  FROM http_service;

DROP TABLE http_service;
DROP TABLE dns_record;
DROP TABLE subdomain;
ALTER TABLE subdomain_new RENAME TO subdomain;
ALTER TABLE dns_record_new RENAME TO dns_record;
ALTER TABLE http_service_new RENAME TO http_service;

-- The indexes of v1 and v2 went with the old tables.
CREATE INDEX ix_sub_root      ON subdomain(root_domain);
CREATE INDEX ix_sub_firstrun  ON subdomain(first_seen_run);
CREATE INDEX ix_sub_third     ON subdomain(third_party) WHERE third_party IS NOT NULL;
CREATE INDEX ix_http_status   ON http_service(status_code);
CREATE INDEX ix_http_sub      ON http_service(subdomain_id);
CREATE INDEX ix_dns_value     ON dns_record(value);

-- New: "latest run" and "new in the latest run" look rows up by the run that last saw them.
CREATE INDEX ix_sub_lastrun   ON subdomain(last_seen_run);
CREATE INDEX ix_http_lastrun  ON http_service(last_seen_run);
-- A host's latest answers are the records of its highest run: MAX(last_seen_run) per host.
CREATE INDEX ix_dns_sub_run   ON dns_record(subdomain_id, last_seen_run);
-- Hosts hidden by a scope change (SCOPE-07) are few: the count for the "hidden by scope" note
-- reads this small index instead of the whole table.
CREATE INDEX ix_sub_hidden    ON subdomain(id) WHERE hidden_by_scope = 1;
-- Hosts waiting for a scope decision (SCOPE-10) are counted the same way.
CREATE INDEX ix_sub_pending   ON subdomain(id) WHERE scope_state = 'pending';
