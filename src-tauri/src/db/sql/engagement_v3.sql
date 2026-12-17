-- engagement.db v3 (Module 3b): the headers a program asks testers to send (ENG-10).
-- The rest of the program profile (ENG-09, ENG-10) lives in `meta`: program_platform, program_url,
-- program_handle, scope_copied_at, program_rules, probe_rate_cap, probe_rate_unit, user_agent.
-- It is in engagement.db, not app.db, so deleting the engagement deletes it too (ENG-06).
CREATE TABLE program_header (
  id INTEGER PRIMARY KEY,
  name TEXT NOT NULL,
  value TEXT NOT NULL,
  position INTEGER NOT NULL
);
