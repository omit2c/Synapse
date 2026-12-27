CREATE TABLE task (
    id TEXT PRIMARY KEY,
    checkout_id TEXT NOT NULL REFERENCES checkout (id),
    title TEXT NOT NULL,
    closed INTEGER NOT NULL DEFAULT 0 CHECK (closed IN (0, 1)),
    personal INTEGER NOT NULL DEFAULT 0 CHECK (personal IN (0, 1)),
    created_at INTEGER NOT NULL
);

CREATE TABLE handover (
    id INTEGER PRIMARY KEY,
    task_id TEXT NOT NULL REFERENCES task (id) ON DELETE CASCADE,
    checkout_id TEXT NOT NULL REFERENCES checkout (id),
    saved_by TEXT NOT NULL,
    snapshot TEXT NOT NULL,
    saved_at INTEGER NOT NULL
);
CREATE INDEX handover_by_task ON handover (task_id);

CREATE TABLE handover_item (
    handover_id INTEGER NOT NULL REFERENCES handover (id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK (kind IN ('pending', 'question', 'decision', 'done')),
    position INTEGER NOT NULL,
    body TEXT NOT NULL,
    PRIMARY KEY (handover_id, kind, position)
);

CREATE TABLE handover_evidence (
    handover_id INTEGER NOT NULL REFERENCES handover (id) ON DELETE CASCADE,
    position INTEGER NOT NULL,
    path TEXT NOT NULL,
    key TEXT NOT NULL,
    start_line INTEGER NOT NULL,
    end_line INTEGER NOT NULL,
    digest TEXT NOT NULL,
    PRIMARY KEY (handover_id, position)
);

CREATE TABLE task_file (
    task_id TEXT NOT NULL REFERENCES task (id) ON DELETE CASCADE,
    path TEXT NOT NULL,
    digest TEXT NOT NULL,
    PRIMARY KEY (task_id, path)
);

CREATE TABLE personal_note (
    id TEXT PRIMARY KEY,
    body TEXT NOT NULL,
    created_at INTEGER NOT NULL
);
