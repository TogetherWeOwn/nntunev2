  AND (SELECT allowed FROM access)
  AND extract(epoch FROM statement_timestamp()) < $4
  AND w.environment_id = $6::text::uuid AND w.library_id = $7::text::uuid
  AND n.owner_id IS NULL AND s.accepted_seq > 0
  AND NOT w.quarantined AND w.deleting_at IS NULL AND w.delete_until <= clock_timestamp()
