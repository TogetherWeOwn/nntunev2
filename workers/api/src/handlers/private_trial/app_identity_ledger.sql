SELECT COALESCE(pg_catalog.json_agg(pg_catalog.json_build_array(file, sha256)), '[]'::json)::text
FROM (
    SELECT CASE WHEN pg_catalog.octet_length(file) <= 256 THEN file END AS file,
           CASE WHEN pg_catalog.octet_length(sha256) = 64 THEN sha256 END AS sha256
    FROM public.schema_migrations
    LIMIT 129
) AS ledger
HAVING NOT pg_catalog.has_table_privilege(current_user, 'public.schema_migrations', 'INSERT,UPDATE,DELETE,TRUNCATE')
   AND NOT pg_catalog.has_any_column_privilege(current_user, 'public.schema_migrations', 'INSERT,UPDATE');
