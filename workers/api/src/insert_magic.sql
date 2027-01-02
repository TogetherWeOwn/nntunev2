WITH pruned AS (
    DELETE FROM magic_link_tokens WHERE user_id = $2 AND expires_at <= $4
    AND token_hash IN (
        SELECT token_hash FROM magic_link_tokens
        WHERE user_id = $2 AND expires_at <= $4 FOR UPDATE SKIP LOCKED
    )
)
INSERT INTO magic_link_tokens (token_hash, user_id, email, issued_at, expires_at, used, return_path)
VALUES ($1, $2, $3, $4, $5, FALSE, $6)
