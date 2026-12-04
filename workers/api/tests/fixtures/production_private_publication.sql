DO $check$
DECLARE
    object_name regclass;
BEGIN
    FOREACH object_name IN ARRAY ARRAY[
        'public.storage_s3_locator_intents'::regclass,
        'public.catalogue_s3_sources'::regclass,
        'public.private_library_admissions'::regclass
    ] LOOP
        IF NOT has_table_privilege('nntune_launch_runtime', object_name, 'SELECT')
           OR has_any_column_privilege('nntune_launch_runtime', object_name, 'INSERT, UPDATE, REFERENCES')
           OR has_table_privilege('nntune_launch_runtime', object_name, 'DELETE, TRUNCATE, TRIGGER')
           OR has_table_privilege('publication_fixture_bystander', object_name, 'SELECT, INSERT, UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER') THEN
            RAISE EXCEPTION 'Unexpected private publication privileges on %', object_name;
        END IF;
    END LOOP;
    IF has_column_privilege('nntune_launch_runtime', 'public.service_accounts', 'user_id', 'UPDATE')
       OR has_column_privilege('nntune_launch_runtime', 'public.service_accounts', 'max_concurrent_streams', 'UPDATE')
       OR has_any_column_privilege('nntune_launch_runtime', 'public.service_accounts', 'INSERT, REFERENCES')
       OR has_table_privilege('nntune_launch_runtime', 'public.service_accounts', 'DELETE, TRUNCATE, TRIGGER')
       OR has_any_column_privilege('publication_fixture_bystander', 'public.service_accounts', 'SELECT, INSERT, UPDATE, REFERENCES')
       OR has_any_column_privilege('publication_fixture_column_only', 'public.service_accounts', 'SELECT, INSERT, UPDATE, REFERENCES')
       OR has_table_privilege('publication_fixture_bystander', 'public.service_accounts', 'DELETE, TRUNCATE, TRIGGER') THEN
        RAISE EXCEPTION 'Runtime can change a service account plan';
    END IF;
END
$check$;

SET ROLE nntune_launch_runtime;
SELECT max_concurrent_streams FROM public.service_accounts WHERE user_id = 'synthetic-service' FOR SHARE;
SELECT 1 FROM public.private_library_admissions a
JOIN public.catalogue_s3_sources s USING (track_id, accepted_seq, object_id)
JOIN public.storage_s3_locator_intents l USING (object_id)
LIMIT 1;
RESET ROLE;
