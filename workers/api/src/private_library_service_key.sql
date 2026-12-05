EXISTS (
    SELECT FROM public.native_rest_credentials c
    WHERE c.id = $8 AND c.user_id = $1 AND c.revoked_at IS NULL
      AND c.created_at <= extract(epoch FROM statement_timestamp())
      AND c.expires_at >= extract(epoch FROM statement_timestamp())
      AND $9 = ANY(c.scopes)
) AND EXISTS (SELECT FROM public.service_accounts sa WHERE sa.user_id = $1)
