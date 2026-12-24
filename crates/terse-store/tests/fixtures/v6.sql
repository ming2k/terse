
CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE documents (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    title       TEXT NOT NULL DEFAULT '',
    status      TEXT NOT NULL DEFAULT 'active' CHECK (status IN ('active', 'trashed')),
    created_at  TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at  TEXT NOT NULL DEFAULT (datetime('now')),
    revision    INTEGER NOT NULL DEFAULT 0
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
    created_at TEXT NOT NULL DEFAULT (datetime('now'))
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
