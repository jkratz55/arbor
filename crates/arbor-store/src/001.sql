CREATE TABLE bookmarks (
    path BLOB PRIMARY KEY NOT NULL,
    identity BLOB NOT NULL,
    trusted INTEGER NOT NULL DEFAULT 0,
    pinned INTEGER NOT NULL DEFAULT 0,
    opened INTEGER NOT NULL DEFAULT (unixepoch())
) STRICT;
CREATE TABLE drafts (
    checkout BLOB NOT NULL,
    branch BLOB NOT NULL,
    mode TEXT NOT NULL,
    revision INTEGER NOT NULL,
    message TEXT NOT NULL,
    head TEXT,
    updated INTEGER NOT NULL DEFAULT (unixepoch()),
    PRIMARY KEY(checkout,branch,mode)
) STRICT;
CREATE TABLE settings (
    key TEXT PRIMARY KEY,
    value BLOB NOT NULL
) STRICT;
CREATE TABLE operations (
    id INTEGER PRIMARY KEY,
    checkout BLOB NOT NULL,
    shared BLOB NOT NULL,
    action TEXT NOT NULL,
    phase TEXT NOT NULL,
    branch BLOB,
    before_id TEXT,
    after_id TEXT,
    created INTEGER NOT NULL DEFAULT (unixepoch()),
    finished INTEGER
) STRICT;
CREATE INDEX by_checkout ON operations(checkout,id DESC);
CREATE TABLE recovery (
    id INTEGER PRIMARY KEY,
    operation INTEGER NOT NULL REFERENCES operations(id),
    kind TEXT NOT NULL,
    path BLOB,
    locator TEXT NOT NULL,
    size INTEGER,
    checksum BLOB,
    mode INTEGER,
    expires INTEGER NOT NULL
) STRICT;
