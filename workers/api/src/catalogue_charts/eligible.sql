-- The plays a chart may count, one row per ledger play: long enough to be a
-- listen, not made in a private session, and not by a service account (a bot
-- is not a member, and would count toward the floor). $1 window start (epoch seconds),
-- $2 the fewest seconds streamed.
SELECT l.track_id, l.user_id
FROM public.stream_play_ledger AS l
WHERE l.recorded_at >= $1 AND l.bytes_served > 0 AND l.stream_seconds >= $2
  AND NOT EXISTS (
      SELECT 1 FROM public.private_plays AS private
      WHERE private.user_id = l.user_id AND private.play_key = l.idempotency_key)
  AND NOT EXISTS (
      SELECT 1 FROM public.service_accounts AS bot WHERE bot.user_id = l.user_id)
