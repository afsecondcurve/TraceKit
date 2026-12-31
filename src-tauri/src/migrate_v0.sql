ALTER TABLE workspaces ADD COLUMN file_id TEXT NOT NULL DEFAULT '';
ALTER TABLE workspaces ADD COLUMN high_water INTEGER NOT NULL DEFAULT 0;
ALTER TABLE workspaces ADD COLUMN generation INTEGER NOT NULL DEFAULT 1;
ALTER TABLE workspaces ADD COLUMN last_scan_complete INTEGER NOT NULL DEFAULT 0;

ALTER TABLE issues ADD COLUMN context_logs TEXT NOT NULL DEFAULT '';
ALTER TABLE issues ADD COLUMN log_time TEXT NOT NULL DEFAULT '';
ALTER TABLE issues ADD COLUMN first_seen INTEGER NOT NULL DEFAULT 0;
ALTER TABLE issues ADD COLUMN status TEXT NOT NULL DEFAULT 'open';
ALTER TABLE issues ADD COLUMN analysis_meta TEXT NOT NULL DEFAULT '';
ALTER TABLE issues ADD COLUMN analysis_key TEXT NOT NULL DEFAULT '';
ALTER TABLE issues ADD COLUMN review_by INTEGER NOT NULL DEFAULT 0;
ALTER TABLE issues ADD COLUMN verify_count INTEGER NOT NULL DEFAULT 0;

ALTER TABLE runs ADD COLUMN complete INTEGER NOT NULL DEFAULT 1;

UPDATE issues SET first_seen=last_seen WHERE first_seen=0;
UPDATE issues SET status=CASE WHEN resolved=1 THEN 'resolved' ELSE 'open' END;
UPDATE workspaces SET high_water=cursor;

CREATE TABLE IF NOT EXISTS issue_events(
 id INTEGER PRIMARY KEY AUTOINCREMENT, issue INTEGER NOT NULL REFERENCES issues ON DELETE CASCADE,
 time INTEGER NOT NULL DEFAULT (unixepoch()), kind TEXT NOT NULL, detail TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_issue_events_issue ON issue_events(issue, id DESC);
CREATE INDEX IF NOT EXISTS idx_issues_ws_status ON issues(workspace,status);

CREATE TABLE IF NOT EXISTS patches(
 id INTEGER PRIMARY KEY AUTOINCREMENT, issue INTEGER NOT NULL REFERENCES issues ON DELETE CASCADE,
 rel_path TEXT NOT NULL, old_text TEXT NOT NULL, new_text TEXT NOT NULL, base_sha256 TEXT NOT NULL,
 start_line INTEGER NOT NULL DEFAULT 1, applied_sha256 TEXT NOT NULL DEFAULT '',
 backup_path TEXT NOT NULL DEFAULT '', state TEXT NOT NULL DEFAULT 'proposed',
 created_at INTEGER NOT NULL DEFAULT (unixepoch()), applied_at INTEGER
);
CREATE INDEX IF NOT EXISTS idx_patches_issue_state ON patches(issue, state);

CREATE TABLE IF NOT EXISTS seen_events(
 workspace INTEGER NOT NULL REFERENCES workspaces ON DELETE CASCADE,
 generation INTEGER NOT NULL, end_offset INTEGER NOT NULL, line_hash TEXT NOT NULL,
 PRIMARY KEY(workspace, generation, end_offset)
);
CREATE INDEX IF NOT EXISTS idx_seen_events_hash ON seen_events(workspace, line_hash);

INSERT INTO issue_events(issue,kind,detail)
SELECT id,'migrate','数据库已升级：保留历史记录与处理状态' FROM issues;
