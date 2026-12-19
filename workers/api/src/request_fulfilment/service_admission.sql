INSERT INTO public.private_library_admissions AS a (invite_id, recipient_id, track_id, accepted_seq, object_id)
SELECT i.id, u.id, s.track_id, s.accepted_seq, s.object_id
FROM public.catalogue_s3_sources s
JOIN public.tracks t ON t.id = s.track_id
JOIN public.track_requests r ON r.target_kind = 'recording' AND r.status = 'open'
  AND r.target_mbid = lower(t.mbid::text)
JOIN public.track_request_supporters q ON q.request_id = r.id
  AND (q.release_mbid IS NULL OR q.release_mbid = t.release_id::text)
  AND (q.medium_no IS NULL OR
       (t.medium_no, t.track_no) = (q.medium_no, q.track_no))
JOIN public.service_accounts sa ON sa.user_id = q.user_id
JOIN public.users u ON u.id = sa.user_id AND u.deleting_at IS NULL
JOIN public.invite_codes i ON i.id = ANY ($3::bigint[]) AND i.redeemed_by = u.id AND i.issued_by = $2
  AND i.kind = 'admin'
  AND i.used AND i.redeemed_at < i.expires_at AND i.revoked_at IS NULL
WHERE s.track_id = $1::text::uuid AND s.source_job_id = $4 AND s.accepted_seq > 0
  AND extract(epoch FROM clock_timestamp()) < $5
ON CONFLICT (invite_id, track_id) DO UPDATE
  SET accepted_seq = EXCLUDED.accepted_seq, object_id = EXCLUDED.object_id
  WHERE a.recipient_id = EXCLUDED.recipient_id AND a.accepted_seq < EXCLUDED.accepted_seq
