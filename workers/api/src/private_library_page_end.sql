  ORDER BY accepted_seq DESC, track_id LIMIT $8
)
SELECT page.*, access.allowed FROM access LEFT JOIN page ON true
ORDER BY page.accepted_seq DESC, page.track_id
