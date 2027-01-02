-- NNTune v2 migration 0109: a connected device's remaining queue.
--
-- Each sync may carry the device's queue from its current entry on, with
-- `queue_rev`, the device's own name for that exact list. Every sync reply
-- returns each device's `queue_rev`, so a device sends its list again only when
-- the stored copy differs, and another device of the same member reads the list
-- by name when it takes playback over ("Play here"). The bound is the longest
-- playlist a member can keep (2000 entries), and a transfer command may now
-- carry that many, so its argument cap rises to the API's member-list body cap.
--
-- Rollback: a build that does not read the new columns ignores them, and the
-- wider check only admits more. Drop the columns in a later forward migration.

SET search_path = public, pg_catalog;

-- A new check would read every row while the table is locked. NOT VALID covers
-- new rows at once; a later migration checks the old ones without that lock.
ALTER TABLE public.member_devices
    ADD COLUMN IF NOT EXISTS queue TEXT[] NULL,
    ADD COLUMN IF NOT EXISTS queue_rev TEXT NULL,
    DROP CONSTRAINT IF EXISTS member_devices_queue_check,
    ADD CONSTRAINT member_devices_queue_check
        CHECK (queue IS NULL OR cardinality(queue) <= 2000) NOT VALID,
    DROP CONSTRAINT IF EXISTS member_devices_queue_rev_check,
    ADD CONSTRAINT member_devices_queue_rev_check
        CHECK (queue_rev IS NULL OR octet_length(queue_rev) BETWEEN 1 AND 64) NOT VALID;

ALTER TABLE public.device_commands
    DROP CONSTRAINT IF EXISTS device_commands_args_check,
    ADD CONSTRAINT device_commands_args_check
        CHECK (jsonb_typeof(args) = 'object' AND octet_length(args::text) <= 327680) NOT VALID;
