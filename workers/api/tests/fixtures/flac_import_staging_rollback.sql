-- Rollback reference for the import staging migration, for a disposable or
-- separately approved database. It restores the 0110 bodies of
-- flac_import_publish and flac_import_unlink and changes no row. A staged
-- import keeps its storage reference, so its object stays protected; the
-- restored functions can still publish it at its track but cannot unlink a
-- staged reference, so reapply the migration before unstaging. A staged
-- reference outlives a publication made meanwhile; unstage it after reapplying.
\set ON_ERROR_STOP on
BEGIN;
SET LOCAL search_path = public, pg_catalog;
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
COMMIT;
