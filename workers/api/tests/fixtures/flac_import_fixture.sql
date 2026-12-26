-- Session helpers for new FLAC import tests. Every hash is synthetic; every
-- identifier is a fixed v4 UUID under the f1ac0000 prefix.
CREATE FUNCTION pg_temp.u(n INTEGER) RETURNS UUID LANGUAGE sql IMMUTABLE AS $$
    SELECT ('f1ac0000-0000-4000-8000-' || lpad(n::text, 12, '0'))::uuid
$$;
CREATE FUNCTION pg_temp.h(label TEXT) RETURNS BYTEA LANGUAGE sql IMMUTABLE AS $$
    SELECT sha256(convert_to(label, 'UTF8'))
$$;

CREATE FUNCTION pg_temp.refused(statement TEXT, state TEXT) RETURNS VOID LANGUAGE plpgsql AS $$
BEGIN
    EXECUTE statement;
    RAISE EXCEPTION 'accepted';
EXCEPTION WHEN OTHERS THEN
    IF SQLSTATE <> state THEN
        RAISE EXCEPTION 'expected % but got % (%): %', state, SQLSTATE, SQLERRM, statement;
    END IF;
END $$;

-- A stored object as the upload path leaves it. A job names the completed
-- upload session that stored it; legacy objects have none.
CREATE FUNCTION pg_temp.stored(n INTEGER, lib UUID, principal TEXT, job TEXT, sha BYTEA, bytes BIGINT)
RETURNS UUID LANGUAGE plpgsql AS $$
DECLARE
    env CONSTANT UUID := pg_temp.u(1);
    obj CONSTANT UUID := pg_temp.u(1000 + n);
    gen CONSTANT UUID := pg_temp.u(2000 + n);
    map CONSTANT UUID := pg_temp.u(3000 + n);
    envelope CONSTANT BIGINT := 48 + bytes + 16 * ((bytes + 65535) / 65536);
    done CONSTANT TIMESTAMPTZ := clock_timestamp();
BEGIN
    INSERT INTO public.storage_object_intents
    VALUES (obj, gen, env, lib, pg_temp.u(2), bytes, envelope, decode(repeat('ab', 48), 'hex'));
    INSERT INTO public.storage_plaintext_digest_claim_intents VALUES (obj, env, lib, bytes, sha);
    INSERT INTO public.storage_digest_map_intents (map_id, object_id, environment_id, library_id, plaintext_bytes)
    VALUES (map, obj, env, lib, bytes);
    INSERT INTO public.storage_digest_map_page_intents (map_id, chunk_count, page_index, expected_hash)
    SELECT map, chunk_count, 0, decode(repeat('cd', 32), 'hex') FROM public.storage_digest_map_intents WHERE map_id = map;
    INSERT INTO public.storage_digest_inventory_intents VALUES (map, 'media-' || n, ARRAY['page-' || n]);
    INSERT INTO public.storage_object_envelope_intents
    VALUES (obj, pg_temp.u(3), decode('4e4e544d454430310002', 'hex') || uuid_send(pg_temp.u(3)) || uuid_send(env)
            || uuid_send(lib) || uuid_send(obj) || uuid_send(gen) || uuid_send(pg_temp.u(2)) || int8send(bytes)
            || int8send(envelope) || decode(repeat('ab', 48), 'hex') || decode(repeat('00', 60), 'hex'));
    INSERT INTO public.storage_validated_digest_winners
        (object_id, environment_id, library_id, plaintext_bytes, plaintext_sha256, root_version_id, retain_until)
    VALUES (obj, env, lib, bytes, sha, pg_temp.u(3), 'infinity');
    IF job IS NOT NULL THEN
        INSERT INTO public.ingest_session_reservations (id, library_id, principal_id, idempotency_key, fingerprint,
            absolute_deadline, idle_deadline, terminal_reason, terminal_at, completed_map_id,
            multipart_object_id, multipart_bucket)
        VALUES (pg_temp.u(4000 + n), lib, principal, job, pg_temp.h(job), done, done, 'completed', done, map, obj,
                'flac-fixture');
    END IF;
    RETURN obj;
END $$;

-- What publication or adoption leaves for a track: its storage reference.
CREATE FUNCTION pg_temp.publish(lib UUID, obj UUID, track UUID) RETURNS VOID LANGUAGE plpgsql AS $$
BEGIN
    IF NOT EXISTS (SELECT FROM public.storage_validated_digest_references
                   WHERE (environment_id, library_id, reference_id, object_id) = (pg_temp.u(1), lib, track, obj))
       AND NOT public.attach_storage_digest_reference(pg_temp.u(1), lib, w.plaintext_sha256, w.plaintext_bytes, obj,
               i.generation_id, w.root_version_id, track, 'infinity')
           FROM public.storage_validated_digest_winners w JOIN public.storage_object_intents i USING (object_id)
           WHERE object_id = obj THEN
        RAISE EXCEPTION 'fixture publication refused';
    END IF;
END $$;

CREATE FUNCTION pg_temp.track(release UUID, medium INTEGER, slot INTEGER)
RETURNS UUID LANGUAGE sql AS $$
    INSERT INTO public.tracks (release_id, medium_no, track_no, mbid, title, duration_ms)
    VALUES (release, medium, slot, pg_temp.u(300), 'Tone', 1800)
    ON CONFLICT (release_id, medium_no, track_no) DO NOTHING;
    SELECT id FROM public.tracks WHERE (release_id, medium_no, track_no) = (release, medium, slot);
$$;

-- One received tone file. Its decoded audio is named by a label; the default
-- format is the CC0 tone's: 1.8 s of 44.1 kHz, 16-bit stereo with no mask tag.
-- Its stored FLAC is import n's unless stored_as names another import's.
CREATE FUNCTION pg_temp.record(
    n INTEGER, principal TEXT, lib UUID, release UUID, medium INTEGER, slot INTEGER,
    decoded TEXT DEFAULT 'tone', rate INTEGER DEFAULT 44100, bits SMALLINT DEFAULT 16,
    channels SMALLINT DEFAULT 2, mask INTEGER DEFAULT -1, samples BIGINT DEFAULT 79380,
    fingerprint TEXT DEFAULT 'tone', rejected TEXT DEFAULT NULL, stored_as INTEGER DEFAULT NULL,
    recording UUID DEFAULT pg_temp.u(300)
) RETURNS BOOLEAN LANGUAGE sql AS $$
    SELECT public.flac_import_record(
        principal, pg_temp.u(1), lib, pg_temp.u(100 + n), 'flac-job-' || n, release, medium, slot, recording,
        pg_temp.h('received-' || n), 43918 + n, jsonb_build_object('kind', 'fixture', 'file', 'tone-' || n || '.flac'),
        jsonb_build_object('tags', jsonb_build_array(jsonb_build_array('TITLE', 'Tone'), jsonb_build_array('GENRE', 'Test'))),
        substring(pg_temp.h('md5-' || decoded) FOR 16), rejected,
        CASE WHEN rejected IS NULL THEN pg_temp.h('stored-' || coalesce(stored_as, n)) END,
        CASE WHEN rejected IS NULL THEN 40000 + coalesce(stored_as, n) END,
        CASE WHEN rejected IS NULL THEN pg_temp.h('pcm-' || decoded) END,
        CASE WHEN rejected IS NULL THEN rate END, CASE WHEN rejected IS NULL THEN bits END,
        CASE WHEN rejected IS NULL THEN channels END, CASE WHEN rejected IS NULL THEN mask END,
        CASE WHEN rejected IS NULL THEN samples END,
        CASE WHEN rejected IS NULL THEN 'chromaprint/1' END,
        CASE WHEN rejected IS NULL THEN pg_temp.h('fp-' || fingerprint) END)
$$;

-- One image the import carries, named by a label, and its release link.
CREATE FUNCTION pg_temp.picture(n INTEGER, principal TEXT, kind INTEGER, label TEXT, bytes BIGINT)
RETURNS VOID LANGUAGE sql AS $$
    SELECT public.flac_import_record_picture(principal, pg_temp.u(100 + n), kind::smallint, pg_temp.h(label), bytes)
$$;
CREATE FUNCTION pg_temp.cover(n INTEGER, principal TEXT, kind INTEGER) RETURNS UUID LANGUAGE sql AS $$
    SELECT public.flac_import_link_artwork(principal, pg_temp.u(100 + n), kind::smallint, 'infinity')
$$;

-- C's flow: publish; when no object holds the audio yet, store this import's
-- own upload (unless a test stored it already) and publish again.
CREATE FUNCTION pg_temp.import(n INTEGER, principal TEXT, lib UUID, track UUID) RETURNS UUID LANGUAGE plpgsql AS $$
DECLARE
    obj UUID := public.flac_import_publish(principal, pg_temp.u(100 + n), track, 'infinity');
BEGIN
    IF obj IS NULL THEN
        IF NOT EXISTS (SELECT FROM public.storage_object_intents WHERE object_id = pg_temp.u(1000 + n)) THEN
            PERFORM pg_temp.stored(n, lib, principal, 'flac-job-' || n, pg_temp.h('stored-' || n), 40000 + n);
        END IF;
        obj := public.flac_import_publish(principal, pg_temp.u(100 + n), track, 'infinity');
    END IF;
    RETURN obj;
END $$;
CREATE FUNCTION pg_temp.publish_as(n INTEGER, principal TEXT, track UUID) RETURNS UUID LANGUAGE sql AS $$
    SELECT public.flac_import_publish(principal, pg_temp.u(100 + n), track, 'infinity')
$$;

CREATE FUNCTION pg_temp.playable(lib UUID, track UUID) RETURNS BOOLEAN LANGUAGE sql AS $$
    SELECT EXISTS (
        SELECT FROM public.storage_validated_digest_references r
        JOIN public.storage_validated_digest_winners w USING (object_id)
        WHERE (r.environment_id, r.library_id, r.reference_id) = (pg_temp.u(1), lib, track)
          AND NOT w.quarantined AND w.deleting_at IS NULL AND w.delete_until <= clock_timestamp())
$$;

CREATE FUNCTION pg_temp.retire(n INTEGER, lib UUID, sha BYTEA, bytes BIGINT) RETURNS BOOLEAN LANGUAGE sql AS $$
    UPDATE public.storage_validated_digest_winners SET retain_until = '-infinity' WHERE object_id = pg_temp.u(1000 + n);
    SELECT public.admit_storage_digest_delete(pg_temp.u(1), lib, sha, bytes, pg_temp.u(1000 + n),
                                              pg_temp.u(2000 + n), pg_temp.u(3));
$$;

-- The constraint that refuses deleting this user, or NULL. Nothing is deleted.
CREATE FUNCTION pg_temp.erasure_blocker(principal TEXT) RETURNS TEXT LANGUAGE plpgsql AS $$
DECLARE
    blocker TEXT;
BEGIN
    DELETE FROM public.users WHERE id = principal;
    RAISE EXCEPTION USING ERRCODE = 'P0099';
EXCEPTION
    WHEN SQLSTATE 'P0099' THEN RETURN NULL;
    WHEN foreign_key_violation OR restrict_violation THEN
        GET STACKED DIAGNOSTICS blocker = CONSTRAINT_NAME;
        RETURN blocker;
END $$;

CREATE FUNCTION pg_temp.seed_scopes() RETURNS VOID LANGUAGE sql AS $$
    INSERT INTO public.users (id, email, created_at, role, deleting_at) VALUES
        ('flac-owner', 'flac-owner@example.test', 1, 'admin', NULL),
        ('flac-admin-2', 'flac-admin-2@example.test', 1, 'admin', NULL),
        ('flac-member', 'flac-member@example.test', 1, 'member', NULL),
        ('flac-member-2', 'flac-member-2@example.test', 1, 'member', NULL),
        ('flac-leaving', 'flac-leaving@example.test', 1, 'admin', clock_timestamp());
    INSERT INTO public.storage_environments VALUES (pg_temp.u(1));
    INSERT INTO public.storage_library_namespaces VALUES
        (pg_temp.u(11), pg_temp.u(1), NULL), (pg_temp.u(12), pg_temp.u(1), 'flac-member'),
        (pg_temp.u(13), pg_temp.u(1), 'flac-member-2');
$$;
