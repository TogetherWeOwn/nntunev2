-- New FLAC imports share stored audio only on an exact verified decoded
-- identity in one library, and every edition keeps its own position. Every
-- hash is synthetic; the transaction rolls back.
BEGIN ISOLATION LEVEL READ COMMITTED;

\ir ../fixtures/flac_import_fixture.sql
SELECT pg_temp.seed_scopes();

-- A legacy track and object from before new imports, snapshotted to prove they never change.
SELECT pg_temp.stored(0, pg_temp.u(11), NULL, NULL, pg_temp.h('stored-legacy'), 40100);
SELECT pg_temp.publish(pg_temp.u(11), pg_temp.u(1000), pg_temp.track(pg_temp.u(205), 1, 1));
CREATE TEMP TABLE legacy_snapshot AS
SELECT 'winner' AS kind, to_jsonb(w) AS row FROM public.storage_validated_digest_winners w WHERE object_id = pg_temp.u(1000)
UNION ALL SELECT 'reference', to_jsonb(r) FROM public.storage_validated_digest_references r WHERE object_id = pg_temp.u(1000)
UNION ALL SELECT 'track', to_jsonb(t) FROM public.tracks t WHERE release_id = pg_temp.u(205);

DO $permissions$
BEGIN
    PERFORM pg_temp.refused($$SELECT pg_temp.record(1, 'flac-member', pg_temp.u(11), pg_temp.u(201), 1, 1)$$, '42501');
    PERFORM pg_temp.refused($$SELECT pg_temp.record(1, 'flac-owner', pg_temp.u(12), pg_temp.u(201), 1, 1)$$, '42501');
    PERFORM pg_temp.refused($$SELECT pg_temp.record(1, 'flac-leaving', pg_temp.u(11), pg_temp.u(201), 1, 1)$$, '42501');
    PERFORM pg_temp.refused($$SELECT pg_temp.record(1, 'flac-missing', pg_temp.u(11), pg_temp.u(201), 1, 1)$$, '42501');
    IF EXISTS (SELECT FROM public.flac_imports) THEN
        RAISE EXCEPTION 'a refused principal recorded an import';
    END IF;
END $permissions$;

-- Six received files with different bytes and identical decoded audio become
-- one stored object, linked at the single, album and compilation positions.
DO $six_files$
DECLARE
    single UUID := pg_temp.track(pg_temp.u(201), 1, 1);
    album UUID := pg_temp.track(pg_temp.u(202), 1, 3);
    compilation UUID := pg_temp.track(pg_temp.u(203), 2, 7);
    deluxe UUID := pg_temp.track(pg_temp.u(204), 1, 3);
    first UUID;
BEGIN
    PERFORM pg_temp.record(1, 'flac-owner', pg_temp.u(11), pg_temp.u(201), 1, 1);
    PERFORM pg_temp.record(2, 'flac-owner', pg_temp.u(11), pg_temp.u(202), 1, 3);
    PERFORM pg_temp.record(3, 'flac-owner', pg_temp.u(11), pg_temp.u(203), 2, 7);
    PERFORM pg_temp.record(4, 'flac-owner', pg_temp.u(11), pg_temp.u(201), 1, 1);
    PERFORM pg_temp.record(5, 'flac-owner', pg_temp.u(11), pg_temp.u(204), 1, 3);
    PERFORM pg_temp.record(6, 'flac-owner', pg_temp.u(11), pg_temp.u(202), 1, 3);
    first := pg_temp.import(1, 'flac-owner', pg_temp.u(11), single);
    IF first IS DISTINCT FROM pg_temp.u(1001)
       OR pg_temp.import(2, 'flac-owner', pg_temp.u(11), album) IS DISTINCT FROM first
       OR pg_temp.import(3, 'flac-owner', pg_temp.u(11), compilation) IS DISTINCT FROM first
       OR pg_temp.import(4, 'flac-owner', pg_temp.u(11), single) IS DISTINCT FROM first
       OR pg_temp.import(5, 'flac-owner', pg_temp.u(11), deluxe) IS DISTINCT FROM first
       OR pg_temp.import(6, 'flac-owner', pg_temp.u(11), album) IS DISTINCT FROM first THEN
        RAISE EXCEPTION 'identical decoded audio did not share one object';
    END IF;
    IF (SELECT count(*) FROM public.storage_validated_digest_winners WHERE object_id BETWEEN pg_temp.u(1001) AND pg_temp.u(1006)) <> 1
       OR (SELECT count(*) FROM public.flac_decoded_objects) <> 1
       OR (SELECT array_agg(t.release_id ORDER BY t.release_id) FROM public.flac_import_tracks l JOIN public.tracks t ON t.id = l.track_id)
          IS DISTINCT FROM ARRAY[pg_temp.u(201), pg_temp.u(202), pg_temp.u(203), pg_temp.u(204)] THEN
        RAISE EXCEPTION 'shared audio changed an edition';
    END IF;
    -- The album's import never plays at the single's position.
    PERFORM pg_temp.refused(format('SELECT pg_temp.publish_as(2, %L, %L)', 'flac-owner', single), '23514');
    PERFORM pg_temp.refused(format('SELECT pg_temp.publish_as(1, %L, %L)', 'flac-owner', pg_temp.track(pg_temp.u(201), 1, 2)), '23514');
END $six_files$;

-- Equal tags, fingerprints or declared MD5 are never identity, and neither is
-- a near format: each of these keeps its own object.
DO $conflicts$
DECLARE
    single UUID := pg_temp.track(pg_temp.u(201), 1, 1);
    variant RECORD;
BEGIN
    PERFORM pg_temp.record(7, 'flac-owner', pg_temp.u(11), pg_temp.u(206), 1, 1, decoded => 'tone-one-sample-changed');
    PERFORM pg_temp.record(8, 'flac-owner', pg_temp.u(11), pg_temp.u(207), 1, 1, rate => 48000, samples => 86400);
    PERFORM pg_temp.record(9, 'flac-owner', pg_temp.u(11), pg_temp.u(208), 1, 1, bits => 24::smallint);
    PERFORM pg_temp.record(10, 'flac-owner', pg_temp.u(11), pg_temp.u(209), 1, 1, mask => 3);
    PERFORM pg_temp.record(11, 'flac-owner', pg_temp.u(11), pg_temp.u(210), 1, 1, channels => 1::smallint);
    PERFORM pg_temp.record(12, 'flac-owner', pg_temp.u(11), pg_temp.u(211), 1, 1, samples => 79381);
    PERFORM pg_temp.record(13, 'flac-owner', pg_temp.u(11), pg_temp.u(201), 1, 1, decoded => 'other-audio');
    FOR variant IN SELECT n, CASE WHEN n = 13 THEN 201 ELSE 199 + n END AS release
                   FROM generate_series(7, 13) AS n WHERE n <> 12 LOOP
        IF pg_temp.publish_as(variant.n, 'flac-owner', pg_temp.track(pg_temp.u(variant.release), 1, 1)) IS NOT NULL THEN
            RAISE EXCEPTION 'import % shared audio that is not identical', variant.n;
        END IF;
    END LOOP;
    -- One more sample than the 1.8 s track is not that track.
    PERFORM pg_temp.refused(format('SELECT pg_temp.publish_as(12, %L, %L)', 'flac-owner', pg_temp.track(pg_temp.u(211), 1, 1)), '23514');
    -- One statement per import: a check in the same statement would read an older snapshot.
    PERFORM pg_temp.import(7, 'flac-owner', pg_temp.u(11), pg_temp.track(pg_temp.u(206), 1, 1));
    PERFORM pg_temp.import(10, 'flac-owner', pg_temp.u(11), pg_temp.track(pg_temp.u(209), 1, 1));
    IF (SELECT array_agg(object_id ORDER BY object_id) FROM public.flac_decoded_objects WHERE retired_at IS NULL)
       IS DISTINCT FROM ARRAY[pg_temp.u(1001), pg_temp.u(1007), pg_temp.u(1010)] THEN
        RAISE EXCEPTION 'distinct audio did not keep its own object';
    END IF;
    -- At the single's position, other samples or the same samples in another
    -- format are refused, whatever the tags and fingerprint say.
    PERFORM pg_temp.record(16, 'flac-owner', pg_temp.u(11), pg_temp.u(201), 1, 1, mask => 3);
    PERFORM pg_temp.record(17, 'flac-owner', pg_temp.u(11), pg_temp.u(201), 1, 1, rate => 48000, samples => 86400);
    PERFORM pg_temp.refused(format('SELECT pg_temp.import(%s, %L, %L, %L)', n, 'flac-owner', pg_temp.u(11), single), '23514')
    FROM unnest(ARRAY[13, 16, 17]) AS n;
    -- A track already playing another object is refused, and nothing is
    -- published before an object holds the audio.
    PERFORM pg_temp.record(14, 'flac-owner', pg_temp.u(11), pg_temp.u(212), 1, 1, decoded => 'fresh');
    PERFORM pg_temp.stored(84, pg_temp.u(11), 'flac-owner', 'flac-job-84', pg_temp.h('stored-other'), 40014);
    PERFORM pg_temp.publish(pg_temp.u(11), pg_temp.u(1084), pg_temp.track(pg_temp.u(212), 1, 1));
    PERFORM pg_temp.refused(format('SELECT pg_temp.import(14, %L, %L, %L)', 'flac-owner', pg_temp.u(11), pg_temp.track(pg_temp.u(212), 1, 1)), '23514');
    PERFORM pg_temp.record(15, 'flac-owner', pg_temp.u(11), pg_temp.u(213), 1, 1, decoded => 'unpublished');
    IF pg_temp.publish_as(15, 'flac-owner', pg_temp.track(pg_temp.u(213), 1, 1)) IS NOT NULL
       OR EXISTS (SELECT FROM public.storage_validated_digest_references WHERE reference_id = pg_temp.track(pg_temp.u(213), 1, 1))
       OR EXISTS (SELECT FROM public.flac_import_tracks WHERE track_id = pg_temp.track(pg_temp.u(213), 1, 1)) THEN
        RAISE EXCEPTION 'a track was published before any object held its audio';
    END IF;
    PERFORM pg_temp.refused($$SELECT public.flac_import_publish('flac-owner', pg_temp.u(101), pg_temp.track(pg_temp.u(201), 1, 1), clock_timestamp())$$, '23514');
END $conflicts$;

-- Rejected and malformed verdicts never reach storage; replays are exact.
DO $verdicts$
BEGIN
    IF pg_temp.record(20, 'flac-owner', pg_temp.u(11), pg_temp.u(214), 1, 1, rejected => 'frame CRC mismatch') THEN
        RAISE EXCEPTION 'a rejected import reported verified';
    END IF;
    PERFORM pg_temp.refused(format('SELECT pg_temp.publish_as(20, %L, %L)', 'flac-owner', pg_temp.track(pg_temp.u(214), 1, 1)), '23514');
    PERFORM pg_temp.refused($$SELECT public.flac_import_record('flac-owner', pg_temp.u(1), pg_temp.u(11), pg_temp.u(121),
        'flac-job-21', pg_temp.u(215), 1, 1, NULL, pg_temp.h('r'), 1, '{}', '{}', NULL, NULL, pg_temp.h('s'), 1,
        pg_temp.h('d'), 44100, 16::smallint, 2::smallint, -1, 1, NULL, NULL)$$, '23514');
    PERFORM pg_temp.refused($$SELECT public.flac_import_record('flac-owner', pg_temp.u(1), pg_temp.u(11), pg_temp.u(121),
        'flac-job-21', pg_temp.u(215), 1, 1, NULL, pg_temp.h('r'), 1, '[]', '{}', NULL, 'bad', NULL, NULL,
        NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL)$$, '23514');
    IF NOT pg_temp.record(1, 'flac-owner', pg_temp.u(11), pg_temp.u(201), 1, 1) THEN
        RAISE EXCEPTION 'an exact replay was not accepted';
    END IF;
    PERFORM pg_temp.refused($$SELECT pg_temp.record(1, 'flac-owner', pg_temp.u(11), pg_temp.u(201), 1, 1, samples => 79379)$$, '23505');
    PERFORM pg_temp.refused($$UPDATE public.flac_imports SET job_id = 'changed'$$, '23514');
    PERFORM pg_temp.refused($$UPDATE public.flac_decoded_objects SET sample_rate = 48000$$, '23514');
    PERFORM pg_temp.refused($$UPDATE public.flac_decoded_objects SET import_id = pg_temp.u(120) WHERE object_id = pg_temp.u(1001)$$, '23514');
    PERFORM pg_temp.refused($$DELETE FROM public.flac_decoded_objects$$, '23514');
    IF pg_temp.import(1, 'flac-owner', pg_temp.u(11), pg_temp.track(pg_temp.u(201), 1, 1)) <> pg_temp.u(1001) THEN
        RAISE EXCEPTION 'a replayed link chose another object';
    END IF;
    IF (SELECT count(*) FROM public.flac_import_tracks) <> 6 THEN
        RAISE EXCEPTION 'a replayed link was not idempotent';
    END IF;
END $verdicts$;

-- Libraries are independent: the same audio in a member's private library is
-- its own object, and neither side can choose, link or unlink the other's.
-- Another admin may curate the shared library but never use the owner's import.
DO $scopes$
DECLARE
    single UUID := pg_temp.track(pg_temp.u(201), 1, 1);
BEGIN
    PERFORM pg_temp.record(30, 'flac-member', pg_temp.u(12), pg_temp.u(201), 1, 1);
    IF pg_temp.publish_as(30, 'flac-member', single) IS NOT NULL THEN
        RAISE EXCEPTION 'a private library reused another library''s object';
    END IF;
    IF pg_temp.import(30, 'flac-member', pg_temp.u(12), single) <> pg_temp.u(1030) THEN
        RAISE EXCEPTION 'the private import did not keep its own object';
    END IF;
    PERFORM pg_temp.refused(format('SELECT pg_temp.publish_as(30, %L, %L)', p, single), '42501')
    FROM unnest(ARRAY['flac-owner', 'flac-member-2']) p;
    PERFORM pg_temp.refused(format('SELECT pg_temp.publish_as(1, %L, %L)', p, single), '42501')
    FROM unnest(ARRAY['flac-member', 'flac-admin-2']) p;
    PERFORM pg_temp.refused(format('SELECT public.flac_import_unlink(%L, %L, %L, %L)', 'flac-owner', pg_temp.u(1), pg_temp.u(12), single), '42501');
    PERFORM pg_temp.refused(format('SELECT public.flac_import_unlink(%L, %L, %L, %L)', 'flac-member', pg_temp.u(1), pg_temp.u(11), single), '42501');
    IF NOT public.flac_import_unlink('flac-member', pg_temp.u(1), pg_temp.u(12), single)
       OR pg_temp.playable(pg_temp.u(12), single) OR NOT pg_temp.playable(pg_temp.u(11), single) THEN
        RAISE EXCEPTION 'removing the private link changed the shared library';
    END IF;
END $scopes$;

-- Production keeps an upload for 24 h, then the object lives on its
-- references. Past that window the single's replay, a re-encoded album and a
-- compilation of the single's exact bytes all still share its object.
-- Quarantine retires the binding, its bytes are refused, and a deletion hold
-- asks for a retry without retiring anything.
DO $window$
DECLARE
    single UUID := pg_temp.track(pg_temp.u(201), 1, 1);
    album UUID := pg_temp.track(pg_temp.u(263), 1, 3);
    compilation UUID := pg_temp.track(pg_temp.u(264), 2, 7);
BEGIN
    UPDATE public.storage_validated_digest_winners SET retain_until = clock_timestamp() - interval '1 hour'
    WHERE object_id = pg_temp.u(1001);
    PERFORM pg_temp.record(90, 'flac-owner', pg_temp.u(11), pg_temp.u(263), 1, 3);
    PERFORM public.flac_import_record('flac-owner', pg_temp.u(1), pg_temp.u(11), pg_temp.u(191), 'flac-job-91',
        pg_temp.u(264), 2, 7, pg_temp.u(300), pg_temp.h('received-91'), 44009, '{}', '{}', NULL, NULL,
        pg_temp.h('stored-1'), 40001, pg_temp.h('pcm-tone'), 44100, 16::smallint, 2::smallint, -1, 79380,
        'chromaprint/1', pg_temp.h('fp-tone'));
    IF pg_temp.import(1, 'flac-owner', pg_temp.u(11), single) IS DISTINCT FROM pg_temp.u(1001)
       OR pg_temp.import(90, 'flac-owner', pg_temp.u(11), album) IS DISTINCT FROM pg_temp.u(1001)
       OR pg_temp.import(91, 'flac-owner', pg_temp.u(11), compilation) IS DISTINCT FROM pg_temp.u(1001) THEN
        RAISE EXCEPTION 'identical audio stopped sharing after the upload window';
    END IF;
    IF EXISTS (SELECT FROM public.storage_object_intents WHERE object_id IN (pg_temp.u(1090), pg_temp.u(1091)))
       OR EXISTS (SELECT FROM public.flac_decoded_objects WHERE object_id = pg_temp.u(1001) AND retired_at IS NOT NULL)
       OR NOT pg_temp.playable(pg_temp.u(11), album) OR NOT pg_temp.playable(pg_temp.u(11), compilation) THEN
        RAISE EXCEPTION 'the upload window stored a second copy or retired the first';
    END IF;
    PERFORM public.flac_import_unlink('flac-owner', pg_temp.u(1), pg_temp.u(11), t) FROM unnest(ARRAY[album, compilation]) t;
    PERFORM pg_temp.record(n, 'flac-owner', pg_temp.u(11), pg_temp.u(174 + n), 1, 1, decoded => 'window-' || n / 2)
    FROM unnest(ARRAY[92, 93, 94, 96, 97]) n;
    PERFORM public.flac_import_record('flac-owner', pg_temp.u(1), pg_temp.u(11), pg_temp.u(195), 'flac-job-95',
        pg_temp.u(269), 1, 1, pg_temp.u(300), pg_temp.h('received-95'), 44013, '{}', '{}', NULL, NULL,
        pg_temp.h('stored-94'), 40094, pg_temp.h('pcm-window-47'), 44100, 16::smallint, 2::smallint, -1, 79380,
        'chromaprint/1', pg_temp.h('fp-tone'));
    PERFORM pg_temp.import(92, 'flac-owner', pg_temp.u(11), pg_temp.track(pg_temp.u(266), 1, 1));
    PERFORM pg_temp.import(94, 'flac-owner', pg_temp.u(11), pg_temp.track(pg_temp.u(268), 1, 1));
    PERFORM pg_temp.import(96, 'flac-owner', pg_temp.u(11), pg_temp.track(pg_temp.u(270), 1, 1));
    UPDATE public.storage_validated_digest_winners SET quarantined = TRUE
    WHERE object_id IN (pg_temp.u(1092), pg_temp.u(1094));
    UPDATE public.storage_validated_digest_winners SET delete_until = clock_timestamp() + interval '1 hour'
    WHERE object_id = pg_temp.u(1096);
    IF pg_temp.import(93, 'flac-owner', pg_temp.u(11), pg_temp.track(pg_temp.u(267), 1, 1)) IS DISTINCT FROM pg_temp.u(1093) THEN
        RAISE EXCEPTION 'a quarantined object was shared';
    END IF;
    IF (SELECT retired_at IS NULL FROM public.flac_decoded_objects WHERE object_id = pg_temp.u(1092)) THEN
        RAISE EXCEPTION 'a quarantined object was shared';
    END IF;
    PERFORM pg_temp.refused(format('SELECT pg_temp.publish_as(95, %L, %L)', 'flac-owner', pg_temp.track(pg_temp.u(269), 1, 1)), '23514');
    PERFORM pg_temp.refused(format('SELECT pg_temp.import(97, %L, %L, %L)', 'flac-owner', pg_temp.u(11), pg_temp.track(pg_temp.u(271), 1, 1)), '40001');
    IF (SELECT retired_at IS NOT NULL FROM public.flac_decoded_objects WHERE object_id = pg_temp.u(1096)) THEN
        RAISE EXCEPTION 'a deletion hold retired the binding';
    END IF;
    -- The import's own upload, quarantined before it published, is never bound.
    PERFORM pg_temp.record(98, 'flac-owner', pg_temp.u(11), pg_temp.u(279), 1, 1, decoded => 'window-49');
    PERFORM pg_temp.stored(98, pg_temp.u(11), 'flac-owner', 'flac-job-98', pg_temp.h('stored-98'), 40098);
    UPDATE public.storage_validated_digest_winners SET quarantined = TRUE WHERE object_id = pg_temp.u(1098);
    PERFORM pg_temp.refused(format('SELECT pg_temp.publish_as(98, %L, %L)', 'flac-owner', pg_temp.track(pg_temp.u(279), 1, 1)), '23514');
END $window$;

-- An upload whose import never published, interrupted or abandoned, holds
-- the stored bytes, so another import of those exact bytes cannot store its
-- own copy. It adopts that upload, after the window too, when the uploading
-- import recorded the same stored bytes and audio: the bytes are the evidence,
-- and the job only shows the object came from a new import. A disagreeing
-- import's upload and an upload no import recorded are refused, an expired
-- session is never completed or reopened, and a fresh import and job recover.
DO $stale$
DECLARE
    expired JSONB;
BEGIN
    PERFORM pg_temp.record(86, 'flac-admin-2', pg_temp.u(11), pg_temp.u(272), 1, 1, decoded => 'stale');
    PERFORM pg_temp.stored(86, pg_temp.u(11), 'flac-admin-2', 'flac-job-86', pg_temp.h('stored-86'), 40086);
    UPDATE public.storage_validated_digest_winners SET retain_until = clock_timestamp() - interval '1 hour'
    WHERE object_id = pg_temp.u(1086);
    PERFORM public.flac_import_record('flac-owner', pg_temp.u(1), pg_temp.u(11), pg_temp.u(100 + n), 'flac-job-' || n,
        pg_temp.u(186 + n), 1, 1, pg_temp.u(300), pg_temp.h('received-' || n), 44000 + n, '{}', '{}', NULL, NULL,
        pg_temp.h('stored-86'), 40086, pg_temp.h(decoded), 44100, 16::smallint, 2::smallint, -1, 79380,
        'chromaprint/1', pg_temp.h('fp-tone'))
    FROM (VALUES (87, 'pcm-stale'), (88, 'pcm-not-stale')) v(n, decoded);
    PERFORM pg_temp.refused(format('SELECT pg_temp.publish_as(88, %L, %L)', 'flac-owner', pg_temp.track(pg_temp.u(274), 1, 1)), '23514');
    IF pg_temp.publish_as(87, 'flac-owner', pg_temp.track(pg_temp.u(273), 1, 1)) IS DISTINCT FROM pg_temp.u(1086)
       OR pg_temp.import(86, 'flac-admin-2', pg_temp.u(11), pg_temp.track(pg_temp.u(272), 1, 1)) IS DISTINCT FROM pg_temp.u(1086) THEN
        RAISE EXCEPTION 'an abandoned upload of the same bytes blocked another import';
    END IF;
    PERFORM pg_temp.refused(format('SELECT pg_temp.publish_as(88, %L, %L)', 'flac-owner', pg_temp.track(pg_temp.u(274), 1, 1)), '23514');
    PERFORM pg_temp.stored(89, pg_temp.u(11), 'flac-owner', 'flac-upload-89', pg_temp.h('stored-89'), 40089);
    PERFORM pg_temp.record(89, 'flac-owner', pg_temp.u(11), pg_temp.u(275), 1, 1, decoded => 'unrecorded-upload');
    PERFORM pg_temp.refused(format('SELECT pg_temp.publish_as(89, %L, %L)', 'flac-owner', pg_temp.track(pg_temp.u(275), 1, 1)), '23514');
    PERFORM pg_temp.record(79, 'flac-owner', pg_temp.u(11), pg_temp.u(276), 1, 1, decoded => 'expired-job');
    INSERT INTO public.ingest_session_reservations (id, library_id, principal_id, idempotency_key, fingerprint,
        absolute_deadline, idle_deadline, terminal_reason, terminal_at)
    VALUES (pg_temp.u(4079), pg_temp.u(11), 'flac-owner', 'flac-job-79', pg_temp.h('flac-job-79'),
            now(), now(), 'expired', now());
    expired := (SELECT to_jsonb(u) FROM public.ingest_session_reservations u WHERE id = pg_temp.u(4079));
    IF pg_temp.publish_as(79, 'flac-owner', pg_temp.track(pg_temp.u(276), 1, 1)) IS NOT NULL THEN
        RAISE EXCEPTION 'an expired session published';
    END IF;
    PERFORM pg_temp.refused($$SELECT pg_temp.stored(79, pg_temp.u(11), 'flac-owner', 'flac-job-79', pg_temp.h('stored-79'), 40079)$$, '23505');
    PERFORM pg_temp.record(83, 'flac-owner', pg_temp.u(11), pg_temp.u(276), 1, 1, decoded => 'expired-job');
    IF pg_temp.import(83, 'flac-owner', pg_temp.u(11), pg_temp.track(pg_temp.u(276), 1, 1)) IS DISTINCT FROM pg_temp.u(1083)
       OR pg_temp.publish_as(79, 'flac-owner', pg_temp.track(pg_temp.u(276), 1, 1)) IS DISTINCT FROM pg_temp.u(1083)
       OR (SELECT to_jsonb(u) FROM public.ingest_session_reservations u WHERE id = pg_temp.u(4079)) IS DISTINCT FROM expired THEN
        RAISE EXCEPTION 'a fresh job did not recover the expired one, or the expired session changed';
    END IF;
END $stale$;

-- A new import's uploads keep what they were for after the uploader is
-- erased, recorded without naming anyone. A fresh import of the same stored
-- bytes and audio adopts the FLAC, past its upload window too, and links the
-- same picture, with no deletion and no second copy. Other audio in those
-- bytes, another library and an expired session gain nothing from it.
DO $recovery$
DECLARE
    fresh UUID := pg_temp.track(pg_temp.u(284), 1, 1);
    front UUID;
BEGIN
    INSERT INTO public.users (id, email, created_at, role)
    VALUES ('flac-uploader', 'flac-uploader@example.test', 1, 'admin');
    PERFORM pg_temp.record(51, 'flac-uploader', pg_temp.u(11), pg_temp.u(282), 1, 1, decoded => 'orphan');
    PERFORM pg_temp.picture(51, 'flac-uploader', 3, 'front-51', 2951);
    PERFORM pg_temp.stored(51, pg_temp.u(11), 'flac-uploader', 'flac-job-51', pg_temp.h('stored-51'), 40051);
    PERFORM pg_temp.stored(151, pg_temp.u(11), 'flac-uploader', 'flac-art-51', pg_temp.h('front-51'), 2951);
    PERFORM pg_temp.record(52, 'flac-uploader', pg_temp.u(11), pg_temp.u(283), 1, 1, decoded => 'never-stored');
    INSERT INTO public.ingest_session_reservations (id, library_id, principal_id, idempotency_key, fingerprint,
        absolute_deadline, idle_deadline, terminal_reason, terminal_at)
    VALUES (pg_temp.u(4052), pg_temp.u(11), 'flac-uploader', 'flac-job-52', pg_temp.h('flac-job-52'),
            now(), now(), 'expired', now());
    DELETE FROM public.ingest_session_reservations WHERE principal_id = 'flac-uploader';
    DELETE FROM public.users WHERE id = 'flac-uploader';
    UPDATE public.storage_validated_digest_winners SET retain_until = clock_timestamp() - interval '1 hour'
    WHERE object_id = pg_temp.u(1051);
    IF NOT EXISTS (SELECT FROM public.flac_import_uploads WHERE object_id = pg_temp.u(1051))
       OR EXISTS (SELECT FROM (SELECT to_jsonb(t)::text AS row FROM public.flac_import_uploads t
                               UNION ALL SELECT to_jsonb(t)::text FROM public.flac_imports t) r
                  CROSS JOIN unnest(ARRAY['flac-uploader', 'flac-job-51', pg_temp.u(151)::text,
                                          encode(pg_temp.h('received-51'), 'hex')]) needle
                  WHERE strpos(r.row, needle) > 0) THEN
        RAISE EXCEPTION 'the upload record was lost or names the erased uploader';
    END IF;
    PERFORM pg_temp.record(53, 'flac-owner', pg_temp.u(11), pg_temp.u(283), 1, 1, decoded => 'other-audio', stored_as => 51);
    PERFORM pg_temp.refused(format('SELECT pg_temp.publish_as(53, %L, %L)', 'flac-owner', pg_temp.track(pg_temp.u(283), 1, 1)), '23514');
    PERFORM pg_temp.record(54, 'flac-owner', pg_temp.u(11), pg_temp.u(284), 1, 1, decoded => 'orphan', stored_as => 51);
    PERFORM pg_temp.refused($$SELECT pg_temp.stored(54, pg_temp.u(11), 'flac-owner', 'flac-job-54', pg_temp.h('stored-51'), 40051)$$, '23505');
    IF pg_temp.publish_as(54, 'flac-owner', fresh) IS DISTINCT FROM pg_temp.u(1051) THEN
        RAISE EXCEPTION 'a fresh import did not adopt the erased uploader''s upload';
    END IF;
    IF NOT pg_temp.playable(pg_temp.u(11), fresh)
       OR (SELECT import_id FROM public.flac_decoded_objects WHERE object_id = pg_temp.u(1051)) IS DISTINCT FROM pg_temp.u(154) THEN
        RAISE EXCEPTION 'the adopted upload does not play as the fresh import''s audio';
    END IF;
    PERFORM pg_temp.picture(54, 'flac-owner', 3, 'front-51', 2951);
    PERFORM pg_temp.refused($$SELECT pg_temp.stored(154, pg_temp.u(11), 'flac-owner', 'flac-art-54', pg_temp.h('front-51'), 2951)$$, '23505');
    front := pg_temp.cover(54, 'flac-owner', 3);
    IF (SELECT r.object_id FROM public.storage_validated_digest_references r WHERE r.reference_id = front)
       IS DISTINCT FROM pg_temp.u(1151) THEN
        RAISE EXCEPTION 'a fresh import did not link the erased uploader''s picture';
    END IF;
    PERFORM pg_temp.record(59, 'flac-member-2', pg_temp.u(13), pg_temp.u(284), 1, 1, decoded => 'orphan', stored_as => 51);
    IF pg_temp.publish_as(59, 'flac-member-2', fresh) IS NOT NULL THEN
        RAISE EXCEPTION 'another library reached the upload';
    END IF;
    -- A picture recorded in another library proves nothing about this one's upload.
    PERFORM pg_temp.picture(59, 'flac-member-2', 3, 'front-isolated', 2959);
    PERFORM pg_temp.stored(159, pg_temp.u(11), 'flac-owner', 'flac-art-59', pg_temp.h('front-isolated'), 2959);
    PERFORM pg_temp.picture(54, 'flac-owner', 4, 'front-isolated', 2959);
    PERFORM pg_temp.refused($$SELECT pg_temp.cover(54, 'flac-owner', 4)$$, '23514');
    PERFORM pg_temp.record(58, 'flac-owner', pg_temp.u(11), pg_temp.u(285), 1, 1, decoded => 'never-stored', stored_as => 52);
    IF pg_temp.publish_as(58, 'flac-owner', pg_temp.track(pg_temp.u(285), 1, 1)) IS NOT NULL THEN
        RAISE EXCEPTION 'an expired session left an object';
    END IF;
    PERFORM pg_temp.stored(58, pg_temp.u(11), 'flac-owner', 'flac-job-58', pg_temp.h('stored-52'), 40052);
    IF pg_temp.publish_as(58, 'flac-owner', pg_temp.track(pg_temp.u(285), 1, 1)) IS DISTINCT FROM pg_temp.u(1058) THEN
        RAISE EXCEPTION 'the fresh import did not publish its own upload';
    END IF;
    -- Only the import's own session uploading exactly its recorded stored FLAC
    -- proves an object: another session's upload of those bytes, or that
    -- session's upload of other bytes, proves nothing.
    PERFORM pg_temp.record(43, 'flac-owner', pg_temp.u(11), pg_temp.u(286), 1, 1, decoded => 'stray');
    PERFORM pg_temp.stored(43, pg_temp.u(11), 'flac-owner', 'flac-stray-43', pg_temp.h('stored-43'), 40043);
    PERFORM pg_temp.record(48, 'flac-owner', pg_temp.u(11), pg_temp.u(289), 1, 1, decoded => 'stray');
    PERFORM pg_temp.stored(48, pg_temp.u(11), 'flac-owner', 'flac-job-48', pg_temp.h('stored-49'), 40049);
    PERFORM pg_temp.record(49, 'flac-owner', pg_temp.u(11), pg_temp.u(290), 1, 1, decoded => 'stray');
    PERFORM pg_temp.refused(format('SELECT pg_temp.publish_as(%s, %L, %L)', n, 'flac-owner', pg_temp.track(pg_temp.u(r), 1, 1)), '23514')
    FROM (VALUES (43, 286), (49, 290)) v(n, r);
END $recovery$;

-- Artwork accepts exactly the track its import's publication would: the same
-- position and recording, or both recordings unknown, and a duration that is
-- unknown or matches. Identical audio playing there for another import does
-- not stand in. A refused import attaches no cover, and the corrected import
-- publishes and links it, again on retry.
DO $position$
DECLARE
    known UUID := pg_temp.track(pg_temp.u(287), 1, 1);
    unknown UUID;
BEGIN
    INSERT INTO public.tracks (release_id, medium_no, track_no, mbid, title, duration_ms)
    VALUES (pg_temp.u(288), 1, 1, NULL, 'Tone', NULL) RETURNING id INTO unknown;
    PERFORM pg_temp.record(63, 'flac-owner', pg_temp.u(11), pg_temp.u(287), 1, 1, decoded => 'position');
    PERFORM pg_temp.record(64, 'flac-owner', pg_temp.u(11), pg_temp.u(287), 1, 1, decoded => 'position', recording => pg_temp.u(399));
    PERFORM pg_temp.record(65, 'flac-owner', pg_temp.u(11), pg_temp.u(287), 1, 1, decoded => 'position', recording => NULL);
    PERFORM pg_temp.record(66, 'flac-owner', pg_temp.u(11), pg_temp.u(288), 1, 1, decoded => 'position', recording => NULL);
    PERFORM pg_temp.record(67, 'flac-owner', pg_temp.u(11), pg_temp.u(288), 1, 1, decoded => 'position');
    PERFORM pg_temp.picture(n, 'flac-owner', 4, 'back-' || n, 2800 + n) FROM unnest(ARRAY[64, 65, 66, 67]) n;
    PERFORM pg_temp.stored(100 + n, pg_temp.u(11), 'flac-owner', 'flac-art-' || n, pg_temp.h('back-' || n), 2800 + n)
    FROM unnest(ARRAY[64, 65, 66, 67]) n;
    IF pg_temp.import(63, 'flac-owner', pg_temp.u(11), known) IS DISTINCT FROM pg_temp.u(1063)
       OR pg_temp.publish_as(66, 'flac-owner', unknown) IS DISTINCT FROM pg_temp.u(1063) THEN
        RAISE EXCEPTION 'matching imports did not publish';
    END IF;
    PERFORM pg_temp.refused(format('SELECT pg_temp.publish_as(%s, %L, %L)', n, 'flac-owner', t), '23514'),
            pg_temp.refused(format('SELECT pg_temp.cover(%s, %L, 4)', n, 'flac-owner'), '23514')
    FROM (VALUES (64, known), (65, known), (67, unknown)) v(n, t);
    IF pg_temp.cover(66, 'flac-owner', 4) IS NULL OR pg_temp.cover(66, 'flac-owner', 4) IS DISTINCT FROM pg_temp.cover(66, 'flac-owner', 4) THEN
        RAISE EXCEPTION 'an import with no recording at a track with none did not link its cover';
    END IF;
    PERFORM pg_temp.record(68, 'flac-owner', pg_temp.u(11), pg_temp.u(287), 1, 1, decoded => 'position');
    PERFORM pg_temp.picture(68, 'flac-owner', 4, 'back-64', 2864);
    IF pg_temp.publish_as(68, 'flac-owner', known) IS DISTINCT FROM pg_temp.u(1063)
       OR pg_temp.cover(68, 'flac-owner', 4) IS NULL
       OR pg_temp.cover(68, 'flac-owner', 4) IS DISTINCT FROM pg_temp.cover(68, 'flac-owner', 4) THEN
        RAISE EXCEPTION 'the corrected import did not publish and link the cover';
    END IF;
END $position$;

-- Artwork is linked per release, independent of audio. Each import records the
-- exact image bytes it carries for each picture before storage, and only the
-- object holding those bytes becomes that picture. One image object serves
-- every release that carries it and lives while any of their links remain.
DO $artwork$
DECLARE
    cover UUID;
    back UUID;
    single_cover UUID;
    album_cover UUID;
BEGIN
    PERFORM pg_temp.picture(1, 'flac-owner', 3, 'cover-png', 5120);
    PERFORM pg_temp.picture(1, 'flac-owner', 4, 'back-png', 4096);
    PERFORM pg_temp.picture(2, 'flac-owner', 3, 'cover-png', 5120);
    PERFORM pg_temp.picture(4, 'flac-owner', 3, 'cover-alt', 6144);
    PERFORM pg_temp.picture(3, 'flac-owner', 3, 'cover-203', 7168);
    PERFORM pg_temp.picture(1, 'flac-owner', 3, 'cover-png', 5120);
    PERFORM pg_temp.refused($$SELECT pg_temp.picture(1, 'flac-owner', 3, 'cover-other', 5120)$$, '23505');
    PERFORM pg_temp.refused($$SELECT pg_temp.picture(20, 'flac-owner', 3, 'cover-png', 5120)$$, '23514');
    PERFORM pg_temp.refused($$SELECT pg_temp.picture(1, 'flac-admin-2', 3, 'cover-png', 5120)$$, '42501');
    -- Nothing links before the recorded bytes are stored; the same hash at
    -- another size is not them, even uploaded as another import's picture.
    PERFORM pg_temp.picture(2, 'flac-owner', 9, 'cover-png', 5121);
    PERFORM pg_temp.stored(47, pg_temp.u(11), 'flac-owner', 'flac-art-47', pg_temp.h('cover-png'), 5121);
    PERFORM pg_temp.refused($$SELECT pg_temp.cover(1, 'flac-owner', 3)$$, '23514');
    cover := pg_temp.stored(40, pg_temp.u(11), 'flac-owner', 'flac-art-40', pg_temp.h('cover-png'), 5120);
    back := pg_temp.stored(41, pg_temp.u(11), 'flac-owner', 'flac-art-41', pg_temp.h('back-png'), 4096);
    PERFORM pg_temp.stored(44, pg_temp.u(11), 'flac-owner', 'flac-art-44', pg_temp.h('cover-alt'), 6144);
    single_cover := pg_temp.cover(1, 'flac-owner', 3);
    album_cover := pg_temp.cover(2, 'flac-owner', 3);
    IF single_cover IS NULL OR album_cover IS NULL OR single_cover = album_cover
       OR pg_temp.cover(1, 'flac-owner', 3) <> single_cover
       OR pg_temp.cover(4, 'flac-owner', 3) IS NOT NULL
       OR pg_temp.cover(1, 'flac-owner', 4) IS NULL THEN
        RAISE EXCEPTION 'release artwork links are not deduplicated and independent';
    END IF;
    -- The compilation's own cover is not stored, so no existing cover stands in for it.
    PERFORM pg_temp.refused($$SELECT pg_temp.cover(3, 'flac-owner', 3)$$, '23514');
    PERFORM pg_temp.refused($$SELECT pg_temp.cover(3, 'flac-owner', 5)$$, '23514');
    -- Bytes of bound or legacy audio, or of another library's image, never become artwork.
    PERFORM pg_temp.picture(3, 'flac-owner', 6, 'stored-1', 40001);
    PERFORM pg_temp.picture(3, 'flac-owner', 7, 'stored-legacy', 40100);
    PERFORM pg_temp.picture(30, 'flac-member', 3, 'cover-png', 5120);
    PERFORM pg_temp.import(30, 'flac-member', pg_temp.u(12), pg_temp.track(pg_temp.u(201), 1, 1));
    PERFORM pg_temp.refused($$SELECT pg_temp.cover(3, 'flac-owner', 6)$$, '23514');
    PERFORM pg_temp.refused($$SELECT pg_temp.cover(3, 'flac-owner', 7)$$, '23514');
    PERFORM pg_temp.refused($$SELECT pg_temp.cover(30, 'flac-member', 3)$$, '23514');
    -- Another release's fresh FLAC upload by the same principal, recorded as a
    -- picture by mistake, is never artwork, and that release's track still links.
    PERFORM pg_temp.record(42, 'flac-owner', pg_temp.u(11), pg_temp.u(217), 1, 1, decoded => 'art-collision');
    PERFORM pg_temp.picture(1, 'flac-owner', 5, 'stored-42', 40042);
    PERFORM pg_temp.stored(42, pg_temp.u(11), 'flac-owner', 'flac-job-42', pg_temp.h('stored-42'), 40042);
    PERFORM pg_temp.refused($$SELECT pg_temp.cover(1, 'flac-owner', 5)$$, '23514');
    IF pg_temp.import(42, 'flac-owner', pg_temp.u(11), pg_temp.track(pg_temp.u(217), 1, 1)) IS DISTINCT FROM pg_temp.u(1042) THEN
        RAISE EXCEPTION 'the release''s own track did not link its audio';
    END IF;
    -- Another admin shares the cover, and links an image a different admin uploaded
    -- after this import recorded it.
    PERFORM pg_temp.record(45, 'flac-admin-2', pg_temp.u(11), pg_temp.u(219), 1, 1, decoded => 'admin-2');
    PERFORM pg_temp.picture(45, 'flac-admin-2', 3, 'cover-png', 5120);
    PERFORM pg_temp.picture(45, 'flac-admin-2', 4, 'back-219', 2048);
    PERFORM pg_temp.stored(46, pg_temp.u(11), 'flac-owner', 'flac-art-46', pg_temp.h('back-219'), 2048);
    PERFORM pg_temp.import(45, 'flac-admin-2', pg_temp.u(11), pg_temp.track(pg_temp.u(219), 1, 1));
    IF pg_temp.cover(45, 'flac-admin-2', 3) IS NULL OR pg_temp.cover(45, 'flac-admin-2', 4) IS NULL THEN
        RAISE EXCEPTION 'another admin could not share the recorded images';
    END IF;
    -- D's read: the live artwork of one release.
    IF (SELECT array_agg(a.picture_type::int || ':' || r.object_id ORDER BY a.picture_type)
          FROM public.flac_release_artwork a
          JOIN public.storage_validated_digest_references r USING (environment_id, library_id, reference_id)
          JOIN public.storage_validated_digest_winners w ON w.object_id = r.object_id
         WHERE (a.environment_id, a.library_id, a.release_id) = (pg_temp.u(1), pg_temp.u(11), pg_temp.u(201))
           AND NOT w.quarantined AND w.deleting_at IS NULL)
       IS DISTINCT FROM ARRAY['3:' || cover, '4:' || back] THEN
        RAISE EXCEPTION 'the single does not show its own artwork';
    END IF;
    PERFORM public.flac_import_unlink('flac-admin-2', pg_temp.u(1), pg_temp.u(11), a.reference_id)
    FROM public.flac_release_artwork a WHERE a.release_id = pg_temp.u(219);
    IF NOT public.flac_import_unlink('flac-owner', pg_temp.u(1), pg_temp.u(11), single_cover)
       OR pg_temp.retire(40, pg_temp.u(11), pg_temp.h('cover-png'), 5120) THEN
        RAISE EXCEPTION 'shared artwork was released while another release still shows it';
    END IF;
    IF NOT public.flac_import_unlink('flac-owner', pg_temp.u(1), pg_temp.u(11), album_cover)
       OR NOT pg_temp.retire(40, pg_temp.u(11), pg_temp.h('cover-png'), 5120) THEN
        RAISE EXCEPTION 'unreferenced artwork could not be retired';
    END IF;
END $artwork$;

-- Artwork follows the import's own published audio. An import whose audio is
-- refused at its selected position never sets the release's artwork, and the
-- correct import's cover links once its track plays.
DO $atomic$
DECLARE
    track UUID := pg_temp.track(pg_temp.u(277), 1, 1);
BEGIN
    PERFORM public.flac_import_record('flac-owner', pg_temp.u(1), pg_temp.u(11), pg_temp.u(180), 'flac-job-80',
        pg_temp.u(277), 1, 1, pg_temp.u(399), pg_temp.h('received-80'), 44080, '{}', '{}', NULL, NULL,
        pg_temp.h('stored-80'), 40080, pg_temp.h('pcm-other-edition'), 44100, 16::smallint, 2::smallint, -1, 79380,
        'chromaprint/1', pg_temp.h('fp-other-edition'));
    PERFORM pg_temp.picture(80, 'flac-owner', 3, 'cover-other-edition', 2500);
    PERFORM pg_temp.stored(55, pg_temp.u(11), 'flac-owner', 'flac-art-55', pg_temp.h('cover-other-edition'), 2500);
    PERFORM pg_temp.refused(format('SELECT pg_temp.import(80, %L, %L, %L)', 'flac-owner', pg_temp.u(11), track), '23514');
    PERFORM pg_temp.refused($$SELECT pg_temp.cover(80, 'flac-owner', 3)$$, '23514');
    PERFORM pg_temp.record(81, 'flac-owner', pg_temp.u(11), pg_temp.u(277), 1, 1, decoded => 'right-edition');
    PERFORM pg_temp.picture(81, 'flac-owner', 3, 'cover-277', 2600);
    PERFORM pg_temp.stored(56, pg_temp.u(11), 'flac-owner', 'flac-art-56', pg_temp.h('cover-277'), 2600);
    PERFORM pg_temp.refused($$SELECT pg_temp.cover(81, 'flac-owner', 3)$$, '23514');
    IF pg_temp.import(81, 'flac-owner', pg_temp.u(11), track) IS NULL OR pg_temp.cover(81, 'flac-owner', 3) IS NULL THEN
        RAISE EXCEPTION 'the correct import did not publish its track and cover';
    END IF;
    PERFORM pg_temp.refused($$SELECT pg_temp.cover(80, 'flac-owner', 3)$$, '23514');
    IF (SELECT array_agg(r.object_id) FROM public.flac_release_artwork a
        JOIN public.storage_validated_digest_references r USING (environment_id, library_id, reference_id)
        WHERE a.release_id = pg_temp.u(277)) IS DISTINCT FROM ARRAY[pg_temp.u(1056)] THEN
        RAISE EXCEPTION 'the release does not show the correct import''s cover';
    END IF;
    -- The same audio playing at another position does not let this import set artwork.
    PERFORM pg_temp.record(82, 'flac-owner', pg_temp.u(11), pg_temp.u(278), 1, 1, decoded => 'right-edition');
    PERFORM pg_temp.picture(82, 'flac-owner', 3, 'cover-278', 2700);
    PERFORM pg_temp.stored(57, pg_temp.u(11), 'flac-owner', 'flac-art-57', pg_temp.h('cover-278'), 2700);
    PERFORM pg_temp.refused($$SELECT pg_temp.cover(82, 'flac-owner', 3)$$, '23514');
    -- An upload of a recorded picture never becomes audio, even for a later
    -- import whose stored FLAC is exactly its bytes.
    PERFORM pg_temp.picture(81, 'flac-owner', 9, 'stored-69', 40069);
    PERFORM pg_temp.stored(85, pg_temp.u(11), 'flac-owner', 'flac-art-85', pg_temp.h('stored-69'), 40069);
    IF pg_temp.cover(81, 'flac-owner', 9) IS NULL THEN
        RAISE EXCEPTION 'the picture uploaded after it was recorded did not link';
    END IF;
    PERFORM pg_temp.record(69, 'flac-owner', pg_temp.u(11), pg_temp.u(281), 1, 1, decoded => 'late-record');
    PERFORM pg_temp.refused(format('SELECT pg_temp.publish_as(69, %L, %L)', 'flac-owner', pg_temp.track(pg_temp.u(281), 1, 1)), '23514');
END $atomic$;

-- Removing one edition leaves the others playable; the object is released
-- only when its last link goes, and the same audio is then stored afresh.
DO $removal$
DECLARE
    single UUID := pg_temp.track(pg_temp.u(201), 1, 1);
    album UUID := pg_temp.track(pg_temp.u(202), 1, 3);
    compilation UUID := pg_temp.track(pg_temp.u(203), 2, 7);
    deluxe UUID := pg_temp.track(pg_temp.u(204), 1, 3);
BEGIN
    IF NOT public.flac_import_unlink('flac-owner', pg_temp.u(1), pg_temp.u(11), album)
       OR pg_temp.playable(pg_temp.u(11), album) OR NOT pg_temp.playable(pg_temp.u(11), single)
       OR pg_temp.retire(1, pg_temp.u(11), pg_temp.h('stored-1'), 40001) THEN
        RAISE EXCEPTION 'removing the album released audio the single still plays';
    END IF;
    IF public.flac_import_unlink('flac-owner', pg_temp.u(1), pg_temp.u(11), album) THEN
        RAISE EXCEPTION 'a second removal reported success';
    END IF;
    PERFORM public.flac_import_unlink('flac-owner', pg_temp.u(1), pg_temp.u(11), t) FROM unnest(ARRAY[single, compilation, deluxe]) t;
    IF NOT pg_temp.retire(1, pg_temp.u(11), pg_temp.h('stored-1'), 40001) THEN
        RAISE EXCEPTION 'unreferenced audio could not be retired';
    END IF;
    -- A retired object is never chosen again; the next import stores and binds its own.
    PERFORM pg_temp.record(50, 'flac-owner', pg_temp.u(11), pg_temp.u(202), 1, 3);
    IF pg_temp.import(50, 'flac-owner', pg_temp.u(11), album) <> pg_temp.u(1050) THEN
        RAISE EXCEPTION 'a released object was chosen again';
    END IF;
    IF (SELECT retired_at IS NULL FROM public.flac_decoded_objects WHERE object_id = pg_temp.u(1001))
       OR NOT pg_temp.playable(pg_temp.u(11), album) THEN
        RAISE EXCEPTION 'the same audio did not recover after its object was released';
    END IF;
    -- Existing cleanups delete references directly; the link goes with its reference.
    DELETE FROM public.storage_validated_digest_references
    WHERE (environment_id, library_id, reference_id) = (pg_temp.u(1), pg_temp.u(11), album);
    IF EXISTS (SELECT FROM public.flac_import_tracks WHERE track_id = album) THEN
        RAISE EXCEPTION 'a deleted reference left its link behind';
    END IF;
END $removal$;

-- Legacy rows are never chosen, bound, unlinked or changed.
DO $legacy$
DECLARE
    legacy UUID := pg_temp.track(pg_temp.u(205), 1, 1);
BEGIN
    PERFORM public.flac_import_record('flac-owner', pg_temp.u(1), pg_temp.u(11), pg_temp.u(160), 'flac-job-60',
        pg_temp.u(205), 1, 1, pg_temp.u(300), pg_temp.h('received-60'), 50000, '{}', '{}', NULL, NULL,
        pg_temp.h('stored-legacy'), 40100, pg_temp.h('pcm-legacy'), 44100, 16::smallint, 2::smallint, -1, 79380,
        'chromaprint/1', pg_temp.h('fp-legacy'));
    PERFORM pg_temp.refused(format('SELECT pg_temp.publish_as(60, %L, %L)', 'flac-owner', legacy), '23514');
    -- An upload completed before the import was recorded is not its own, even under its job id.
    PERFORM pg_temp.stored(61, pg_temp.u(11), 'flac-owner', 'flac-job-61', pg_temp.h('stored-61'), 40061);
    PERFORM pg_temp.publish(pg_temp.u(11), pg_temp.u(1061), pg_temp.track(pg_temp.u(216), 1, 1));
    PERFORM pg_temp.record(61, 'flac-owner', pg_temp.u(11), pg_temp.u(216), 1, 1, decoded => 'early');
    PERFORM pg_temp.refused(format('SELECT pg_temp.publish_as(61, %L, %L)', 'flac-owner', pg_temp.track(pg_temp.u(216), 1, 1)), '23514');
    -- An image stored before the import recorded it is not that import's picture.
    PERFORM pg_temp.stored(62, pg_temp.u(11), 'flac-owner', 'flac-art-62', pg_temp.h('early-image'), 3000);
    PERFORM pg_temp.picture(81, 'flac-owner', 8, 'early-image', 3000);
    PERFORM pg_temp.refused($$SELECT pg_temp.cover(81, 'flac-owner', 8)$$, '23514');
    IF public.flac_import_unlink('flac-owner', pg_temp.u(1), pg_temp.u(11), legacy)
       OR NOT pg_temp.playable(pg_temp.u(11), legacy)
       OR EXISTS (SELECT FROM public.flac_decoded_objects WHERE object_id = pg_temp.u(1000))
       OR EXISTS (
           SELECT kind, row FROM legacy_snapshot
           EXCEPT
           (SELECT 'winner', to_jsonb(w) FROM public.storage_validated_digest_winners w WHERE object_id = pg_temp.u(1000)
            UNION ALL SELECT 'reference', to_jsonb(r) FROM public.storage_validated_digest_references r WHERE object_id = pg_temp.u(1000)
            UNION ALL SELECT 'track', to_jsonb(t) FROM public.tracks t WHERE release_id = pg_temp.u(205))) THEN
        RAISE EXCEPTION 'a legacy row was reused or changed';
    END IF;
END $legacy$;

-- Rows in the new tables that still name an erased principal, job, import or received file.
CREATE FUNCTION pg_temp.erased_evidence() RETURNS BIGINT LANGUAGE sql AS $$
    SELECT count(*)
    FROM (SELECT to_jsonb(t)::text AS row FROM public.flac_imports t
          UNION ALL SELECT to_jsonb(t)::text FROM public.flac_import_pictures t
          UNION ALL SELECT to_jsonb(t)::text FROM public.flac_import_uploads t
          UNION ALL SELECT to_jsonb(t)::text FROM public.flac_decoded_objects t
          UNION ALL SELECT to_jsonb(t)::text FROM public.flac_import_tracks t
          UNION ALL SELECT to_jsonb(t)::text FROM public.flac_release_artwork t) r
    CROSS JOIN LATERAL (
        SELECT 'flac-erase' UNION ALL SELECT 'flac-member-3'
        UNION ALL SELECT x FROM unnest(ARRAY[70, 71, 72, 75]) n,
            LATERAL (VALUES ('"flac-job-' || n || '"'), (pg_temp.u(100 + n)::text),
                            (encode(pg_temp.h('received-' || n), 'hex'))) v(x)) needle(x)
    WHERE strpos(r.row, needle.x) > 0
$$;

-- Account erasure deletes the user row last (ADR 0002 rule 3). Import evidence
-- is the importer's, so rejected, unfinished and completed imports go with the
-- account or private library. Media a completed import published stays
-- playable for everyone, with only its provenance nulled. Upload sessions and
-- private library namespaces already refuse that delete on their own; they are
-- isolated here, not changed.
DO $erasure$
DECLARE
    erased UUID := pg_temp.track(pg_temp.u(231), 1, 1);
    listener UUID := pg_temp.track(pg_temp.u(232), 1, 1);
BEGIN
    INSERT INTO public.users (id, email, created_at, role)
    SELECT id, id || '@example.test', 1, role
    FROM (VALUES ('flac-erase-0', 'admin'), ('flac-erase-1', 'admin'), ('flac-erase-2', 'admin'),
                 ('flac-erase-3', 'admin'), ('flac-member-3', 'member')) AS v(id, role);
    INSERT INTO public.storage_library_namespaces VALUES (pg_temp.u(14), pg_temp.u(1), 'flac-member-3');
    IF pg_temp.erasure_blocker('flac-member-3') IS DISTINCT FROM 'storage_library_namespaces_owner_id_fkey' THEN
        RAISE EXCEPTION 'a private library owner was erasable before any import';
    END IF;
    -- A completed upload session alone, with no import, already refuses the delete.
    PERFORM pg_temp.stored(76, pg_temp.u(11), 'flac-erase-0', 'flac-upload-76', pg_temp.h('upload-only'), 900);
    PERFORM pg_temp.record(70, 'flac-erase-1', pg_temp.u(11), pg_temp.u(230), 1, 1, rejected => 'frame CRC mismatch');
    PERFORM pg_temp.record(71, 'flac-erase-2', pg_temp.u(11), pg_temp.u(231), 1, 1, decoded => 'unfinished');
    PERFORM pg_temp.picture(71, 'flac-erase-2', 3, 'cover-231', 1024);
    PERFORM pg_temp.record(72, 'flac-erase-3', pg_temp.u(11), pg_temp.u(231), 1, 1, decoded => 'erased-audio');
    PERFORM pg_temp.picture(72, 'flac-erase-3', 3, 'cover-231', 1024);
    PERFORM pg_temp.stored(73, pg_temp.u(11), 'flac-erase-3', 'flac-art-73', pg_temp.h('cover-231'), 1024);
    -- Another admin's import claims the erased account's FLAC bytes as a picture.
    PERFORM pg_temp.record(78, 'flac-owner', pg_temp.u(11), pg_temp.u(235), 1, 1);
    PERFORM pg_temp.picture(78, 'flac-owner', 3, 'stored-72', 40072);
    IF pg_temp.import(72, 'flac-erase-3', pg_temp.u(11), erased) IS DISTINCT FROM pg_temp.u(1072)
       OR pg_temp.cover(72, 'flac-erase-3', 3) IS NULL THEN
        RAISE EXCEPTION 'the completed import did not publish';
    END IF;
    PERFORM pg_temp.record(74, 'flac-owner', pg_temp.u(11), pg_temp.u(232), 1, 1, decoded => 'erased-audio');
    IF pg_temp.import(74, 'flac-owner', pg_temp.u(11), listener) IS DISTINCT FROM pg_temp.u(1072) THEN
        RAISE EXCEPTION 'another admin''s import did not share the published audio';
    END IF;
    PERFORM pg_temp.record(75, 'flac-member-3', pg_temp.u(14), pg_temp.u(233), 1, 1, rejected => 'truncated stream');
    IF pg_temp.erasure_blocker('flac-erase-0') IS DISTINCT FROM 'ingest_session_reservations_principal_id_fkey'
       OR pg_temp.erasure_blocker('flac-erase-1') IS NOT NULL
       OR pg_temp.erasure_blocker('flac-erase-2') IS NOT NULL
       OR pg_temp.erasure_blocker('flac-erase-3') IS DISTINCT FROM 'ingest_session_reservations_principal_id_fkey'
       OR pg_temp.erasure_blocker('flac-member-3') IS DISTINCT FROM 'storage_library_namespaces_owner_id_fkey' THEN
        RAISE EXCEPTION 'import evidence changed what refuses account erasure';
    END IF;
    -- Without the older blockers, every account goes, with its import evidence.
    IF pg_temp.erased_evidence() = 0 THEN
        RAISE EXCEPTION 'the evidence scan sees nothing before erasure';
    END IF;
    DELETE FROM public.ingest_session_reservations WHERE principal_id = 'flac-erase-0';
    -- Kept, detached from the account: the bound audio still never becomes artwork.
    UPDATE public.ingest_session_reservations SET principal_id = 'flac-owner' WHERE principal_id = 'flac-erase-3';
    DELETE FROM public.storage_library_namespaces WHERE id = pg_temp.u(14);
    DELETE FROM public.users WHERE id IN ('flac-erase-0', 'flac-erase-1', 'flac-erase-2', 'flac-erase-3', 'flac-member-3');
    IF pg_temp.erased_evidence() > 0 THEN
        RAISE EXCEPTION 'erased import evidence lingers';
    END IF;
    IF NOT pg_temp.playable(pg_temp.u(11), erased) OR NOT pg_temp.playable(pg_temp.u(11), listener)
       OR NOT EXISTS (SELECT FROM public.flac_decoded_objects
                      WHERE object_id = pg_temp.u(1072) AND import_id IS NULL AND retired_at IS NULL
                        AND decoded_sha256 = pg_temp.h('pcm-erased-audio'))
       OR NOT EXISTS (SELECT FROM public.flac_import_tracks WHERE track_id = erased)
       OR NOT EXISTS (SELECT FROM public.flac_release_artwork a
                      JOIN public.storage_validated_digest_references r USING (environment_id, library_id, reference_id)
                      WHERE a.release_id = pg_temp.u(231) AND r.object_id = pg_temp.u(1073)) THEN
        RAISE EXCEPTION 'erasure removed published media';
    END IF;
    PERFORM pg_temp.import(78, 'flac-owner', pg_temp.u(11), pg_temp.track(pg_temp.u(235), 1, 1));
    PERFORM pg_temp.refused($$SELECT pg_temp.cover(78, 'flac-owner', 3)$$, '23514');
    -- New imports of the same audio still share the published object.
    PERFORM pg_temp.record(77, 'flac-admin-2', pg_temp.u(11), pg_temp.u(234), 1, 1, decoded => 'erased-audio');
    IF pg_temp.publish_as(77, 'flac-admin-2', pg_temp.track(pg_temp.u(234), 1, 1)) IS DISTINCT FROM pg_temp.u(1072) THEN
        RAISE EXCEPTION 'the published audio stopped being shared after erasure';
    END IF;
END $erasure$;

-- Without grants a role can neither read the evidence nor call the interface.
CREATE ROLE flac_import_bystander NOLOGIN;
SET LOCAL ROLE flac_import_bystander;
DO $grants$
BEGIN
    PERFORM pg_temp.refused('SELECT 1 FROM public.flac_imports', '42501');
    PERFORM pg_temp.refused('SELECT 1 FROM public.flac_decoded_objects', '42501');
    PERFORM pg_temp.refused($$SELECT public.flac_import_publish('flac-owner', 'f1ac0000-0000-4000-8000-000000000101',
        'f1ac0000-0000-4000-8000-000000000001', 'infinity')$$, '42501');
    PERFORM pg_temp.refused($$SELECT public.flac_import_unlink('flac-owner', 'f1ac0000-0000-4000-8000-000000000001',
        'f1ac0000-0000-4000-8000-000000000011', 'f1ac0000-0000-4000-8000-000000000001')$$, '42501');
END $grants$;
RESET ROLE;
ROLLBACK;
