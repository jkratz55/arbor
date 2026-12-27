ALTER TABLE recovery ADD COLUMN restore_check BLOB;
CREATE INDEX recovery_by_operation ON recovery(operation);

