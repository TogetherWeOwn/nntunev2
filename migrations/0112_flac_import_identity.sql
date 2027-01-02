SET search_path = public, pg_catalog;

-- New FLAC imports only. A stored object is shared only when a verified import
-- holds exactly the same decoded samples and format in the same storage scope.
-- Tags, declared hashes and fingerprints are evidence, never identity. Legacy
-- objects have no decoded identity, so they are never chosen, bound or unlinked.
-- An object is shared for as long as storage keeps it live, not only within
-- its upload's retention window; the references it gains keep it.
-- Import evidence is the importer's and goes with their account or library;
-- the stored media it published stays, with its import provenance nulled, and
-- so does what each new import's upload was for.
--
-- Rollback: a build that does not call these functions ignores the tables;
-- drop them in a later forward migration.

CREATE TABLE IF NOT EXISTS public.flac_imports (
    import_id UUID PRIMARY KEY CHECK (public.storage_is_uuid_v4(import_id)),
    environment_id UUID NOT NULL,
    library_id UUID NOT NULL,
    principal_id TEXT NOT NULL REFERENCES public.users (id) ON DELETE CASCADE,
    job_id TEXT NOT NULL CHECK (octet_length(job_id) BETWEEN 1 AND 128),
    -- The edition position the importer selected.
    release_id UUID NOT NULL,
    medium_no INTEGER NOT NULL CHECK (medium_no >= 1),
    track_no INTEGER NOT NULL CHECK (track_no >= 1),
    recording_id UUID,
    -- Captured from the received file before storage.
    received_sha256 BYTEA NOT NULL CHECK (octet_length(received_sha256) = 32),
    received_bytes BIGINT NOT NULL CHECK (received_bytes > 0),
    source JSONB NOT NULL CHECK (jsonb_typeof(source) = 'object'),
    metadata JSONB NOT NULL CHECK (jsonb_typeof(metadata) = 'object'),
    declared_md5 BYTEA CHECK (octet_length(declared_md5) = 16),
    -- A rejected import has only a reason; a verified one has everything else.
    rejected_reason TEXT CHECK (octet_length(rejected_reason) BETWEEN 1 AND 256),
    stored_sha256 BYTEA CHECK (octet_length(stored_sha256) = 32),
    stored_bytes BIGINT CHECK (stored_bytes BETWEEN 1 AND 8589934592),
    decoded_sha256 BYTEA CHECK (octet_length(decoded_sha256) = 32),
    sample_rate INTEGER CHECK (sample_rate BETWEEN 1 AND 1048575),
    bits_per_sample SMALLINT CHECK (bits_per_sample BETWEEN 4 AND 32),
    channel_count SMALLINT CHECK (channel_count BETWEEN 1 AND 8),
    -- WAVEFORMATEXTENSIBLE_CHANNEL_MASK, or -1 when the file has none.
    channel_mask INTEGER CHECK (channel_mask BETWEEN -1 AND 262143),
    sample_count BIGINT CHECK (sample_count BETWEEN 1 AND 68719476735),
    fingerprint_version TEXT CHECK (fingerprint_version ~ '^[a-z0-9-]{1,32}/[0-9]{1,9}$'),
    fingerprint BYTEA CHECK (octet_length(fingerprint) BETWEEN 1 AND 65536),
    captured_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    CHECK (num_nulls(stored_sha256, stored_bytes, decoded_sha256, sample_rate, bits_per_sample,
                     channel_count, channel_mask, sample_count, fingerprint_version, fingerprint)
           = CASE WHEN rejected_reason IS NULL THEN 0 ELSE 10 END),
    FOREIGN KEY (library_id, environment_id)
        REFERENCES public.storage_library_namespaces (id, environment_id) ON DELETE CASCADE,
    UNIQUE (import_id, environment_id, library_id, stored_bytes, stored_sha256, decoded_sha256,
            sample_rate, bits_per_sample, channel_count, channel_mask, sample_count)
);
CREATE INDEX IF NOT EXISTS flac_import_stored ON public.flac_imports (environment_id, library_id, stored_sha256)
    WHERE stored_sha256 IS NOT NULL;

-- What an object was uploaded for, written once when its upload session
-- completes: a verified import's stored FLAC, with the audio that import
-- verified, or a picture an import recorded, with no audio. It names no one,
-- so it outlives the uploader and lets a later import of the same bytes use
-- the object instead of being blocked by it. An object is one or the other.
CREATE TABLE IF NOT EXISTS public.flac_import_uploads (
    object_id UUID PRIMARY KEY,
    environment_id UUID NOT NULL,
    library_id UUID NOT NULL,
    decoded_sha256 BYTEA,
    sample_rate INTEGER,
    bits_per_sample SMALLINT,
    channel_count SMALLINT,
    channel_mask INTEGER,
    sample_count BIGINT,
    CHECK (num_nulls(decoded_sha256, sample_rate, bits_per_sample, channel_count, channel_mask, sample_count)
           IN (0, 6)),
    FOREIGN KEY (object_id, environment_id, library_id)
        REFERENCES public.storage_object_intents (object_id, environment_id, library_id) ON DELETE CASCADE,
    FOREIGN KEY (library_id, environment_id)
        REFERENCES public.storage_library_namespaces (id, environment_id) ON DELETE CASCADE
);

-- The images an import carries, by picture type, captured before storage.
-- Only an object holding exactly these bytes can become that picture.
CREATE TABLE IF NOT EXISTS public.flac_import_pictures (
    import_id UUID NOT NULL REFERENCES public.flac_imports (import_id) ON DELETE CASCADE,
    picture_type SMALLINT NOT NULL CHECK (picture_type BETWEEN 0 AND 20),
    image_sha256 BYTEA NOT NULL CHECK (octet_length(image_sha256) = 32),
    image_bytes BIGINT NOT NULL CHECK (image_bytes BETWEEN 1 AND 8589934592),
    captured_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (import_id, picture_type)
);
CREATE INDEX IF NOT EXISTS flac_import_picture_image ON public.flac_import_pictures (image_sha256);

-- The composite keys make a binding's identity equal to its import's and its
-- stored bytes equal to the object's claimed plaintext. Erasing the import
-- keeps the binding and nulls only its provenance.
CREATE TABLE IF NOT EXISTS public.flac_decoded_objects (
    object_id UUID PRIMARY KEY REFERENCES public.storage_validated_digest_winners (object_id),
    import_id UUID UNIQUE,
    environment_id UUID NOT NULL,
    library_id UUID NOT NULL,
    stored_bytes BIGINT NOT NULL,
    stored_sha256 BYTEA NOT NULL,
    decoded_sha256 BYTEA NOT NULL,
    sample_rate INTEGER NOT NULL,
    bits_per_sample SMALLINT NOT NULL,
    channel_count SMALLINT NOT NULL,
    channel_mask INTEGER NOT NULL,
    sample_count BIGINT NOT NULL,
    retired_at TIMESTAMPTZ,
    FOREIGN KEY (import_id, environment_id, library_id, stored_bytes, stored_sha256, decoded_sha256,
                 sample_rate, bits_per_sample, channel_count, channel_mask, sample_count)
        REFERENCES public.flac_imports (import_id, environment_id, library_id, stored_bytes, stored_sha256,
                                        decoded_sha256, sample_rate, bits_per_sample, channel_count,
                                        channel_mask, sample_count)
        ON DELETE SET NULL (import_id),
    FOREIGN KEY (object_id, environment_id, library_id, stored_bytes, stored_sha256)
        REFERENCES public.storage_plaintext_digest_claim_intents
            (object_id, environment_id, library_id, plaintext_bytes, plaintext_sha256)
);
CREATE UNIQUE INDEX IF NOT EXISTS flac_decoded_object_identity ON public.flac_decoded_objects
    (environment_id, library_id, decoded_sha256, sample_rate, bits_per_sample, channel_count,
     channel_mask, sample_count)
    WHERE retired_at IS NULL;

-- A track position served by a new import. The storage reference keeps the
-- object alive; deleting it, here or by an existing cleanup, removes the link.
CREATE TABLE IF NOT EXISTS public.flac_import_tracks (
    environment_id UUID NOT NULL,
    library_id UUID NOT NULL,
    track_id UUID NOT NULL REFERENCES public.tracks (id),
    PRIMARY KEY (environment_id, library_id, track_id),
    FOREIGN KEY (environment_id, library_id, track_id)
        REFERENCES public.storage_validated_digest_references (environment_id, library_id, reference_id)
        ON DELETE CASCADE
);

-- Release artwork, linked independently of audio. Identical image bytes are one
-- stored object; each link's storage reference keeps it alive.
CREATE TABLE IF NOT EXISTS public.flac_release_artwork (
    environment_id UUID NOT NULL,
    library_id UUID NOT NULL,
    release_id UUID NOT NULL,
    picture_type SMALLINT NOT NULL CHECK (picture_type BETWEEN 0 AND 20),
    reference_id UUID NOT NULL,
    PRIMARY KEY (environment_id, library_id, release_id, picture_type),
    UNIQUE (environment_id, library_id, reference_id),
    FOREIGN KEY (environment_id, library_id, reference_id)
        REFERENCES public.storage_validated_digest_references (environment_id, library_id, reference_id)
        ON DELETE CASCADE
);

CREATE OR REPLACE FUNCTION public.flac_import_rows_immutable() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    RAISE EXCEPTION '% rows cannot be changed this way', TG_TABLE_NAME USING ERRCODE = '23514';
END $$;

-- A binding can only be retired, or lose its provenance when its import is erased.
CREATE OR REPLACE FUNCTION public.flac_decoded_object_retire_only() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    IF (OLD.retired_at IS NOT NULL AND NEW.retired_at IS DISTINCT FROM OLD.retired_at)
       OR (NEW.import_id IS NOT NULL AND NEW.import_id IS DISTINCT FROM OLD.import_id)
       OR to_jsonb(NEW) - 'retired_at' - 'import_id' IS DISTINCT FROM to_jsonb(OLD) - 'retired_at' - 'import_id' THEN
        RAISE EXCEPTION 'a decoded object binding can only be retired' USING ERRCODE = '23514';
    END IF;
    RETURN NEW;
END $$;

CREATE OR REPLACE TRIGGER flac_imports_immutable BEFORE UPDATE OR TRUNCATE ON public.flac_imports
    FOR EACH STATEMENT EXECUTE FUNCTION public.flac_import_rows_immutable();
CREATE OR REPLACE TRIGGER flac_import_pictures_immutable BEFORE UPDATE ON public.flac_import_pictures
    FOR EACH STATEMENT EXECUTE FUNCTION public.flac_import_rows_immutable();
CREATE OR REPLACE TRIGGER flac_decoded_objects_kept BEFORE DELETE OR TRUNCATE ON public.flac_decoded_objects
    FOR EACH STATEMENT EXECUTE FUNCTION public.flac_import_rows_immutable();
CREATE OR REPLACE TRIGGER flac_decoded_objects_retire_only BEFORE UPDATE ON public.flac_decoded_objects
    FOR EACH ROW EXECUTE FUNCTION public.flac_decoded_object_retire_only();
CREATE OR REPLACE TRIGGER flac_import_tracks_immutable BEFORE UPDATE ON public.flac_import_tracks
    FOR EACH STATEMENT EXECUTE FUNCTION public.flac_import_rows_immutable();
CREATE OR REPLACE TRIGGER flac_release_artwork_immutable BEFORE UPDATE ON public.flac_release_artwork
    FOR EACH STATEMENT EXECUTE FUNCTION public.flac_import_rows_immutable();

-- Runs in the transaction that completes an upload session. The session's
-- object is a new import's stored FLAC when a verified import with the
-- session's job was recorded before completion and the object claims exactly
-- the stored bytes that import recorded. Otherwise it is a picture when an
-- import in its library recorded exactly its bytes as one before completion.
CREATE OR REPLACE FUNCTION public.flac_import_upload_completed() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    INSERT INTO public.flac_import_uploads (object_id, environment_id, library_id, decoded_sha256, sample_rate,
        bits_per_sample, channel_count, channel_mask, sample_count)
    SELECT c.object_id, c.environment_id, c.library_id, f.decoded_sha256, f.sample_rate, f.bits_per_sample,
           f.channel_count, f.channel_mask, f.sample_count
    FROM public.storage_digest_map_intents m
    JOIN public.storage_plaintext_digest_claim_intents c ON c.object_id = m.object_id
    JOIN public.flac_imports f
      ON (f.environment_id, f.library_id, f.stored_sha256, f.stored_bytes)
       = (c.environment_id, c.library_id, c.plaintext_sha256, c.plaintext_bytes)
    WHERE m.map_id = NEW.completed_map_id
      AND (f.library_id, f.principal_id, f.job_id) = (NEW.library_id, NEW.principal_id, NEW.idempotency_key)
    ORDER BY f.captured_at
    LIMIT 1
    ON CONFLICT (object_id) DO NOTHING;
    INSERT INTO public.flac_import_uploads (object_id, environment_id, library_id)
    SELECT c.object_id, c.environment_id, c.library_id
    FROM public.storage_digest_map_intents m
    JOIN public.storage_plaintext_digest_claim_intents c ON c.object_id = m.object_id
    WHERE m.map_id = NEW.completed_map_id
      AND EXISTS (SELECT FROM public.flac_import_pictures p
                  JOIN public.flac_imports f USING (import_id)
                  WHERE (f.environment_id, f.library_id, p.image_sha256, p.image_bytes)
                      = (c.environment_id, c.library_id, c.plaintext_sha256, c.plaintext_bytes))
    ON CONFLICT (object_id) DO NOTHING;
    RETURN NULL;
END $$;
CREATE OR REPLACE TRIGGER flac_import_upload_completed
    AFTER INSERT OR UPDATE OF terminal_reason ON public.ingest_session_reservations
    FOR EACH ROW WHEN (NEW.terminal_reason = 'completed')
    EXECUTE FUNCTION public.flac_import_upload_completed();

-- The owner of a private library, or an admin for the shared one. The share
-- lock makes account deletion wait for the caller's transaction.
CREATE OR REPLACE FUNCTION public.flac_import_authorize(p_principal TEXT, p_environment UUID, p_library UUID)
RETURNS VOID LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    PERFORM FROM public.users u
    JOIN public.storage_library_namespaces n ON (n.id, n.environment_id) = (p_library, p_environment)
    WHERE u.id = p_principal AND u.deleting_at IS NULL
      AND (n.owner_id = u.id OR (n.owner_id IS NULL AND u.role = 'admin'))
    FOR SHARE OF u;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'principal may not import into this library' USING ERRCODE = '42501';
    END IF;
END $$;

-- The caller's own verified import, after authorizing its scope.
CREATE OR REPLACE FUNCTION public.flac_import_verified(p_principal TEXT, p_import UUID)
RETURNS public.flac_imports LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    imp public.flac_imports;
BEGIN
    SELECT * INTO imp FROM public.flac_imports WHERE import_id = p_import AND principal_id = p_principal;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'no such import for this principal' USING ERRCODE = '42501';
    END IF;
    PERFORM public.flac_import_authorize(p_principal, imp.environment_id, imp.library_id);
    IF imp.rejected_reason IS NOT NULL THEN
        RAISE EXCEPTION 'import was rejected: %', imp.rejected_reason USING ERRCODE = '23514';
    END IF;
    RETURN imp;
END $$;

-- Records evidence and verdict before storage. Returns true for a verified
-- import. Replaying identical arguments is a no-op; different ones raise 23505.
CREATE OR REPLACE FUNCTION public.flac_import_record(
    p_principal TEXT, p_environment UUID, p_library UUID, p_import UUID, p_job TEXT,
    p_release UUID, p_medium INTEGER, p_track INTEGER, p_recording UUID,
    p_received_sha256 BYTEA, p_received_bytes BIGINT, p_source JSONB, p_metadata JSONB, p_declared_md5 BYTEA,
    p_rejected_reason TEXT, p_stored_sha256 BYTEA, p_stored_bytes BIGINT, p_decoded_sha256 BYTEA,
    p_sample_rate INTEGER, p_bits_per_sample SMALLINT, p_channel_count SMALLINT, p_channel_mask INTEGER,
    p_sample_count BIGINT, p_fingerprint_version TEXT, p_fingerprint BYTEA
) RETURNS BOOLEAN LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    recorded public.flac_imports;
BEGIN
    PERFORM public.flac_import_authorize(p_principal, p_environment, p_library);
    INSERT INTO public.flac_imports (
        import_id, environment_id, library_id, principal_id, job_id, release_id, medium_no, track_no,
        recording_id, received_sha256, received_bytes, source, metadata, declared_md5, rejected_reason,
        stored_sha256, stored_bytes, decoded_sha256, sample_rate, bits_per_sample, channel_count,
        channel_mask, sample_count, fingerprint_version, fingerprint
    ) VALUES (
        p_import, p_environment, p_library, p_principal, p_job, p_release, p_medium, p_track,
        p_recording, p_received_sha256, p_received_bytes, p_source, p_metadata, p_declared_md5, p_rejected_reason,
        p_stored_sha256, p_stored_bytes, p_decoded_sha256, p_sample_rate, p_bits_per_sample, p_channel_count,
        p_channel_mask, p_sample_count, p_fingerprint_version, p_fingerprint
    ) ON CONFLICT (import_id) DO NOTHING;
    SELECT * INTO STRICT recorded FROM public.flac_imports WHERE import_id = p_import;
    IF (recorded.environment_id, recorded.library_id, recorded.principal_id, recorded.job_id,
        recorded.release_id, recorded.medium_no, recorded.track_no, recorded.recording_id,
        recorded.received_sha256, recorded.received_bytes, recorded.source, recorded.metadata,
        recorded.declared_md5, recorded.rejected_reason, recorded.stored_sha256, recorded.stored_bytes,
        recorded.decoded_sha256, recorded.sample_rate, recorded.bits_per_sample, recorded.channel_count,
        recorded.channel_mask, recorded.sample_count, recorded.fingerprint_version, recorded.fingerprint)
       IS DISTINCT FROM
       (p_environment, p_library, p_principal, p_job, p_release, p_medium, p_track, p_recording,
        p_received_sha256, p_received_bytes, p_source, p_metadata, p_declared_md5, p_rejected_reason,
        p_stored_sha256, p_stored_bytes, p_decoded_sha256, p_sample_rate, p_bits_per_sample, p_channel_count,
        p_channel_mask, p_sample_count, p_fingerprint_version, p_fingerprint) THEN
        RAISE EXCEPTION 'import % was recorded with different evidence', p_import USING ERRCODE = '23505';
    END IF;
    RETURN recorded.rejected_reason IS NULL;
END $$;

-- Whether the track is the position this import selected: the same release,
-- medium and track, the same recording or both unknown, and a duration that is
-- unknown or matches the decoded samples. Publication and artwork both use it.
CREATE OR REPLACE FUNCTION public.flac_import_selects(imp public.flac_imports, t public.tracks)
RETURNS BOOLEAN LANGUAGE sql IMMUTABLE SET search_path = pg_catalog, pg_temp AS $$
    SELECT (t.release_id, t.medium_no, t.track_no) = (imp.release_id, imp.medium_no, imp.track_no)
       AND t.mbid IS NOT DISTINCT FROM imp.recording_id
       AND (t.duration_ms IS NULL
            OR t.duration_ms = (imp.sample_count * 1000 + imp.sample_rate - 1) / imp.sample_rate)
$$;

-- Publishes the track at this import's selected position with the import's
-- verified audio, in one call. The object is the live one already bound to
-- this exact audio in the import's scope; otherwise the live object holding
-- exactly the import's stored FLAC, uploaded by a new import whose evidence
-- agrees with this one. Returns the object id, or NULL when no object holds
-- the audio yet: upload the stored FLAC under this import's job and call again.
-- Raises 40001 when another call bound this audio or published this track
-- concurrently, or the object is held for deletion: roll back and retry.
CREATE OR REPLACE FUNCTION public.flac_import_publish(
    p_principal TEXT, p_import UUID, p_track UUID, p_authorized_until TIMESTAMPTZ
) RETURNS UUID LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    imp public.flac_imports := public.flac_import_verified(p_principal, p_import);
    chosen UUID;
    winner public.storage_validated_digest_winners;
    bound public.flac_decoded_objects;
    playing UUID;
    attached BOOLEAN;
BEGIN
    IF p_authorized_until IS NULL OR p_authorized_until <= clock_timestamp() THEN
        RAISE EXCEPTION 'publication authorization expired' USING ERRCODE = '23514';
    END IF;
    -- Storage locks winners only at READ COMMITTED; elsewhere a retry never succeeds.
    IF current_setting('transaction_isolation') <> 'read committed' THEN
        RAISE EXCEPTION 'publication runs at READ COMMITTED' USING ERRCODE = '23514';
    END IF;
    PERFORM FROM public.tracks t WHERE t.id = p_track AND public.flac_import_selects(imp, t);
    IF NOT FOUND THEN
        RAISE EXCEPTION 'track is not this import''s selected position' USING ERRCODE = '23514';
    END IF;
    SELECT d.object_id INTO chosen FROM public.flac_decoded_objects d
    WHERE (d.environment_id, d.library_id, d.decoded_sha256, d.sample_rate, d.bits_per_sample,
           d.channel_count, d.channel_mask, d.sample_count)
        = (imp.environment_id, imp.library_id, imp.decoded_sha256, imp.sample_rate,
           imp.bits_per_sample, imp.channel_count, imp.channel_mask, imp.sample_count)
      AND d.retired_at IS NULL;
    IF FOUND THEN
        SELECT * INTO winner FROM public.storage_validated_digest_winners WHERE object_id = chosen FOR UPDATE;
        IF winner.quarantined OR winner.deleting_at IS NOT NULL THEN
            -- Both are permanent, so a fresh object may hold this audio.
            UPDATE public.flac_decoded_objects SET retired_at = clock_timestamp()
            WHERE object_id = chosen AND retired_at IS NULL;
            chosen := NULL;
        END IF;
    END IF;
    IF chosen IS NULL THEN
        SELECT * INTO winner FROM public.storage_validated_digest_winners
        WHERE (environment_id, library_id, plaintext_sha256, plaintext_bytes)
            = (imp.environment_id, imp.library_id, imp.stored_sha256, imp.stored_bytes)
          AND deleting_at IS NULL
        FOR UPDATE;
        IF NOT FOUND THEN
            RETURN NULL;
        END IF;
        chosen := winner.object_id;
    END IF;
    -- A fresh statement after the winner lock sees a binding committed meanwhile.
    SELECT * INTO bound FROM public.flac_decoded_objects WHERE object_id = chosen FOR UPDATE;
    IF winner.quarantined THEN
        RAISE EXCEPTION 'the stored FLAC is quarantined' USING ERRCODE = '23514';
    ELSIF FOUND THEN
        -- Only quarantine or deletion retires a binding: the first is refused
        -- above and a deleting object is never chosen, so this one is live.
        IF (bound.decoded_sha256, bound.sample_rate, bound.bits_per_sample, bound.channel_count,
            bound.channel_mask, bound.sample_count)
           IS DISTINCT FROM (imp.decoded_sha256, imp.sample_rate, imp.bits_per_sample,
                             imp.channel_count, imp.channel_mask, imp.sample_count) THEN
            RAISE EXCEPTION 'object holds other audio' USING ERRCODE = '23514';
        END IF;
    ELSIF NOT EXISTS (
            -- Uploaded as a new import's stored FLAC whose audio agrees with
            -- this import's. It holds exactly this import's stored bytes, so
            -- the upload proves only where the object came from.
            SELECT FROM public.flac_import_uploads u
            WHERE u.object_id = chosen
              AND (u.decoded_sha256, u.sample_rate, u.bits_per_sample, u.channel_count, u.channel_mask,
                   u.sample_count)
                = (imp.decoded_sha256, imp.sample_rate, imp.bits_per_sample, imp.channel_count,
                   imp.channel_mask, imp.sample_count)) THEN
        -- So a legacy object or an uploaded picture never becomes audio.
        RAISE EXCEPTION 'object is not a new import''s stored FLAC' USING ERRCODE = '23514';
    ELSE
        INSERT INTO public.flac_decoded_objects (
            object_id, import_id, environment_id, library_id, stored_bytes, stored_sha256, decoded_sha256,
            sample_rate, bits_per_sample, channel_count, channel_mask, sample_count
        ) VALUES (
            chosen, imp.import_id, imp.environment_id, imp.library_id, imp.stored_bytes,
            imp.stored_sha256, imp.decoded_sha256, imp.sample_rate, imp.bits_per_sample,
            imp.channel_count, imp.channel_mask, imp.sample_count
        ) ON CONFLICT DO NOTHING;
        IF NOT FOUND THEN
            IF EXISTS (SELECT FROM public.flac_decoded_objects WHERE import_id = imp.import_id) THEN
                RAISE EXCEPTION 'import is already stored as another object' USING ERRCODE = '23514';
            END IF;
            RAISE EXCEPTION 'another object now holds this audio' USING ERRCODE = '40001';
        END IF;
    END IF;
    SELECT r.object_id INTO playing FROM public.storage_validated_digest_references r
    WHERE (r.environment_id, r.library_id, r.reference_id) = (imp.environment_id, imp.library_id, p_track);
    IF playing IS NULL THEN
        SELECT public.attach_storage_digest_reference(
                   winner.environment_id, winner.library_id, winner.plaintext_sha256, winner.plaintext_bytes,
                   chosen, i.generation_id, winner.root_version_id, p_track, p_authorized_until)
          INTO attached
          FROM public.storage_object_intents i WHERE i.object_id = chosen;
        IF attached IS NOT TRUE THEN
            RAISE EXCEPTION 'the object is held for deletion or the track was published concurrently'
                USING ERRCODE = '40001';
        END IF;
    ELSIF playing <> chosen THEN
        RAISE EXCEPTION 'track already plays another object' USING ERRCODE = '23514';
    END IF;
    INSERT INTO public.flac_import_tracks VALUES (imp.environment_id, imp.library_id, p_track)
    ON CONFLICT DO NOTHING;
    RETURN chosen;
END $$;

-- Records one image the import carries, before that image is stored. Replaying
-- the same image is a no-op; another image for the same picture raises 23505.
CREATE OR REPLACE FUNCTION public.flac_import_record_picture(
    p_principal TEXT, p_import UUID, p_picture_type SMALLINT, p_image_sha256 BYTEA, p_image_bytes BIGINT
) RETURNS VOID LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    imp public.flac_imports := public.flac_import_verified(p_principal, p_import);
    recorded public.flac_import_pictures;
BEGIN
    INSERT INTO public.flac_import_pictures (import_id, picture_type, image_sha256, image_bytes)
    VALUES (imp.import_id, p_picture_type, p_image_sha256, p_image_bytes)
    ON CONFLICT (import_id, picture_type) DO NOTHING;
    SELECT * INTO STRICT recorded FROM public.flac_import_pictures
    WHERE (import_id, picture_type) = (imp.import_id, p_picture_type);
    IF (recorded.image_sha256, recorded.image_bytes) IS DISTINCT FROM (p_image_sha256, p_image_bytes) THEN
        RAISE EXCEPTION 'import % recorded another image for this picture', p_import USING ERRCODE = '23505';
    END IF;
END $$;

-- Links the release's picture to the one live object holding exactly the bytes
-- this import recorded for it, once the import's own audio plays at the track
-- its publication would accept, so a refused import never sets a release's
-- artwork. That object must have been uploaded as a picture, so legacy objects
-- and imported audio never become artwork.
-- Returns the link's reference id, or NULL when the release already shows
-- another image for this picture, which stays. Raises 40001 when another link
-- won concurrently.
CREATE OR REPLACE FUNCTION public.flac_import_link_artwork(
    p_principal TEXT, p_import UUID, p_picture_type SMALLINT, p_authorized_until TIMESTAMPTZ
) RETURNS UUID LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    imp public.flac_imports := public.flac_import_verified(p_principal, p_import);
    pic public.flac_import_pictures;
    image public.storage_validated_digest_winners;
    linked_reference UUID;
    linked_image BOOLEAN;
    attached BOOLEAN;
    new_reference UUID := gen_random_uuid();
BEGIN
    PERFORM FROM public.tracks t
    JOIN public.flac_import_tracks l ON (l.environment_id, l.library_id, l.track_id) = (imp.environment_id, imp.library_id, t.id)
    JOIN public.storage_validated_digest_references r
      ON (r.environment_id, r.library_id, r.reference_id) = (l.environment_id, l.library_id, l.track_id)
    JOIN public.flac_decoded_objects d ON d.object_id = r.object_id
    WHERE t.release_id = imp.release_id AND public.flac_import_selects(imp, t)
      AND d.retired_at IS NULL
      AND (d.decoded_sha256, d.sample_rate, d.bits_per_sample, d.channel_count, d.channel_mask, d.sample_count)
        = (imp.decoded_sha256, imp.sample_rate, imp.bits_per_sample, imp.channel_count, imp.channel_mask,
           imp.sample_count);
    IF NOT FOUND THEN
        RAISE EXCEPTION 'the import''s audio does not play at its position' USING ERRCODE = '23514';
    END IF;
    SELECT * INTO pic FROM public.flac_import_pictures
    WHERE (import_id, picture_type) = (imp.import_id, p_picture_type);
    IF NOT FOUND THEN
        RAISE EXCEPTION 'import recorded no image for this picture' USING ERRCODE = '23514';
    END IF;
    SELECT a.reference_id, (w.plaintext_sha256, w.plaintext_bytes) = (pic.image_sha256, pic.image_bytes)
      INTO linked_reference, linked_image
      FROM public.flac_release_artwork a
      JOIN public.storage_validated_digest_references r USING (environment_id, library_id, reference_id)
      JOIN public.storage_validated_digest_winners w ON w.object_id = r.object_id
     WHERE (a.environment_id, a.library_id, a.release_id, a.picture_type)
         = (imp.environment_id, imp.library_id, imp.release_id, p_picture_type);
    IF FOUND THEN
        RETURN CASE WHEN linked_image THEN linked_reference END;
    END IF;
    SELECT * INTO image FROM public.storage_validated_digest_winners
    WHERE (environment_id, library_id, plaintext_sha256, plaintext_bytes)
        = (imp.environment_id, imp.library_id, pic.image_sha256, pic.image_bytes)
      AND deleting_at IS NULL
    FOR UPDATE;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'the recorded image is not stored in this library' USING ERRCODE = '23514';
    END IF;
    IF NOT EXISTS (SELECT FROM public.flac_import_uploads u
                   WHERE u.object_id = image.object_id AND u.decoded_sha256 IS NULL) THEN
        RAISE EXCEPTION 'object was not uploaded as a picture' USING ERRCODE = '23514';
    END IF;
    SELECT public.attach_storage_digest_reference(
               image.environment_id, image.library_id, image.plaintext_sha256, image.plaintext_bytes,
               image.object_id, i.generation_id, image.root_version_id, new_reference, p_authorized_until)
      INTO attached
      FROM public.storage_object_intents i WHERE i.object_id = image.object_id;
    IF attached IS NOT TRUE THEN
        RAISE EXCEPTION 'artwork is not a live object in this library' USING ERRCODE = '23514';
    END IF;
    INSERT INTO public.flac_release_artwork
    VALUES (imp.environment_id, imp.library_id, imp.release_id, p_picture_type, new_reference);
    RETURN new_reference;
EXCEPTION WHEN unique_violation THEN
    RAISE EXCEPTION 'release artwork was linked concurrently' USING ERRCODE = '40001';
END $$;

-- Removes one new-import track or artwork link and its storage reference.
-- Removal is the library's: its private owner, or any admin for the shared
-- catalogue. Other references keep a shared object alive. Legacy references
-- return false.
CREATE OR REPLACE FUNCTION public.flac_import_unlink(p_principal TEXT, p_environment UUID, p_library UUID, p_reference UUID)
RETURNS BOOLEAN LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    stored UUID;
BEGIN
    PERFORM public.flac_import_authorize(p_principal, p_environment, p_library);
    SELECT r.object_id INTO stored FROM public.storage_validated_digest_references r
    WHERE (r.environment_id, r.library_id, r.reference_id) = (p_environment, p_library, p_reference);
    PERFORM FROM public.storage_validated_digest_winners WHERE object_id = stored FOR UPDATE;
    DELETE FROM public.flac_import_tracks
    WHERE (environment_id, library_id, track_id) = (p_environment, p_library, p_reference);
    IF NOT FOUND THEN
        DELETE FROM public.flac_release_artwork
        WHERE (environment_id, library_id, reference_id) = (p_environment, p_library, p_reference);
        IF NOT FOUND THEN
            RETURN FALSE;
        END IF;
    END IF;
    DELETE FROM public.storage_validated_digest_references
    WHERE (environment_id, library_id, reference_id) = (p_environment, p_library, p_reference);
    RETURN TRUE;
END $$;

REVOKE ALL ON public.flac_imports, public.flac_import_pictures, public.flac_import_uploads,
    public.flac_decoded_objects, public.flac_import_tracks, public.flac_release_artwork FROM PUBLIC;
REVOKE ALL ON FUNCTION public.flac_import_rows_immutable(), public.flac_decoded_object_retire_only(),
    public.flac_import_upload_completed(), public.flac_import_selects(public.flac_imports, public.tracks),
    public.flac_import_authorize(TEXT, UUID, UUID), public.flac_import_verified(TEXT, UUID),
    public.flac_import_record(TEXT, UUID, UUID, UUID, TEXT, UUID, INTEGER, INTEGER, UUID, BYTEA, BIGINT,
        JSONB, JSONB, BYTEA, TEXT, BYTEA, BIGINT, BYTEA, INTEGER, SMALLINT, SMALLINT, INTEGER, BIGINT, TEXT, BYTEA),
    public.flac_import_publish(TEXT, UUID, UUID, TIMESTAMPTZ),
    public.flac_import_record_picture(TEXT, UUID, SMALLINT, BYTEA, BIGINT),
    public.flac_import_link_artwork(TEXT, UUID, SMALLINT, TIMESTAMPTZ),
    public.flac_import_unlink(TEXT, UUID, UUID, UUID) FROM PUBLIC;

-- The API runtime calls the five entry points, which run as the migration
-- owner and check the principal themselves, so it needs no privilege on the
-- tables they read or write. It may read the new tables. The role exists only
-- in production, so other databases are unchanged.
DO $grant$
BEGIN
    IF current_database() <> 'nntunev2_production' THEN
        RETURN;
    END IF;
    GRANT SELECT ON public.flac_imports, public.flac_import_pictures, public.flac_import_uploads,
        public.flac_decoded_objects, public.flac_import_tracks, public.flac_release_artwork TO nntune_launch_runtime;
    GRANT EXECUTE ON FUNCTION
        public.flac_import_record(TEXT, UUID, UUID, UUID, TEXT, UUID, INTEGER, INTEGER, UUID, BYTEA, BIGINT,
            JSONB, JSONB, BYTEA, TEXT, BYTEA, BIGINT, BYTEA, INTEGER, SMALLINT, SMALLINT, INTEGER, BIGINT, TEXT, BYTEA),
        public.flac_import_publish(TEXT, UUID, UUID, TIMESTAMPTZ),
        public.flac_import_record_picture(TEXT, UUID, SMALLINT, BYTEA, BIGINT),
        public.flac_import_link_artwork(TEXT, UUID, SMALLINT, TIMESTAMPTZ),
        public.flac_import_unlink(TEXT, UUID, UUID, UUID) TO nntune_launch_runtime;
END
$grant$;
