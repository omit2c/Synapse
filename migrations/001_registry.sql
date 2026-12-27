CREATE TABLE workspace (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL UNIQUE
);

CREATE TABLE project (
    id INTEGER PRIMARY KEY,
    identity TEXT NOT NULL UNIQUE
);

CREATE TABLE checkout (
    id TEXT PRIMARY KEY DEFAULT (lower(hex(randomblob(16)))),
    project_id INTEGER NOT NULL REFERENCES project (id),
    root TEXT NOT NULL UNIQUE
);

CREATE TABLE registration (
    workspace_id INTEGER NOT NULL REFERENCES workspace (id),
    checkout_id TEXT NOT NULL REFERENCES checkout (id),
    PRIMARY KEY (workspace_id, checkout_id)
);

CREATE TABLE browser_token (
    token TEXT PRIMARY KEY,
    kind TEXT NOT NULL CHECK (kind IN ('code', 'session')),
    expires_at INTEGER NOT NULL
);
