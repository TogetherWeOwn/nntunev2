-- The rights of the API's placement coordinator, the login behind its MB_PLACEMENT_DB binding.
-- The Operator runs this on the direct route to the mirror's writable primary, as the owner of the
-- gate, ledger and catalogue tables, with the mirror pins the writer uses:
--   psql -X -v login=... -v database_oid=... -v incarnation=... -v started_us=... \
--        -f placement_coordinator_grants.sql
-- The login must already exist. This installs no gate, opens none and reads no password.
-- It commits nothing unless every check passes, and running it again changes nothing.
\set ON_ERROR_STOP on
BEGIN;
SELECT pg_catalog.set_config('placement.login', :'login', true),
       pg_catalog.set_config('placement.database_oid', :'database_oid', true),
       pg_catalog.set_config('placement.incarnation', :'incarnation', true),
       pg_catalog.set_config('placement.started_us', :'started_us', true) \g /dev/null

DO $$
DECLARE
    coordinator oid := (SELECT oid FROM pg_catalog.pg_roles
        WHERE rolname = pg_catalog.current_setting('placement.login'));
BEGIN
    IF pg_catalog.pg_is_in_recovery() THEN
        RAISE EXCEPTION 'placement coordinator refused: this is a standby';
    END IF;
    IF pg_catalog.current_setting('placement.incarnation') !~ '^[0-9a-f]{32}$'
       OR pg_catalog.current_setting('cluster_name') <> pg_catalog.current_setting('placement.incarnation')
       OR (extract(epoch FROM pg_catalog.pg_postmaster_start_time()) * 1000000)::bigint::text
          <> pg_catalog.current_setting('placement.started_us')
       OR (SELECT oid::text FROM pg_catalog.pg_database WHERE datname = pg_catalog.current_database())
          <> pg_catalog.current_setting('placement.database_oid') THEN
        RAISE EXCEPTION 'placement coordinator refused: not the pinned mirror primary';
    END IF;
    IF (SELECT count(*) FROM pg_catalog.pg_class
        WHERE oid IN (pg_catalog.to_regclass('public.nntune_placement_gate_v1'),
                      pg_catalog.to_regclass('public.nntune_placement_claims_v1'))
          AND relkind = 'r' AND relpersistence = 'p') <> 2
       OR NOT EXISTS (SELECT FROM pg_catalog.pg_trigger
            WHERE tgrelid = pg_catalog.to_regclass('public.nntune_placement_claims_v1')
              AND tgname = 'nntune_placement_binding_v1' AND tgenabled IN ('O', 'A')) THEN
        RAISE EXCEPTION 'placement coordinator refused: no durable gate, ledger and claim binding';
    END IF;
    IF NOT EXISTS (SELECT FROM pg_catalog.pg_roles WHERE oid = coordinator AND rolcanlogin
            AND NOT (rolsuper OR rolcreaterole OR rolcreatedb OR rolreplication OR rolbypassrls))
       OR EXISTS (SELECT FROM pg_catalog.pg_auth_members WHERE member = coordinator)
       OR EXISTS (SELECT FROM pg_catalog.pg_shdepend
            WHERE refclassid = 'pg_catalog.pg_authid'::pg_catalog.regclass
              AND refobjid = coordinator AND deptype = 'o') THEN
        RAISE EXCEPTION 'placement coordinator refused: not a plain login that owns nothing and is in no role';
    END IF;
END $$;

GRANT CONNECT ON DATABASE :"DBNAME" TO :"login";
-- rights:begin
REVOKE ALL ON public.nntune_placement_gate_v1, public.nntune_placement_claims_v1, public.mb_release,
    public.mb_track, public.mb_recording, public.mb_artist, public.mb_recording_isrc FROM :"login";
GRANT USAGE ON SCHEMA public TO :"login";
GRANT SELECT, UPDATE (in_flight, writer, operation) ON public.nntune_placement_gate_v1 TO :"login";
GRANT SELECT, INSERT (claim, publisher), UPDATE (app_xid, app_started_us, app_incarnation, retired_at)
    ON public.nntune_placement_claims_v1 TO :"login";
-- The release, positions and recordings a publication rereads. These stay column grants: the replay
-- deploy gives every login that can read the whole of mb_track the mirror's checkpoint as well.
GRANT SELECT (mbid, artist_mbid, release_group_mbid) ON public.mb_release TO :"login";
GRANT SELECT (release_mbid, recording_mbid, medium_no, track_no) ON public.mb_track TO :"login";
GRANT SELECT (mbid, release_mbid, title, duration_ms) ON public.mb_recording TO :"login";
GRANT SELECT (mbid, name) ON public.mb_artist TO :"login";
GRANT SELECT (recording_mbid) ON public.mb_recording_isrc TO :"login";
-- rights:end

-- Anything the login can do beyond the list above, granted to it or to everyone.
DO $$
DECLARE
    coordinator oid := (SELECT oid FROM pg_catalog.pg_roles
        WHERE rolname = pg_catalog.current_setting('placement.login'));
    listed oid[] := ARRAY['public.nntune_placement_gate_v1', 'public.nntune_placement_claims_v1',
        'public.mb_release', 'public.mb_track', 'public.mb_recording', 'public.mb_artist',
        'public.mb_recording_isrc']::pg_catalog.regclass[]::oid[];
    excess text;
BEGIN
    SELECT pg_catalog.string_agg(DISTINCT what, ', ') INTO excess FROM (
        SELECT pg_catalog.format('%s on %s', x.privilege_type, c.oid::pg_catalog.regclass) AS what
        FROM pg_catalog.pg_class c
        JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
        CROSS JOIN LATERAL (
            SELECT * FROM pg_catalog.aclexplode(c.relacl)
            UNION ALL SELECT e.* FROM pg_catalog.pg_attribute a, pg_catalog.aclexplode(a.attacl) e
                WHERE a.attrelid = c.oid AND NOT a.attisdropped) x
        WHERE n.nspname NOT IN ('pg_catalog', 'information_schema')
          AND (x.grantee = coordinator AND (c.oid <> ALL (listed) OR x.grantor <> c.relowner)
               OR x.grantee = 0 AND x.privilege_type <> 'SELECT')
        UNION ALL
        SELECT 'CREATE on schema ' || pg_catalog.quote_ident(nspname) FROM pg_catalog.pg_namespace
        WHERE pg_catalog.has_schema_privilege(coordinator, oid, 'CREATE')
        UNION ALL
        SELECT 'CREATE on the database'
        WHERE pg_catalog.has_database_privilege(coordinator, pg_catalog.current_database(), 'CREATE')
        UNION ALL
        SELECT 'owner rights of ' || p.oid::pg_catalog.regprocedure FROM pg_catalog.pg_proc p
        JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace
        WHERE p.prosecdef AND p.prorettype <> 'pg_catalog.trigger'::pg_catalog.regtype
          AND n.nspname NOT IN ('pg_catalog', 'information_schema')
          AND pg_catalog.has_function_privilege(coordinator, p.oid, 'EXECUTE')
        UNION ALL
        -- A login that can read the checkpoint is also asked for the titles it confirms.
        SELECT 'SELECT on mb_cc0_refresh_state without mb_track.title'
        WHERE pg_catalog.has_table_privilege(coordinator,
                pg_catalog.to_regclass('public.mb_cc0_refresh_state'), 'SELECT')
          AND NOT EXISTS (SELECT FROM pg_catalog.pg_attribute
            WHERE attrelid = 'public.mb_track'::pg_catalog.regclass AND attname = 'title'
              AND NOT attisdropped
              AND pg_catalog.has_column_privilege(coordinator, attrelid, attnum, 'SELECT'))) found;
    IF excess IS NOT NULL THEN
        RAISE EXCEPTION 'placement coordinator refused: it can do more than publish: %', excess;
    END IF;
END $$;
COMMIT;
