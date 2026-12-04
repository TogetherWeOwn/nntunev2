SET search_path = public, pg_catalog;

-- Staging keeps its independently approved trial overlay and separate roles.
-- The protected app migration gives production the same three relations.
DO $publication$
DECLARE
    grantee record;
BEGIN
    IF current_database() <> 'nntunev2_production' THEN
        RETURN;
    END IF;

    CREATE TABLE public.storage_s3_locator_intents (
        object_id UUID PRIMARY KEY,
        root_version_id UUID NOT NULL,
        s3_bucket TEXT COLLATE "C" NOT NULL CHECK (
            octet_length(s3_bucket) BETWEEN 3 AND 63
            AND s3_bucket ~ '^[a-z0-9]([a-z0-9-]*[a-z0-9])?(\.[a-z0-9]([a-z0-9-]*[a-z0-9])?)*$'
            AND s3_bucket !~ '^[0-9]+(\.[0-9]+){3}$'
        ),
        s3_key TEXT COLLATE "C" NOT NULL,
        s3_version_id TEXT COLLATE "C",
        s3_etag TEXT COLLATE "C",
        FOREIGN KEY (object_id, root_version_id)
            REFERENCES public.storage_object_envelope_intents (object_id, root_version_id) ON DELETE RESTRICT,
        CHECK (num_nonnulls(s3_version_id, s3_etag) = 1),
        CHECK (s3_version_id IS NULL OR (
            octet_length(s3_version_id) BETWEEN 1 AND 1024
            AND s3_version_id <> 'null' AND s3_version_id ~ '^[!-~]+$'
        )),
        CHECK (s3_etag IS NULL OR (
            octet_length(s3_etag) BETWEEN 3 AND 1026 AND s3_etag ~ '^"[!#-~]+"$'
        ))
    );

    CREATE FUNCTION public.check_storage_s3_locator_intent() RETURNS trigger
    LANGUAGE plpgsql SET search_path = pg_catalog, public AS $locator$
    DECLARE
        generation UUID;
    BEGIN
        SELECT i.generation_id INTO generation
          FROM public.storage_object_intents i WHERE i.object_id = NEW.object_id;
        IF NOT FOUND THEN
            RAISE EXCEPTION 'missing storage object intent' USING ERRCODE = '23503';
        END IF;
        IF NEW.s3_key IS DISTINCT FROM ('media/' || encode(uuid_send(NEW.object_id), 'hex')
                                       || '/' || encode(uuid_send(generation), 'hex')) COLLATE "C" THEN
            RAISE EXCEPTION 'storage locator key does not match object intent' USING ERRCODE = '23514';
        END IF;
        RETURN NEW;
    END $locator$;

    CREATE TRIGGER storage_s3_locator_intent_context BEFORE INSERT
        ON public.storage_s3_locator_intents FOR EACH ROW
        EXECUTE FUNCTION public.check_storage_s3_locator_intent();
    CREATE TRIGGER storage_s3_locator_intent_append_only BEFORE UPDATE OR DELETE OR TRUNCATE
        ON public.storage_s3_locator_intents FOR EACH STATEMENT
        EXECUTE FUNCTION public.storage_object_intent_append_only();

    CREATE TABLE public.catalogue_s3_sources (
        track_id UUID PRIMARY KEY REFERENCES public.tracks (id),
        source_job_id TEXT REFERENCES public.ingest_jobs (id) ON DELETE SET NULL,
        accepted_seq BIGINT NOT NULL,
        object_id UUID NOT NULL REFERENCES public.storage_s3_locator_intents (object_id)
            REFERENCES public.storage_validated_digest_winners (object_id)
    );

    CREATE TABLE public.private_library_admissions (
        invite_id BIGINT NOT NULL REFERENCES public.invite_codes (id) ON DELETE CASCADE,
        recipient_id TEXT NOT NULL REFERENCES public.users (id) ON DELETE CASCADE,
        track_id UUID NOT NULL REFERENCES public.tracks (id) ON DELETE RESTRICT,
        accepted_seq BIGINT NOT NULL CHECK (accepted_seq > 0),
        object_id UUID NOT NULL,
        PRIMARY KEY (invite_id, track_id)
    );
    CREATE INDEX ON public.private_library_admissions (track_id);
    CREATE INDEX ON public.private_library_admissions (recipient_id);

    REVOKE ALL ON public.storage_s3_locator_intents, public.catalogue_s3_sources,
        public.private_library_admissions, public.service_accounts FROM PUBLIC;
    REVOKE ALL ON FUNCTION public.check_storage_s3_locator_intent() FROM PUBLIC;
    -- Default privileges must not give an existing runtime or sibling login a publication writer.
    FOR grantee IN
        SELECT DISTINCT acl.grantee AS role_id
          FROM pg_class c CROSS JOIN LATERAL aclexplode(c.relacl) acl
         WHERE c.oid IN ('public.storage_s3_locator_intents'::regclass, 'public.catalogue_s3_sources'::regclass,
                         'public.private_library_admissions'::regclass, 'public.service_accounts'::regclass)
           AND acl.grantee NOT IN (0, c.relowner)
    LOOP
        EXECUTE format('REVOKE ALL ON public.storage_s3_locator_intents, public.catalogue_s3_sources, '
                       'public.private_library_admissions, public.service_accounts FROM %I',
                       pg_get_userbyid(grantee.role_id));
    END LOOP;
    -- Standalone column grants on the existing plan table are separate from relacl.
    FOR grantee IN
        SELECT DISTINCT acl.grantee AS role_id, a.attname AS column_name
          FROM pg_class c JOIN pg_attribute a ON a.attrelid = c.oid
          CROSS JOIN LATERAL aclexplode(a.attacl) acl
         WHERE c.oid = 'public.service_accounts'::regclass
           AND a.attnum > 0 AND NOT a.attisdropped AND acl.grantee <> c.relowner
    LOOP
        EXECUTE format('REVOKE ALL (%I) ON public.service_accounts FROM %s',
                       grantee.column_name,
                       CASE WHEN grantee.role_id = 0 THEN 'PUBLIC'
                            ELSE quote_ident(pg_get_userbyid(grantee.role_id)) END);
    END LOOP;

    GRANT SELECT ON public.storage_s3_locator_intents, public.catalogue_s3_sources,
        public.private_library_admissions TO nntune_launch_runtime;
    -- PostgreSQL requires an UPDATE column for SELECT FOR SHARE. The runtime
    -- can lock the plan but cannot change its account or stream limit.
    GRANT SELECT (user_id, max_concurrent_streams), UPDATE (created_at)
        ON public.service_accounts TO nntune_launch_runtime;
END
$publication$;
