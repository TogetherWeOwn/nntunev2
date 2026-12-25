SET search_path = public, pg_catalog;

-- The checks that earlier migrations added NOT VALID, now confirmed for the rows
-- that were there before. This reads each table once and takes SHARE UPDATE
-- EXCLUSIVE, so members keep reading and writing. It changes no row.
--
-- Rollback: nothing to undo. A row that breaks a check stops this migration, and
-- the checks stay in force for new rows.

ALTER TABLE public.track_request_supporters
    VALIDATE CONSTRAINT track_request_supporters_release_mbid_check,
    VALIDATE CONSTRAINT track_request_supporters_medium_no_check,
    VALIDATE CONSTRAINT track_request_supporters_track_no_check,
    VALIDATE CONSTRAINT track_request_place_whole;

ALTER TABLE public.member_devices
    VALIDATE CONSTRAINT member_devices_queue_check,
    VALIDATE CONSTRAINT member_devices_queue_rev_check;

ALTER TABLE public.device_commands
    VALIDATE CONSTRAINT device_commands_args_check;

ALTER TABLE public.member_playlist_tracks
    VALIDATE CONSTRAINT member_playlist_tracks_release_mbid_check,
    VALIDATE CONSTRAINT member_playlist_tracks_medium_no_check,
    VALIDATE CONSTRAINT member_playlist_tracks_track_no_check,
    VALIDATE CONSTRAINT member_playlist_tracks_place_whole;

ALTER TABLE public.account_taste
    VALIDATE CONSTRAINT account_taste_release_mbid_check,
    VALIDATE CONSTRAINT account_taste_medium_no_check,
    VALIDATE CONSTRAINT account_taste_track_no_check,
    VALIDATE CONSTRAINT account_taste_place_whole;
