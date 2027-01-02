-- Disposable loopback coordinator only. Register the application primary from
-- its own connection. Never interpret another cluster's xid8 on the mirror.
CREATE TABLE public.nntune_placement_local_app_v1 (
    publisher text PRIMARY KEY,
    system_id bigint NOT NULL,
    started_at timestamptz NOT NULL,
    app_database name NOT NULL,
    app_oid oid NOT NULL
);

CREATE FUNCTION public.nntune_placement_app_status_v1(who text, xid xid8)
RETURNS text LANGUAGE plpgsql STRICT SET search_path = pg_catalog AS $$
BEGIN
    IF inet_server_addr() = '127.0.0.1' AND NOT pg_is_in_recovery() AND EXISTS (
        SELECT FROM public.nntune_placement_local_app_v1 a
        JOIN pg_database d ON d.datname = a.app_database AND d.oid = a.app_oid
        WHERE a.publisher = who AND a.system_id = (pg_control_system()).system_identifier
          AND a.started_at = pg_postmaster_start_time()
    ) THEN
        RETURN pg_xact_status(xid);
    END IF;
    RETURN NULL;
END $$;

CREATE FUNCTION public.nntune_placement_ready_v2(uuid, text[], xid8[])
RETURNS boolean LANGUAGE sql STRICT SET search_path = pg_catalog AS $$
    SELECT bool_and(coalesce(public.nntune_placement_app_status_v1(p,x)
                             IN ('committed','aborted'), false))
    FROM unnest($2,$3) AS bound(p,x)
$$;

CREATE FUNCTION public.nntune_placement_disconnect_v2(uuid)
RETURNS void LANGUAGE sql RETURN NULL::void;
