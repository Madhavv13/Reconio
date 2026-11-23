-- engagement.db v2 (Module 2): what run details show per chunk, and who decided a third-party host.
ALTER TABLE run_chunk ADD COLUMN finished_at INTEGER;
ALTER TABLE run_chunk ADD COLUMN out_count INTEGER NOT NULL DEFAULT 0;   -- results the chunk produced
ALTER TABLE subdomain ADD COLUMN decided_by TEXT;                        -- SCOPE-11: OS user who chose Probe or Skip
ALTER TABLE subdomain ADD COLUMN decided_at INTEGER;
ALTER TABLE subdomain ADD COLUMN decided_how TEXT;                       -- host | provider | policy | remembered_host | remembered_provider
CREATE INDEX ix_sub_third ON subdomain(third_party) WHERE third_party IS NOT NULL;
