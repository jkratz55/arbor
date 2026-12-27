-- Old windows can retain a recovery ID after another window deletes it.
-- Keep the maximum allocated ID even when the last protection expires.
CREATE TABLE protected_items (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    operation INTEGER NOT NULL REFERENCES operations(id),
    kind TEXT NOT NULL,
    path BLOB,
    locator TEXT NOT NULL,
    size INTEGER,
    checksum BLOB,
    mode INTEGER,
    expires INTEGER NOT NULL,
    restore_check BLOB
) STRICT;
-- Old restore checks do not bind the identity of the saved destination.
-- Keep their bytes and Save Copy support, but retire in-place approvals.
INSERT INTO protected_items(id,operation,kind,path,locator,size,checksum,mode,expires)
    SELECT id,operation,kind,path,locator,size,checksum,mode,expires FROM recovery;
DROP TABLE recovery;
ALTER TABLE protected_items RENAME TO recovery;
CREATE INDEX recovery_by_operation ON recovery(operation);
