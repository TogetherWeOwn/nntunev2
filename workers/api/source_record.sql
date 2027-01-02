-- The record of source starts (SOURCE_RECORD), in a database of its own that no restore of the app's
-- data touches. The login gets SELECT and INSERT only. The triggers also stop the owner's mistakes.
CREATE TABLE source_requests (
    seq bigint PRIMARY KEY,
    line jsonb NOT NULL
);
CREATE FUNCTION source_requests_append_only() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'source_requests is append-only';
END $$;
CREATE TRIGGER source_requests_no_change BEFORE UPDATE OR DELETE ON source_requests
    FOR EACH ROW EXECUTE FUNCTION source_requests_append_only();
CREATE TRIGGER source_requests_no_truncate BEFORE TRUNCATE ON source_requests
    FOR EACH STATEMENT EXECUTE FUNCTION source_requests_append_only();
