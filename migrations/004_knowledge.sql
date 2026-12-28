CREATE TABLE record (
    checkout_id TEXT NOT NULL REFERENCES checkout (id),
    id TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('note', 'feature')),
    title TEXT NOT NULL,
    body TEXT NOT NULL,
    origin TEXT NOT NULL,
    base TEXT,
    saved_at INTEGER NOT NULL,
    PRIMARY KEY (checkout_id, id)
);

CREATE TABLE record_cite (
    checkout_id TEXT NOT NULL,
    record_id TEXT NOT NULL,
    position INTEGER NOT NULL,
    path TEXT NOT NULL,
    key TEXT NOT NULL,
    start_line INTEGER NOT NULL,
    end_line INTEGER NOT NULL,
    digest TEXT NOT NULL,
    PRIMARY KEY (checkout_id, record_id, position),
    FOREIGN KEY (checkout_id, record_id) REFERENCES record (checkout_id, id) ON DELETE CASCADE
);
CREATE INDEX record_cite_by_key ON record_cite (checkout_id, key);

CREATE TABLE record_seen (
    checkout_id TEXT NOT NULL,
    record_id TEXT NOT NULL,
    revision TEXT NOT NULL,
    PRIMARY KEY (checkout_id, record_id, revision),
    FOREIGN KEY (checkout_id, record_id) REFERENCES record (checkout_id, id) ON DELETE CASCADE
);

INSERT INTO record (checkout_id, id, kind, title, body, origin, base, saved_at)
SELECT checkout_id, id, 'note', '', body, origin, NULL, created_at / 1000 FROM annotation;

INSERT INTO record_cite (checkout_id, record_id, position, path, key, start_line, end_line, digest)
SELECT a.checkout_id, a.id, ROW_NUMBER() OVER (PARTITION BY a.id ORDER BY e.path) - 1,
    e.path, a.subject, 0, 0, e.digest
FROM annotation a JOIN annotation_evidence e ON e.annotation_id = a.id;

INSERT INTO record_cite (checkout_id, record_id, position, path, key, start_line, end_line, digest)
SELECT a.checkout_id, a.id, 0, '', a.subject, 0, 0, ''
FROM annotation a
WHERE NOT EXISTS (SELECT 1 FROM annotation_evidence e WHERE e.annotation_id = a.id);

DROP TABLE annotation_evidence;
DROP TABLE annotation;
