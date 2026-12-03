-- Read-only mirror storage report. Run it before and after a schema
-- change with the observer role:
--   psql -X -v ON_ERROR_STOP=1 -A -F '|' -f mirror-size.sql
-- It prints one row per public.mb_* table and index, then the database
-- total. Sizes are bytes on disk, including any bloat.
BEGIN READ ONLY;
SELECT 'table' AS kind, c.relname AS name,
       pg_catalog.pg_table_size(c.oid) AS heap_bytes,
       pg_catalog.pg_indexes_size(c.oid) AS index_bytes,
       pg_catalog.pg_total_relation_size(c.oid) AS total_bytes,
       c.reltuples::bigint AS estimated_rows
FROM pg_catalog.pg_class c
JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
WHERE n.nspname = 'public' AND c.relkind IN ('r', 'p') AND c.relname LIKE 'mb\_%'
UNION ALL
SELECT 'index', i.relname, NULL, pg_catalog.pg_relation_size(i.oid), NULL, NULL
FROM pg_catalog.pg_index x
JOIN pg_catalog.pg_class i ON i.oid = x.indexrelid
JOIN pg_catalog.pg_class c ON c.oid = x.indrelid
JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
WHERE n.nspname = 'public' AND c.relname LIKE 'mb\_%'
UNION ALL
SELECT 'database', pg_catalog.current_database(), NULL, NULL,
       pg_catalog.pg_database_size(pg_catalog.current_database()), NULL
ORDER BY 1 DESC, 5 DESC NULLS LAST, 4 DESC NULLS LAST, 2;
COMMIT;
