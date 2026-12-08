-- NNTune v2 migration 0082: hide the owner's API-performance probe plays from
-- /v1/me/history.
--
-- A performance job made about 280 one-second test plays (play ids starting
-- `private_browser_`) on the owner's account on 2026-12-08. They fill "recently
-- played" and push real history out of view. This marks them in
-- `private_plays`, the table history already excludes.
--
-- Deliberate one-off exception to 0041's "No retrofit" rule: `private_plays`
-- marks are written when a play is minted, and nothing back-fills older rows.
-- This is a reviewed, bounded data fix, not a new way to mark plays.
--
-- `stream_play_ledger` is not touched, so monthly usage is unchanged. Listen
-- events and play counts never included these plays.
--
-- The owner is found from the matched ledger rows, so no account id appears
-- here. The block refuses (and the deploy fails, recording nothing) unless the
-- matches belong to exactly one user who is an admin, the count is 250-310 and
-- none is already marked. A database whose ledger is empty (a fresh replay)
-- has nothing to hide and passes. Counts, never ids, go to RAISE NOTICE.
--
-- Undo is a later forward migration that deletes the same keys from
-- `private_plays`; this file is never edited once merged.

SET search_path = public, pg_catalog;

DO $$
DECLARE
    matched        bigint;
    owners         bigint;
    owner_id       text;
    owner_role     text;
    owner_ids      text[];
    play_keys      text[];
    already_marked bigint;
    inserted       bigint;
BEGIN
    SELECT count(*), count(DISTINCT m.user_id), min(m.user_id),
           array_agg(m.user_id), array_agg(m.play_key)
      INTO matched, owners, owner_id, owner_ids, play_keys
      FROM (
        SELECT l.user_id, l.idempotency_key AS play_key
        FROM public.stream_play_ledger AS l
        JOIN (VALUES
            (timestamptz '2026-12-08 07:52:30+00', timestamptz '2026-12-08 07:53:20+00'),
            (timestamptz '2026-12-08 08:38:25+00', timestamptz '2026-12-08 08:39:17+00'),
            (timestamptz '2026-12-08 08:53:31+00', timestamptz '2026-12-08 08:54:15+00'),
            (timestamptz '2026-12-08 09:16:31+00', timestamptz '2026-12-08 09:17:11+00'),
            (timestamptz '2026-12-08 09:23:37+00', timestamptz '2026-12-08 09:24:14+00'),
            (timestamptz '2026-12-08 09:32:57+00', timestamptz '2026-12-08 09:33:01+00'),
            (timestamptz '2026-12-08 10:13:44+00', timestamptz '2026-12-08 10:14:22+00'),
            (timestamptz '2026-12-08 10:20:09+00', timestamptz '2026-12-08 10:20:46+00'),
            (timestamptz '2026-12-08 10:27:54+00', timestamptz '2026-12-08 10:27:57+00'),
            (timestamptz '2026-12-08 10:30:56+00', timestamptz '2026-12-08 10:31:36+00'),
            (timestamptz '2026-12-08 15:50:03+00', timestamptz '2026-12-08 15:50:37+00'),
            (timestamptz '2026-12-08 15:54:56+00', timestamptz '2026-12-08 15:55:48+00')
        ) AS w (starts_at, ends_at)
          ON l.recorded_at BETWEEN extract(epoch FROM w.starts_at)::bigint
                               AND extract(epoch FROM w.ends_at)::bigint
        WHERE l.idempotency_key LIKE 'play:%:%:private\_browser\_%'
          AND l.stream_seconds <= 1
      ) AS m;
    SELECT count(*) INTO already_marked
      FROM public.private_plays AS p
      WHERE p.play_key = ANY (play_keys);
    RAISE NOTICE '0082 probe plays: matched=% users=% already_marked=%',
        matched, owners, already_marked;

    IF matched = 0 AND NOT EXISTS (SELECT 1 FROM public.stream_play_ledger) THEN
        RAISE NOTICE '0082 probe plays: ledger is empty, nothing to hide';
        RETURN;
    END IF;

    IF owners <> 1 THEN
        RAISE EXCEPTION '0082 refused: matches belong to % users, expected exactly 1', owners;
    END IF;
    SELECT u.role INTO owner_role FROM public.users AS u WHERE u.id = owner_id;
    IF owner_role IS DISTINCT FROM 'admin' THEN
        RAISE EXCEPTION '0082 refused: the matched user is not an admin';
    END IF;
    IF matched NOT BETWEEN 250 AND 310 THEN
        RAISE EXCEPTION '0082 refused: matched % plays, expected 250-310', matched;
    END IF;
    IF already_marked <> 0 THEN
        RAISE EXCEPTION '0082 refused: % matched plays are already marked', already_marked;
    END IF;

    INSERT INTO public.private_plays (user_id, play_key, marked_at)
    SELECT t.user_id, t.play_key, extract(epoch FROM now())::bigint
    FROM unnest(owner_ids, play_keys) AS t (user_id, play_key)
    ON CONFLICT DO NOTHING;
    GET DIAGNOSTICS inserted = ROW_COUNT;
    RAISE NOTICE '0082 probe plays: marked %', inserted;
END $$;
