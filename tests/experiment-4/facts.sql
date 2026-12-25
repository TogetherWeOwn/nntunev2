-- One line per fact about the imported mirror. Two imports match when these lines match.
-- Rows: a count and an order-independent hash of every column except created_at-style clocks.
SET TIME ZONE 'UTC';
\pset footer off
SELECT format('SELECT %L, count(*), coalesce(sum((''x''||left(md5(%s),16))::bit(64)::bigint::numeric),0) FROM %I t;',
              'rows ' || c.relname,
              CASE c.relname
                WHEN 'mb_import_dlq' THEN 'concat_ws(''|'',table_name,dump_id,line_no,reason,raw_line)'
                WHEN 'mb_import_cursor' THEN 'concat_ws(''|'',table_name,dump_id,lines_done)'
                ELSE 't::text' END, c.relname)
FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
WHERE n.nspname = 'public' AND c.relkind = 'r' AND c.relname LIKE 'mb\_%'
  AND c.relname NOT IN ('mb_import_state', 'mb_replication_packet')
ORDER BY c.relname \gexec
-- Relationships: for every foreign key, how many rows point at a parent, and how many point at nothing.
SELECT format('SELECT %L, count(*) FILTER (WHERE p.%I IS NOT NULL), count(*) FILTER (WHERE p.%I IS NULL AND c.%I IS NOT NULL) FROM %s c LEFT JOIN %s p ON p.%I = c.%I;',
              'link ' || con.conrelid::regclass || '.' || ca.attname || ' -> ' || con.confrelid::regclass,
              pa.attname, pa.attname, ca.attname, con.conrelid::regclass, con.confrelid::regclass, pa.attname, ca.attname)
FROM pg_constraint con
JOIN pg_attribute ca ON ca.attrelid = con.conrelid AND ca.attnum = con.conkey[1]
JOIN pg_attribute pa ON pa.attrelid = con.confrelid AND pa.attnum = con.confkey[1]
WHERE con.contype = 'f' AND cardinality(con.conkey) = 1 AND con.connamespace = 'public'::regnamespace
ORDER BY con.conrelid::regclass::text, ca.attname \gexec
SELECT 'dead letters', table_name, reason, count(*) FROM mb_import_dlq GROUP BY 2, 3 ORDER BY 2, 3;
