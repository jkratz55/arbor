-- Never guess an endpoint for a pre-upgrade receipt. The fingerprint is
-- over the exact approved push address, independent of remote aliases.
ALTER TABLE operations ADD COLUMN endpoint_check BLOB CHECK(endpoint_check IS NULL OR length(endpoint_check)=32);
ALTER TABLE operations ADD COLUMN observed_at INTEGER;
ALTER TABLE operations ADD COLUMN observed_tip TEXT;
ALTER TABLE operations ADD COLUMN observation_no INTEGER NOT NULL DEFAULT 0;
CREATE INDEX pending_publications ON operations(shared,endpoint_check,destination)
    WHERE observed_at IS NULL AND phase IN ('Uncertain','Interrupted');
