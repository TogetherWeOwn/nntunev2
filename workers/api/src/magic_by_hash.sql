SELECT token_hash, user_id, email, issued_at, expires_at, used, return_path
FROM magic_link_tokens WHERE token_hash = $1
