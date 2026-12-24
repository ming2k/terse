-- Frozen from a v7 workspace. Keep this independent of the live DDL.
PRAGMA application_id = 0x54525345;
CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE documents (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    title       TEXT NOT NULL DEFAULT '',
    status      TEXT NOT NULL DEFAULT 'active' CHECK (status IN ('active', 'trashed')),
    created_at  TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at  TEXT NOT NULL DEFAULT (datetime('now')),
    revision    INTEGER NOT NULL DEFAULT 0,
    next_block_id INTEGER NOT NULL DEFAULT 2
);
CREATE TABLE blocks (
    id           INTEGER NOT NULL,
    document_id  INTEGER NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
    ord          INTEGER NOT NULL,
    text         TEXT NOT NULL DEFAULT '',
    revision     INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (document_id, id),
    UNIQUE (document_id, ord)
);
CREATE INDEX idx_blocks_doc ON blocks(document_id, ord);
CREATE TABLE sources (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    type          TEXT NOT NULL DEFAULT 'web',
    uri           TEXT NOT NULL DEFAULT '',
    local_path    TEXT NOT NULL DEFAULT '',
    metadata_json TEXT NOT NULL DEFAULT '{}',
    content_hash  TEXT NOT NULL DEFAULT '',
    created_at    TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE TABLE knowledge_objects (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    type            INTEGER NOT NULL,
    canonical_text  TEXT NOT NULL,
    attrs_json      TEXT NOT NULL DEFAULT '{}',
    status          TEXT NOT NULL DEFAULT 'draft',
    importance      TEXT NOT NULL DEFAULT 'normal',
    origin          INTEGER NOT NULL DEFAULT 0,
    confirmed       INTEGER NOT NULL DEFAULT 0,
    created_at      TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at      TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE INDEX idx_objects_status ON knowledge_objects(status);
CREATE TABLE relations (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    source_id   INTEGER NOT NULL REFERENCES knowledge_objects(id) ON DELETE CASCADE,
    type        INTEGER NOT NULL,
    target_id   INTEGER NOT NULL REFERENCES knowledge_objects(id) ON DELETE CASCADE,
    attrs_json  TEXT NOT NULL DEFAULT '{}',
    origin      INTEGER NOT NULL DEFAULT 0,
    confirmed   INTEGER NOT NULL DEFAULT 0,
    created_at  TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at  TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE INDEX idx_relations_source ON relations(source_id);
CREATE INDEX idx_relations_target ON relations(target_id);
CREATE TABLE prompts (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    type            INTEGER NOT NULL,
    content_json    TEXT NOT NULL DEFAULT '{}',
    status          TEXT NOT NULL DEFAULT 'draft',
    origin          INTEGER NOT NULL DEFAULT 0,
    confirmed       INTEGER NOT NULL DEFAULT 0,
    created_at      TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at      TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE TABLE prompt_targets (
    prompt_id  INTEGER NOT NULL REFERENCES prompts(id) ON DELETE CASCADE,
    object_id  INTEGER NOT NULL REFERENCES knowledge_objects(id) ON DELETE CASCADE,
    PRIMARY KEY (prompt_id, object_id)
);
CREATE TABLE review_states (
    prompt_id      INTEGER PRIMARY KEY REFERENCES prompts(id) ON DELETE CASCADE,
    difficulty     REAL NOT NULL DEFAULT 0.0,
    stability      REAL NOT NULL DEFAULT 0.0,
    due_at         TEXT NOT NULL DEFAULT (datetime('now')),
    last_review_at TEXT
);
CREATE TABLE review_logs (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    prompt_id     INTEGER NOT NULL REFERENCES prompts(id) ON DELETE CASCADE,
    answer        TEXT NOT NULL DEFAULT '',
    correctness   INTEGER NOT NULL DEFAULT 0,
    effort        INTEGER NOT NULL DEFAULT 0,
    confidence    INTEGER NOT NULL DEFAULT 0,
    hints_used    INTEGER NOT NULL DEFAULT 0,
    duration_ms   INTEGER NOT NULL DEFAULT 0,
    reviewed_at   TEXT NOT NULL DEFAULT (datetime('now')),
    metadata_json TEXT NOT NULL DEFAULT '{}'
);
CREATE TABLE captures (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    content    TEXT NOT NULL DEFAULT '',
    kind       TEXT NOT NULL DEFAULT 'text',
    intent     INTEGER NOT NULL DEFAULT 0,
    status     TEXT NOT NULL DEFAULT 'inbox',
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    converted_document_id INTEGER
);
CREATE INDEX idx_captures_status ON captures(status);
CREATE TABLE projects (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    title      TEXT NOT NULL DEFAULT '',
    status     TEXT NOT NULL DEFAULT 'active',
    attrs_json TEXT NOT NULL DEFAULT '{}',
    created_at TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE TABLE project_links (
    project_id  INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    entity_type TEXT NOT NULL,
    entity_id   INTEGER NOT NULL,
    PRIMARY KEY (project_id, entity_type, entity_id)
);
CREATE TABLE events (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    entity_type  TEXT NOT NULL,
    entity_id    INTEGER NOT NULL,
    event_type   TEXT NOT NULL,
    payload_json TEXT NOT NULL DEFAULT '{}',
    created_at   TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE INDEX idx_events_entity ON events(entity_type, entity_id);
CREATE VIRTUAL TABLE documents_fts USING fts5(title, body, tokenize='unicode61');
CREATE VIRTUAL TABLE captures_fts USING fts5(content, tokenize='unicode61');
CREATE TABLE blobs (
    hash            TEXT PRIMARY KEY,
    mime            TEXT NOT NULL DEFAULT 'application/octet-stream',
    byte_len        INTEGER NOT NULL,
    width           INTEGER,
    height          INTEGER,
    created_at      TEXT NOT NULL DEFAULT (datetime('now')),
    unreferenced_at TEXT
);
CREATE INDEX idx_blobs_unreferenced ON blobs(unreferenced_at)
    WHERE unreferenced_at IS NOT NULL;
CREATE TABLE document_blobs (
    document_id INTEGER NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
    blob_hash   TEXT NOT NULL,
    PRIMARY KEY (document_id, blob_hash)
);
CREATE INDEX idx_document_blobs_hash ON document_blobs(blob_hash);
CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE blob_payloads (
    hash TEXT PRIMARY KEY REFERENCES blobs(hash) ON DELETE CASCADE,
    data BLOB NOT NULL
);

INSERT INTO meta VALUES ('schema_version','7'), ('workspace_id','0123456789abcdef0123456789abcdef');
INSERT INTO settings VALUES ('settings.future','preserve');
INSERT INTO documents (id, title, revision, next_block_id) VALUES (12,'Anchor',9,17);
INSERT INTO blocks VALUES (3,12,0,'# Anchor',4), (5,12,1,'![file](blob://602a5e69c3021bdbd3d25156a02d2cbb467605b8203248eea6af3fb42168d663)',9);
INSERT INTO documents_fts (rowid,title,body) VALUES (12,'Anchor','# Anchor
![file](blob://602a5e69c3021bdbd3d25156a02d2cbb467605b8203248eea6af3fb42168d663)');
INSERT INTO blobs (hash, byte_len) VALUES ('602a5e69c3021bdbd3d25156a02d2cbb467605b8203248eea6af3fb42168d663',10);
INSERT INTO blob_payloads VALUES ('602a5e69c3021bdbd3d25156a02d2cbb467605b8203248eea6af3fb42168d663',x'6174746163686d656e74');
INSERT INTO document_blobs VALUES (12,'602a5e69c3021bdbd3d25156a02d2cbb467605b8203248eea6af3fb42168d663');
