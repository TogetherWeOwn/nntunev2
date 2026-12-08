WITH published AS (
  SELECT s.track_id, s.accepted_seq, s.object_id
  FROM public.tracks t
  JOIN public.catalogue_s3_sources s ON s.track_id = t.id AND s.accepted_seq > 0
  WHERE lower(t.mbid::text) = $1
), eligible AS (
  SELECT i.id AS invite_id, u.id AS recipient_id, p.track_id, p.accepted_seq, p.object_id
  FROM published p
  JOIN public.service_accounts sa ON sa.user_id = $2
  JOIN public.users u ON u.id = sa.user_id AND u.deleting_at IS NULL
  JOIN public.invite_codes i ON i.id = ANY ($3::bigint[]) AND i.redeemed_by = u.id AND i.issued_by = $4
    AND i.kind = 'admin'
    AND i.used AND i.redeemed_at < i.expires_at AND i.revoked_at IS NULL
  WHERE extract(epoch FROM clock_timestamp()) < $5
), admitted AS (
  INSERT INTO public.private_library_admissions AS a (invite_id, recipient_id, track_id, accepted_seq, object_id)
  SELECT invite_id, recipient_id, track_id, accepted_seq, object_id FROM eligible
  ON CONFLICT (invite_id, track_id) DO UPDATE
    SET accepted_seq = EXCLUDED.accepted_seq, object_id = EXCLUDED.object_id
    WHERE a.recipient_id = EXCLUDED.recipient_id AND a.accepted_seq < EXCLUDED.accepted_seq
  RETURNING 1
)
SELECT (SELECT count(*) FROM published) AS published, (SELECT count(*) FROM eligible) AS eligible
