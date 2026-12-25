"""The end of a staged chunk of credits or display titles, for the layouts the mirror has."""


def for_layout(table, packed, rows):
    """Write the packed layout where there is one, and the rows unless it is live, so an undo finds them as the switch
    left them. The first lock is the one the switch and an undo take (COMPACT_GRANT_LOCK in staging_replay_deploy.py).
    The others keep replay and other loads out, in the order replay takes them."""
    return f"""\\.
SELECT pg_advisory_xact_lock_shared(392204, 164);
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
