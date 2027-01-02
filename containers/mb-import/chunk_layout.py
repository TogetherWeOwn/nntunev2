"""The end of a staged chunk of credits or display titles, for the layouts the mirror has."""


def for_layout(table: str, packed: str, rows: str):
    """While both layouts are at one checkpoint the rows go first, live or not, because replay hands them the overlay
    only when it brings them there. Behind it they wait for that, and get no write while it is live. The checkpoint
    locks keep replay and other loads out, in the order replay takes them. So if an undo passes a chunk that writes the
    overlay alone, replay still cannot bring the rows there before the chunk commits. An undo gives up on
    COMPACT_GRANT_LOCK (staging_replay_deploy.py) after 5 seconds, so a chunk does not take it while the overlay is
    live, only while a switch may be comparing the layouts."""
    return f"""\\.
\\set level false
SELECT to_regclass('mb_pruned.delta_{table}') IS NOT NULL
   AND to_regclass('public.mb_cc0_refresh_state') IS NOT NULL AS paired \\gset
\\if :paired
SELECT FROM public.mb_cc0_refresh_state FOR SHARE;
SELECT FROM mb_pruned.mb_cc0_refresh_state FOR NO KEY UPDATE;
SELECT EXISTS (SELECT FROM public.mb_cc0_refresh_state JOIN mb_pruned.mb_cc0_refresh_state
               USING (sequence, snapshot_sha256)) AS level \\gset
\\if :level
{rows}
\\endif
\\endif
SELECT pg_advisory_xact_lock_shared(392204, 164)
WHERE NOT :'paired' OR to_regclass('mb_pruned.mb_cutover_active') IS NULL;
SELECT to_regclass('mb_pruned.delta_{table}') IS NOT NULL AS packed,
       to_regclass('mb_pruned.mb_cutover_active') IS NOT NULL AS live \\gset
\\if :live
\\elif :packed
SELECT FROM public.mb_cc0_refresh_state FOR SHARE;
\\endif
\\if :packed
SELECT FROM mb_pruned.mb_cc0_refresh_state FOR NO KEY UPDATE;
{packed}
\\endif
\\if :live
\\else
{rows}
\\endif
COMMIT;
""".encode()
