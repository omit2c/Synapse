CREATE TABLE file (
    checkout_id TEXT NOT NULL REFERENCES checkout (id),
    path TEXT NOT NULL,
    digest TEXT NOT NULL,
    analyzer TEXT NOT NULL,
    facts_digest TEXT,
    error TEXT,
    size INTEGER NOT NULL,
    mtime INTEGER,
    indexed_at INTEGER NOT NULL,
    PRIMARY KEY (checkout_id, path)
);

CREATE TABLE fact (
    id INTEGER PRIMARY KEY,
    checkout_id TEXT NOT NULL,
    path TEXT NOT NULL,
    key TEXT NOT NULL,
    kind TEXT NOT NULL,
    name TEXT NOT NULL,
    start_line INTEGER NOT NULL,
    end_line INTEGER NOT NULL,
    FOREIGN KEY (checkout_id, path) REFERENCES file (checkout_id, path) ON DELETE CASCADE,
    UNIQUE (checkout_id, path, key, start_line)
);
CREATE INDEX fact_by_name ON fact (checkout_id, name);
CREATE INDEX fact_by_key ON fact (checkout_id, key);

CREATE TABLE edge (
    id INTEGER PRIMARY KEY,
    checkout_id TEXT NOT NULL,
    path TEXT NOT NULL,
    source_key TEXT NOT NULL,
    kind TEXT NOT NULL,
    target_key TEXT NOT NULL,
    start_line INTEGER NOT NULL,
    end_line INTEGER NOT NULL,
    FOREIGN KEY (checkout_id, path) REFERENCES file (checkout_id, path) ON DELETE CASCADE,
    UNIQUE (checkout_id, path, source_key, kind, target_key, start_line)
);
CREATE INDEX edge_from ON edge (checkout_id, source_key);
CREATE INDEX edge_to ON edge (checkout_id, target_key);

CREATE TABLE gap (
    id INTEGER PRIMARY KEY,
    checkout_id TEXT NOT NULL,
    path TEXT NOT NULL,
    start_line INTEGER NOT NULL,
    end_line INTEGER NOT NULL,
    reason TEXT NOT NULL,
    FOREIGN KEY (checkout_id, path) REFERENCES file (checkout_id, path) ON DELETE CASCADE
);

CREATE VIRTUAL TABLE fact_search USING fts5 (name, path, tokenize = 'trigram');

CREATE TRIGGER fact_search_insert AFTER INSERT ON fact BEGIN
    INSERT INTO fact_search (rowid, name, path) VALUES (new.id, new.name, new.path);
END;

CREATE TRIGGER fact_search_delete AFTER DELETE ON fact BEGIN
    DELETE FROM fact_search WHERE rowid = old.id;
END;

CREATE TABLE analysis (
    digest TEXT NOT NULL,
    path TEXT NOT NULL,
    analyzer TEXT NOT NULL,
    output TEXT NOT NULL,
    PRIMARY KEY (digest, path, analyzer)
);

CREATE TABLE index_state (
    checkout_id TEXT PRIMARY KEY REFERENCES checkout (id),
    state TEXT NOT NULL CHECK (state IN ('indexing', 'ready', 'failed')),
    done INTEGER NOT NULL,
    total INTEGER NOT NULL,
    error TEXT,
    snapshot TEXT,
    finished_at INTEGER
);

CREATE TABLE annotation (
    id TEXT PRIMARY KEY,
    checkout_id TEXT NOT NULL REFERENCES checkout (id),
    subject TEXT NOT NULL,
    body TEXT NOT NULL,
    origin TEXT NOT NULL,
    created_at INTEGER NOT NULL
);
CREATE INDEX annotation_by_subject ON annotation (checkout_id, subject);

CREATE TABLE annotation_evidence (
    annotation_id TEXT NOT NULL REFERENCES annotation (id) ON DELETE CASCADE,
    path TEXT NOT NULL,
    digest TEXT NOT NULL,
    PRIMARY KEY (annotation_id, path)
);
