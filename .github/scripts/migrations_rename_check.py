#!/usr/bin/env python3
"""Verify migration rename provenance using pinned Git and complete PR coverage."""
import argparse
import json
import pathlib
import sys

from migration_history import HistoryError, UnappliedRename, api_coverage, read_input, verify
from migration_snapshot import event_metadata, resumed_budget, snapshot_coverage


REVIEWED_UNAPPLIED = {
    (1417703572, "TogetherWeOwn/nntunev2", 1335, "main", "fix/purge-legacy-provider-credentials"): (
        UnappliedRename(
            reviewed_head="10c9e67b73c59efed95c2c693fd2fd1971dbf2e6",
            accepted_base="a61c8c0e3af8f73c308e8577694e6e1d774f97b2",
            old_path="migrations/0051_purge_legacy_provider_credentials.sql",
            new_path="migrations/0052_purge_legacy_provider_credentials.sql",
            sha256="ccd14876ce8ed7379c0a03ad1fb4404f12b32f0d31cb470b6b9f1817c8b0e0ca",
            target="app",
        ),
        UnappliedRename(
            reviewed_head="34e66e1a96605d71b75e22b2ace3baea29383ff8",
            accepted_base="499af8db0b61d416289971b8d39f276fcd61c8d9",
            reviewed_merge="c7d8ebf73749dd629296e7e3e7d59dd0db51a727",
            old_path="migrations/0052_purge_legacy_provider_credentials.sql",
            new_path="migrations/0053_purge_legacy_provider_credentials.sql",
            sha256="ccd14876ce8ed7379c0a03ad1fb4404f12b32f0d31cb470b6b9f1817c8b0e0ca",
            target="app",
        ),
    ),
    (1417703572, "TogetherWeOwn/nntunev2", 3245, "main", "integration/catalogue-fulfilment-verified"): tuple(
        UnappliedRename(
            reviewed_head=reviewed_head,
            accepted_base=accepted_base,
            reviewed_merge=reviewed_merge,
            old_path=f"migrations/{number - 1:04d}_{name}.sql",
            new_path=f"migrations/{number:04d}_{name}.sql",
            sha256=sha256,
            target=target,
        )
        for reviewed_head, accepted_base, reviewed_merge, moved in (
            (
                "599c0da0e9dbd852ec4c632a6736d5c6e7c60360",
                "f9913ac9139a13a0de9d0fcf1f40a64795155831",
                "3c33ca8c2954c73713efc5288f01917dc24ad578",
                (
                    (107, "owner_plans", "app", "02e5e7f6c96c4bee0bc0766373ac9c61587092457fed59369b954d6f6405d2ff"),
                    (109, "ingest_part_receipt", "app", "28c36e9e017e8932061653c0e4690b1ac42580a25e25424313fbff26931d4355"),
                    (110, "flac_import_identity", "app", "c80f2f6d8e068d3ec27d4d432c44a453a2be3af3971666e2d797e61705f713b8"),
                    (112, "mb_release_disambiguation", "mirror", "31ac5155270dcb540f4d18629345485f05f4dc8c7cd256fb3d633dea45f82283"),
                    (113, "mb_release_group_title_prefix", "mirror", "a547212900104feefc58777d10ca54348c47f5d1e344f7d6a78a9766c16b6c05"),
                    (114, "mb_artist_title_indexes", "mirror", "7d338d0428ccd0cc7dcf34d2be67cc9fcddc20827ceb200c827dbde43b05c55b"),
                    (115, "mb_search_album_pair", "mirror", "607d3ec8545f674304dcde8f9fad7772b7d58330dbbee6a4106b3b220638a0b0"),
                    (117, "member_handoffs", "app", "91e063b0e3d1ab7a13fa77ee6ccdf31ea44b4a7ae6379a71d2c0fc0dd701d081"),
                    (119, "mb_title_confirmation", "mirror", "2ad668085b4d65c8c0a2781858be2ac54633b28a45f0f53ec79f3996b2082e84"),
                    (120, "mb_search_edition", "mirror", "944a76d75759a5911350718b546d904590d0492c86df554781e8be32904531ea"),
                    (122, "flac_import_staging", "app", "99246aef023278a75da39bce93988d90253c39b8410b0c4e4bf70b93bb179c12"),
                    (123, "publication_receipts", "app", "5db8e68ae5d6194481f325331c8b90820fbb749b35016e165f3b9c66c1981fa6"),
                ),
            ),
            (
                "8e967f7bcf87a5c3e10b461c4f6045fc67cdfd6f",
                "2a563cd819472da8fa064e746eaab419e713eb64",
                "726598f1873bbf283d4992581ad551f3aeeea43a",
                (
                    (108, "owner_plans", "app", "02e5e7f6c96c4bee0bc0766373ac9c61587092457fed59369b954d6f6405d2ff"),
                    (109, "track_request_release", "app", "70d5d4a3eaef8ea5580baff61a4cfee89af3a1d516404cd7a29a6b9b7a089783"),
                    (110, "ingest_part_receipt", "app", "28c36e9e017e8932061653c0e4690b1ac42580a25e25424313fbff26931d4355"),
                    (111, "flac_import_identity", "app", "c80f2f6d8e068d3ec27d4d432c44a453a2be3af3971666e2d797e61705f713b8"),
                    (112, "member_device_queue", "app", "e8b30b9eb44f62214f9ab9b762776dc98354ff8078d51b36e82951e82946760b"),
                    (113, "mb_release_disambiguation", "mirror", "31ac5155270dcb540f4d18629345485f05f4dc8c7cd256fb3d633dea45f82283"),
                    (114, "mb_release_group_title_prefix", "mirror", "a547212900104feefc58777d10ca54348c47f5d1e344f7d6a78a9766c16b6c05"),
                    (115, "mb_artist_title_indexes", "mirror", "7d338d0428ccd0cc7dcf34d2be67cc9fcddc20827ceb200c827dbde43b05c55b"),
                    (116, "mb_search_album_pair", "mirror", "607d3ec8545f674304dcde8f9fad7772b7d58330dbbee6a4106b3b220638a0b0"),
                    (117, "member_playlist_import", "app", "09f1f2a4d15190821ec7d1d43f9e3e9593c5ebf32c815ecb6e1f082907c5af95"),
                    (118, "member_handoffs", "app", "91e063b0e3d1ab7a13fa77ee6ccdf31ea44b4a7ae6379a71d2c0fc0dd701d081"),
                    (119, "liked_song_edition", "app", "2d885b30c3ba6fbf26431026e053460b34bb85cb0a32995d92655eef203eed77"),
                    (120, "mb_title_confirmation", "mirror", "2ad668085b4d65c8c0a2781858be2ac54633b28a45f0f53ec79f3996b2082e84"),
                    (121, "mb_search_edition", "mirror", "944a76d75759a5911350718b546d904590d0492c86df554781e8be32904531ea"),
                    (122, "track_request_place", "app", "5ae5ac8de0f7522c9fa25663abdcccd6c30988b11d9956a09634ad986e6d724d"),
                    (123, "flac_import_staging", "app", "99246aef023278a75da39bce93988d90253c39b8410b0c4e4bf70b93bb179c12"),
                    (124, "publication_receipts", "app", "5db8e68ae5d6194481f325331c8b90820fbb749b35016e165f3b9c66c1981fa6"),
                    (125, "validate_edition_checks", "app", "5c46565d1c01d958d5edd7ae9b2729cfc8fae6f482bc89d4b63296618b6f17d7"),
                ),
            ),
            (
                "d46d0842a5f631b3c6489626dd184b5a304b0551",
                "89b38e248fe084254232195aef986f04ff0ef083",
                "5cadecfe9c59950b7e4eb04251822408d4f77e87",
                (
                    (109, "owner_plans", "app", "02e5e7f6c96c4bee0bc0766373ac9c61587092457fed59369b954d6f6405d2ff"),
                    (110, "track_request_release", "app", "70d5d4a3eaef8ea5580baff61a4cfee89af3a1d516404cd7a29a6b9b7a089783"),
                    (111, "ingest_part_receipt", "app", "28c36e9e017e8932061653c0e4690b1ac42580a25e25424313fbff26931d4355"),
                    (112, "flac_import_identity", "app", "c80f2f6d8e068d3ec27d4d432c44a453a2be3af3971666e2d797e61705f713b8"),
                    (113, "member_device_queue", "app", "e8b30b9eb44f62214f9ab9b762776dc98354ff8078d51b36e82951e82946760b"),
                    (114, "mb_release_disambiguation", "mirror", "31ac5155270dcb540f4d18629345485f05f4dc8c7cd256fb3d633dea45f82283"),
                    (115, "mb_release_group_title_prefix", "mirror", "a547212900104feefc58777d10ca54348c47f5d1e344f7d6a78a9766c16b6c05"),
                    (116, "mb_artist_title_indexes", "mirror", "7d338d0428ccd0cc7dcf34d2be67cc9fcddc20827ceb200c827dbde43b05c55b"),
                    (117, "mb_search_album_pair", "mirror", "607d3ec8545f674304dcde8f9fad7772b7d58330dbbee6a4106b3b220638a0b0"),
                    (118, "member_playlist_import", "app", "09f1f2a4d15190821ec7d1d43f9e3e9593c5ebf32c815ecb6e1f082907c5af95"),
                    (119, "member_handoffs", "app", "91e063b0e3d1ab7a13fa77ee6ccdf31ea44b4a7ae6379a71d2c0fc0dd701d081"),
                    (120, "liked_song_edition", "app", "2d885b30c3ba6fbf26431026e053460b34bb85cb0a32995d92655eef203eed77"),
                    (121, "mb_title_confirmation", "mirror", "2ad668085b4d65c8c0a2781858be2ac54633b28a45f0f53ec79f3996b2082e84"),
                    (122, "mb_search_edition", "mirror", "944a76d75759a5911350718b546d904590d0492c86df554781e8be32904531ea"),
                    (123, "track_request_place", "app", "5ae5ac8de0f7522c9fa25663abdcccd6c30988b11d9956a09634ad986e6d724d"),
                    (124, "flac_import_staging", "app", "99246aef023278a75da39bce93988d90253c39b8410b0c4e4bf70b93bb179c12"),
                    (125, "publication_receipts", "app", "5db8e68ae5d6194481f325331c8b90820fbb749b35016e165f3b9c66c1981fa6"),
                    (126, "validate_edition_checks", "app", "5c46565d1c01d958d5edd7ae9b2729cfc8fae6f482bc89d4b63296618b6f17d7"),
                ),
            ),
        )
        for number, name, target, sha256 in moved
    ),
    (1417703572, "TogetherWeOwn/nntunev2", 2667, "main", "feat/headless-kofra-playback"): (
        UnappliedRename(
            reviewed_head="b24f723a6d2222ab02d862b0e81f79daf6ef0f88",
            accepted_base="2ffec9d47f55d6c9e98033b5ed7b2fd11604530c",
            reviewed_merge="2fd3a7c2023da96a8f79cdacd6b8039a9b0e79a2",
            old_path="migrations/0071_service_accounts.sql",
            new_path="migrations/0072_service_accounts.sql",
            sha256="e2c3132c645d44c2e9b410026402c2ee6f8fc4eca47a2565ac42de478b05e7b6",
            target="app",
        ),
    ),
    (1417703572, "TogetherWeOwn/nntunev2", 3379, "main", "feat/devices-per-plan-3281"): (
        UnappliedRename(
            reviewed_head="541cd79fb2a05168e01362d86e42563bb2df59cb",
            accepted_base="f9913ac9139a13a0de9d0fcf1f40a64795155831",
            old_path="migrations/0106_member_playback_handoff.sql",
            new_path="migrations/0107_member_playback_handoff.sql",
            sha256="db2179afb5f5b1cd1b28883b8bdf68b312a4a315c6700657def0039e6dee166f",
            target="app",
        ),
    ),
}


def unapplied_policy(expected):
    base, head = expected["base"], expected["head"]
    repo = base["repo"]
    identity = repo["id"], repo["full_name"]
    aliases = {(pin.old_path.removeprefix("migrations/"), pin.sha256)
               for key, pins in REVIEWED_UNAPPLIED.items() if key[:2] == identity for pin in pins}
    key = (*identity, expected["number"], base["ref"], head["ref"])
    pins = REVIEWED_UNAPPLIED.get(key, ()) if repo == head["repo"] else ()
    return {"unapplied": pins, "unapplied_aliases": aliases}


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--root", type=pathlib.Path, default=pathlib.Path.cwd())
    parser.add_argument("--base-sha", required=True)
    parser.add_argument("--head-sha", required=True)
    parser.add_argument("--integration-base", action="store_true")
    parser.add_argument("--files-file", required=True, help="gh api --paginate --slurp files JSON")
    parser.add_argument("--metadata-file", required=True, help="pinned PR metadata JSON")
    parser.add_argument("--event-file", help="require bracketed evidence against the original Actions event")
    parser.add_argument("--validation-output", help="write both pinned history validation outcomes")
    parser.add_argument("--manifest", default="migrations/manifest.toml")
    parser.add_argument("--output", help="write verified chronological edges, never ledger rows")
    args = parser.parse_args(argv)
    outcomes = {"event": {"outcome": "not_run"}, "effective": {"outcome": "not_run"}}
    active_pass = None
    status = 0
    try:
        files_text, metadata_text = read_input(args.files_file), read_input(args.metadata_file)
        manifest_path = args.root / args.manifest
        if not manifest_path.resolve().is_relative_to(args.root.resolve()):
            raise HistoryError("manifest must stay inside the checkout")
        manifest_text = read_input(manifest_path)
        if args.event_file:
            budget = resumed_budget(metadata_text)
            budget.consume(len(files_text.encode()) + len(metadata_text.encode()))
            expected = event_metadata(args.event_file, args.base_sha, args.head_sha,
                                      root=args.root if args.integration_base else None, budget=budget)
            event_base = expected["base"]["sha"]
            effective, coverage = snapshot_coverage(args.root, args.base_sha, args.head_sha,
                                                    files_text, metadata_text, expected, budget)
            for name, base in (("event", event_base), ("effective", effective)):
                outcomes[name].update(base=base, head=args.head_sha)
            policy = unapplied_policy(expected)
            active_pass = "event"
            edges = verify(args.root, event_base, args.head_sha, manifest_text,
                           budget=budget, audit=outcomes["event"], **policy)
            active_pass = "effective"
            verify(args.root, effective, args.head_sha, manifest_text, coverage,
                   budget=budget, audit=outcomes["effective"], **policy)
            budget.remaining(1)
            active_pass = None
        else:
            coverage = api_coverage(files_text, metadata_text, args.base_sha, args.head_sha)
            edges = verify(args.root, args.base_sha, args.head_sha, manifest_text, coverage)
    except (HistoryError, OSError, UnicodeError, RuntimeError) as exc:
        diagnostic = str(exc)[:1024]
        if active_pass:
            outcomes[active_pass]["outcome"] = "failed"
        outcomes["diagnostic"] = diagnostic
        print(f"migrations-staging: {diagnostic}", file=sys.stderr)
        status = 1
    try:
        if args.event_file:
            report = json.dumps(outcomes, sort_keys=True)
            print("migrations-staging: dual history validation " + report)
            if args.validation_output:
                pathlib.Path(args.validation_output).write_text(report + "\n", encoding="utf-8")
        if status:
            return status
        if args.output:
            pathlib.Path(args.output).write_text(json.dumps(edges, indent=2) + "\n", encoding="utf-8")
    except (OSError, UnicodeError) as exc:
        print(f"migrations-staging: {str(exc)[:1024]}", file=sys.stderr)
        return 1
    print("migrations-staging: pinned Git source lineage and applied aliases verified")
    return 0


if __name__ == "__main__":
    sys.exit(main())
