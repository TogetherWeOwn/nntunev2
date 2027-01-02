-- A stand-in for the storage owner's pending interface, installed only where
-- it is missing: the two views of the shared catalogue that request
-- fulfilment's writer reads new imports through. Each has the columns that
-- interface names, over rows in ownerless libraries only. The harness grants
-- them; this file grants nothing.
CREATE VIEW public.request_fulfilment_references AS
SELECT i.environment_id, i.library_id, i.release_id, i.medium_no, i.track_no, i.decoded_sha256,
       i.sample_rate, i.bits_per_sample, i.channel_count, i.channel_mask, i.sample_count, i.recording_id
FROM public.flac_imports i
JOIN public.storage_library_namespaces n ON (n.environment_id, n.id) = (i.environment_id, i.library_id)
WHERE n.owner_id IS NULL AND i.rejected_reason IS NULL AND jsonb_typeof(i.metadata -> 'reference') = 'object'
  AND NOT EXISTS (SELECT FROM public.flac_imports w
                  WHERE (w.environment_id, w.library_id, w.release_id, w.medium_no, w.track_no)
                      = (i.environment_id, i.library_id, i.release_id, i.medium_no, i.track_no)
                    AND w.rejected_reason IS NULL
                    AND w.metadata -> 'reference' -> 'withdraws' ? i.import_id::text);

CREATE VIEW public.request_fulfilment_decoded AS
SELECT d.object_id, d.decoded_sha256, d.sample_rate, d.bits_per_sample, d.channel_count, d.channel_mask,
       d.sample_count, d.retired_at
FROM public.flac_decoded_objects d
JOIN public.storage_library_namespaces n ON (n.environment_id, n.id) = (d.environment_id, d.library_id)
WHERE n.owner_id IS NULL;
