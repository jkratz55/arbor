ALTER TABLE operations ADD COLUMN remote_name TEXT;
ALTER TABLE operations ADD COLUMN destination TEXT;
ALTER TABLE operations ADD COLUMN previous_tip TEXT;
ALTER TABLE operations ADD COLUMN proposed_tip TEXT;
CREATE INDEX by_shared_action ON operations(shared,action);
