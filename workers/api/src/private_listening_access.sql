SELECT EXISTS (
    SELECT 1 FROM users u WHERE u.id = $1 AND u.deleting_at IS NULL
      AND ((u.id = $2 AND u.role = 'admin') OR (
        NOT EXISTS (
          SELECT 1 FROM plan_assignments a
          WHERE a.user_id = u.id AND a.ends_at <= floor(extract(epoch FROM statement_timestamp()))::bigint
        )
        AND (EXISTS (
          SELECT 1 FROM invite_codes i JOIN users owner ON owner.id = i.issued_by
          WHERE i.id = ANY($3) AND i.kind = 'admin' AND i.issued_by = $2
            AND owner.role = 'admin' AND owner.deleting_at IS NULL
            AND i.code_hash = u.invite_code_hash AND i.email = u.email
            AND i.used AND i.redeemed_by = u.id AND i.redeemed_at IS NOT NULL
            AND i.redeemed_at < i.expires_at AND i.revoked_at IS NULL
        ) AND (u.role = 'admin' OR NOT EXISTS (
          SELECT 1 FROM subscriptions s WHERE s.user_id = u.id AND s.paid_through_at IS NOT NULL
        ) OR EXISTS (
          -- The invite of a member who paid counts while a payment is current, as `resolve_effective_plan` has it.
          SELECT 1 FROM subscriptions s WHERE s.user_id = u.id AND s.plan_id <> 'free' AND (
            (s.status IN ('active', 'past_due') AND s.paid_through_at > statement_timestamp())
            OR (s.status = 'active' AND NOT s.cancel_at_period_end
              AND s.paid_through_at > statement_timestamp() - interval '3 hours')
            OR (s.status = 'past_due' AND s.grace_until > statement_timestamp()
              AND s.paid_through_at > statement_timestamp() - interval '7 days')
          )
        )) OR EXISTS (
          SELECT 1 FROM plan_assignments a WHERE a.user_id = u.id AND a.ends_at IS NULL
        ) OR EXISTS (
          SELECT 1 FROM plan_assignments a
          WHERE a.user_id = u.id AND a.ends_at > floor(extract(epoch FROM statement_timestamp()))::bigint
        ))
      ))
)
