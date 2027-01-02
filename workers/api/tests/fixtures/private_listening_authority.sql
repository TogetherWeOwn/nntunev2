INSERT INTO users (id, email, created_at, role, invite_code_hash) VALUES
    ('private-owner', 'private-owner@example.test', 100, 'admin', NULL),
    ('private-friend', 'private-friend@example.test', 100, 'member', 'private-fixture'),
    ('private-other', 'private-other@example.test', 100, 'admin', 'private-fixture');

INSERT INTO invite_codes (code_hash, used, created_at, issued_by, kind, email, expires_at, redeemed_by, redeemed_at)
VALUES ('private-fixture', TRUE, 100, 'private-owner', 'admin', 'private-friend@example.test', 200, 'private-friend', 199);

DO $$
DECLARE
    listed bigint[] := ARRAY[(SELECT id FROM invite_codes WHERE code_hash = 'private-fixture')];
    access_user text := 'private-friend';
    owner_user text := 'private-owner';
    fixture_window bigint;
BEGIN
    IF NOT pg_temp.private_listening_access(owner_user, owner_user, listed)
       OR NOT pg_temp.private_listening_access(access_user, owner_user, listed) THEN
        RAISE EXCEPTION 'owner or redeemed invite was refused';
    END IF;
    IF pg_temp.private_listening_access('private-other', owner_user, listed)
       OR pg_temp.private_listening_access(access_user, 'private-other', listed)
       OR pg_temp.private_listening_access(access_user, owner_user, ARRAY[]::bigint[]) THEN
        RAISE EXCEPTION 'wrong account, wrong owner or removed ID was admitted';
    END IF;
    UPDATE users SET invite_code_hash = NULL WHERE id = access_user;
    IF pg_temp.private_listening_access(access_user, owner_user, listed) THEN
        RAISE EXCEPTION 'invite without enrollment provenance was admitted';
    END IF;
    UPDATE users SET invite_code_hash = 'private-fixture' WHERE id = access_user;
    UPDATE users SET deleting_at = now() WHERE id = access_user;
    IF pg_temp.private_listening_access(access_user, owner_user, listed) THEN
        RAISE EXCEPTION 'deleting account was admitted';
    END IF;
    UPDATE users SET deleting_at = NULL WHERE id = access_user;
    UPDATE users SET role = 'member' WHERE id = owner_user;
    IF pg_temp.private_listening_access(owner_user, owner_user, listed)
       OR pg_temp.private_listening_access(access_user, owner_user, listed) THEN
        RAISE EXCEPTION 'demoted issuer retained cohort authority';
    END IF;
    UPDATE users SET role = 'admin' WHERE id = owner_user;
    INSERT INTO invite_windows (starts_at, ends_at) VALUES (100, 200) RETURNING id INTO fixture_window;
    UPDATE invite_codes SET kind = 'member', window_id = fixture_window WHERE id = listed[1];
    IF pg_temp.private_listening_access(access_user, owner_user, listed) THEN
        RAISE EXCEPTION 'scheduled member invite was admitted to the private cohort';
    END IF;
END $$;

-- Owner-assigned terms (plan_assignments): an active term admits a member with
-- no invite; an ended term refuses even an invite-listed member, and refuses
-- only that member.
INSERT INTO users (id, email, created_at, role, invite_code_hash) VALUES
    ('private-listed', 'private-listed@example.test', 100, 'member', 'private-term-fixture'),
    ('private-term-a', 'private-term-a@example.test', 100, 'member', NULL),
    ('private-term-b', 'private-term-b@example.test', 100, 'member', NULL);
INSERT INTO invite_codes (code_hash, used, created_at, issued_by, kind, email, expires_at, redeemed_by, redeemed_at)
VALUES ('private-term-fixture', TRUE, 100, 'private-owner', 'admin', 'private-listed@example.test', 200, 'private-listed', 199);
INSERT INTO plans (id, price_cents, stream_hours_month, max_concurrent_streams)
VALUES ('private-term-plan', 0, 10, 1);

DO $$
DECLARE
    listed bigint[] := ARRAY[(SELECT id FROM invite_codes WHERE code_hash = 'private-term-fixture')];
    owner_user text := 'private-owner';
    soon bigint := floor(extract(epoch FROM now()))::bigint + 3600;
    gone bigint := floor(extract(epoch FROM now()))::bigint - 3600;
BEGIN
    IF NOT pg_temp.private_listening_access('private-listed', owner_user, listed)
       OR pg_temp.private_listening_access('private-term-a', owner_user, listed) THEN
        RAISE EXCEPTION 'invite listing alone must admit only the listed member';
    END IF;
    INSERT INTO plan_assignments (user_id, plan_id, price_cents, assigned_at, ends_at) VALUES
        ('private-term-a', 'private-term-plan', 0, 100, NULL),
        ('private-term-b', 'private-term-plan', 0, 100, soon);
    IF NOT pg_temp.private_listening_access('private-term-a', owner_user, ARRAY[]::bigint[])
       OR NOT pg_temp.private_listening_access('private-term-b', owner_user, ARRAY[]::bigint[]) THEN
        RAISE EXCEPTION 'an active assigned term (open or dated) must admit without an invite';
    END IF;
    INSERT INTO plan_assignments (user_id, plan_id, price_cents, assigned_at, ends_at)
    VALUES ('private-listed', 'private-term-plan', 0, 100, gone);
    IF pg_temp.private_listening_access('private-listed', owner_user, listed) THEN
        RAISE EXCEPTION 'an ended term must refuse an invite-listed member';
    END IF;
    IF NOT pg_temp.private_listening_access('private-term-a', owner_user, listed)
       OR NOT pg_temp.private_listening_access('private-term-b', owner_user, listed) THEN
        RAISE EXCEPTION 'ending one member''s term must not refuse another assigned member';
    END IF;
    UPDATE plan_assignments SET ends_at = gone WHERE user_id = 'private-term-b';
    IF pg_temp.private_listening_access('private-term-b', owner_user, ARRAY[]::bigint[])
       OR NOT pg_temp.private_listening_access('private-term-a', owner_user, ARRAY[]::bigint[]) THEN
        RAISE EXCEPTION 'a term whose end passed must refuse, an open term must not';
    END IF;
    UPDATE plans SET enabled = FALSE WHERE id = 'private-term-plan';
    IF NOT pg_temp.private_listening_access('private-term-a', owner_user, ARRAY[]::bigint[]) THEN
        RAISE EXCEPTION 'a disabled plan must not end an active term';
    END IF;
END $$;
