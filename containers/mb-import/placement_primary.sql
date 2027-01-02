-- Private loopback coordinator for two disposable primaries. Requires dblink
-- in public on the mirror. The publisher registration comes from the app
-- connection before admission, never from a claim or a discovery query.
CREATE TABLE public.nntune_placement_primary_v1 (
    publisher text PRIMARY KEY CHECK (publisher ~ '^[0-9a-f]{32}$'),
    system_id bigint NOT NULL,
    timeline integer NOT NULL,
    started_at timestamptz NOT NULL,
    app_database name NOT NULL CHECK (app_database::text ~ '^[a-z][a-z0-9_]*$'),
    app_oid oid NOT NULL,
    app_port integer NOT NULL CHECK (app_port BETWEEN 1024 AND 65535)
);

CREATE FUNCTION public.nntune_placement_disconnect_v2(drain uuid)
RETURNS void LANGUAGE plpgsql STRICT SET search_path = pg_catalog AS $$
DECLARE
    link text;
BEGIN
    FOR link IN SELECT name FROM unnest(public.dblink_get_connections()) AS links(name)
                WHERE starts_with(name, 'mb_' || drain || '_')
    LOOP
        PERFORM public.dblink_disconnect(link);
    END LOOP;
END $$;

CREATE FUNCTION public.nntune_placement_ready_v2(drain uuid, publishers text[], xids xid8[])
RETURNS boolean LANGUAGE plpgsql STRICT SET search_path = pg_catalog AS $$
DECLARE
    app record;
    link text;
    batch_size CONSTANT integer := 128;
    first_id integer;
    ready boolean;
BEGIN
    IF inet_server_addr() IS DISTINCT FROM '127.0.0.1'::inet OR pg_is_in_recovery()
       OR current_user::text !~ '^[a-z][a-z0-9_]*$' OR cardinality(xids) = 0
       OR cardinality(xids) <> cardinality(publishers)
       OR EXISTS (SELECT FROM unnest(xids) x WHERE x IS NULL OR x < '3'::xid8) THEN
        RAISE EXCEPTION 'invalid placement lookup';
    END IF;

    -- Pin the routes for this drain, without locking publication claims.
    PERFORM FROM public.nntune_placement_primary_v1 WHERE publisher = ANY(publishers)
        ORDER BY publisher FOR SHARE;
    FOR app IN
        SELECT a.system_id, a.timeline, a.started_at, a.app_database, a.app_oid, a.app_port,
               array_agg(b.who::uuid ORDER BY b.n) AS environments,
               array_agg(b.xid ORDER BY b.n) AS transactions
        FROM unnest(publishers, xids) WITH ORDINALITY AS b(who,xid,n)
        LEFT JOIN public.nntune_placement_primary_v1 a ON a.publisher=b.who
        GROUP BY a.system_id, a.timeline, a.started_at, a.app_database, a.app_oid, a.app_port
    LOOP
        IF app.system_id IS NULL OR app.system_id = (pg_control_system()).system_identifier
           OR app.app_port = inet_server_port() THEN
            RAISE EXCEPTION 'application transaction outcome unverified';
        END IF;
        -- Loopback has one primary per port. Conflicting pins on that port
        -- must fail the identity check on the same connection.
        link := 'mb_' || drain || '_' || app.app_port;
        IF NOT (link = ANY(coalesce(public.dblink_get_connections(), ARRAY[]::text[]))) THEN
            PERFORM public.dblink_connect(link,
                format('hostaddr=127.0.0.1 port=%s dbname=%s user=%s connect_timeout=2 '
                       'options=''-csearch_path=pg_catalog -cdefault_transaction_read_only=on '
                       '-clock_timeout=250 -cstatement_timeout=2000 -cidle_session_timeout=5000''',
                       app.app_port, app.app_database, current_user));
        END IF;

        -- Reuse only the transport. Every batch gets a new read-only transaction
        -- and verifies its primary and publisher identities in the status query.
        FOR first_id IN 1..cardinality(app.transactions) BY batch_size LOOP
            SELECT result.ok INTO STRICT ready FROM public.dblink(link, format($read$
                SELECT CASE WHEN NOT pg_is_in_recovery()
                    AND current_setting('transaction_read_only') = 'on'
                    AND (pg_control_system()).system_identifier = %L::bigint
                    AND (pg_control_checkpoint()).timeline_id = %L::integer
                    AND extract(epoch FROM pg_postmaster_start_time()) = %L::numeric
                    AND current_database() = %L AND inet_server_port() = %L::integer
                    AND (SELECT oid FROM pg_database WHERE datname=current_database()) = %L::oid
                    AND NOT EXISTS (
                        SELECT FROM unnest(%L::uuid[]) AS expected(id)
                        WHERE NOT EXISTS (SELECT FROM public.storage_environments e WHERE e.id=expected.id)
                    )
                    THEN (SELECT bool_and(coalesce(pg_xact_status(x) IN ('committed','aborted'), false))
                          FROM unnest(%L::xid8[]) x) END
            $read$, app.system_id, app.timeline, extract(epoch FROM app.started_at),
                     app.app_database, app.app_port, app.app_oid,
                     app.environments[first_id:first_id+batch_size-1],
                     app.transactions[first_id:first_id+batch_size-1]))
            AS result(ok boolean);
            IF ready IS NULL THEN
                RAISE EXCEPTION 'application transaction outcome unverified';
            END IF;
            IF NOT ready THEN RETURN false; END IF;
        END LOOP;
    END LOOP;
    RETURN true;
END $$;
