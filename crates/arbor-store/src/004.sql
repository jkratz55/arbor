-- Retain the approved order and checksums, never the replacement messages.
CREATE TABLE replays (
    operation INTEGER PRIMARY KEY REFERENCES operations(id),
    base TEXT NOT NULL,
    target TEXT NOT NULL,
    paused BLOB,
    completed INTEGER UNIQUE REFERENCES operations(id),
    result TEXT,
    aborted INTEGER NOT NULL DEFAULT 0,
    CHECK ((completed IS NULL) = (result IS NULL)),
    CHECK (completed IS NULL OR paused IS NULL)
) STRICT;
CREATE TABLE replay_steps (
    operation INTEGER NOT NULL REFERENCES replays(operation),
    position INTEGER NOT NULL CHECK(position BETWEEN 1 AND 100),
    original_position INTEGER NOT NULL CHECK(original_position BETWEEN 1 AND 100),
    source TEXT NOT NULL,
    verb TEXT NOT NULL CHECK(verb IN ('pick','reword','drop','fixup','squash')),
    message_check BLOB NOT NULL CHECK(length(message_check)=32),
    skipped INTEGER NOT NULL DEFAULT 0,
    adapted INTEGER NOT NULL DEFAULT 0,
    rewritten TEXT,
    PRIMARY KEY(operation,position),
    UNIQUE(operation,original_position),
    UNIQUE(operation,source)
) STRICT;
