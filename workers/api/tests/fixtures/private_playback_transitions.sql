-- Change the pinned publication after lease acquisition and before issuance
-- re-reads it. Both writes must roll back when the issuer refuses.
CREATE FUNCTION public.test_private_playback_advance_publication() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    UPDATE public.catalogue_s3_sources SET accepted_seq = accepted_seq + 1
    WHERE track_id = NEW.track_id::uuid;
    RETURN NEW;
END $$;

-- Each refusal is set up independently, leaving the exact bearer unchanged.
CREATE FUNCTION pg_temp.private_playback_state(state text, track text, base_seq bigint) RETURNS void
LANGUAGE plpgsql AS $$
BEGIN
    UPDATE public.invite_codes SET revoked_at = CASE WHEN state IN ('invite', 'open-term') THEN 2 END
        WHERE code_hash = 'synthetic-playback-invite';
    UPDATE public.sessions SET revoked = (state = 'session')
        WHERE user_id = 'catalogue-other';
    UPDATE public.sessions SET rotation_counter = (state = 'rotation')::integer
        WHERE user_id = 'catalogue-other';
    UPDATE public.catalogue_s3_sources
    SET accepted_seq = base_seq + (state = 'revision')::integer
    WHERE track_id = track::uuid;
    DELETE FROM public.plan_assignments WHERE user_id = 'catalogue-other';
    IF state IN ('open-term', 'ended-term') THEN
        INSERT INTO public.plan_assignments (user_id, plan_id, price_cents, assigned_at, ends_at)
        SELECT 'catalogue-other', id, 0, 1, CASE WHEN state = 'ended-term' THEN 2 END
        FROM public.plans WHERE id = 'plus';
    END IF;
    DELETE FROM public.subscriptions WHERE user_id = 'catalogue-other';
    IF state IN ('paid', 'run-out') THEN
        INSERT INTO public.subscriptions (user_id, stripe_subscription_id, stripe_customer_id,
            stripe_subscription_item_id, stripe_price_id, plan_id, status, cancel_at_period_end, paid_through_at)
        VALUES ('catalogue-other', 'sub_playback', 'cus_playback', 'si_playback', 'price_playback', 'plus', 'active',
            TRUE, now() + CASE WHEN state = 'paid' THEN interval '1 day' ELSE interval '-1 day' END);
    END IF;
    IF state = 'race' THEN
        CREATE TRIGGER test_private_playback_revision_race
            AFTER INSERT OR UPDATE ON public.playback_leases FOR EACH ROW
            WHEN (NEW.user_id = 'catalogue-other')
            EXECUTE FUNCTION public.test_private_playback_advance_publication();
    END IF;
    IF state = 'lease' THEN
        DROP TRIGGER test_private_playback_revision_race ON public.playback_leases;
        UPDATE public.playback_leases SET epoch = epoch + 1 WHERE user_id = 'catalogue-other';
    END IF;
END $$;
