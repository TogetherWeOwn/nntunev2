import contextlib
import copy
import io
import json
import os
import sys
import tempfile
import unittest
from typing import Protocol, TypedDict, cast
from unittest import mock

sys.path.insert(0, os.path.dirname(__file__))
import production_worker_state as state
import test_production_launch_config as rendered

SWITCH = "REQUEST_FULFILMENT_PRODUCTION_ENABLED"
READ_TOKEN = "PRODUCTION_ACTIONS_ENVIRONMENTS_READ_TOKEN"
FIXTURE = {"MUSIC_P1_PRODUCTION_FIXTURE_ENABLED": "true"}
WRITER_DB = "f" * 32
PLACEMENT = {"PRODUCTION_MB_PLACEMENT_HYPERDRIVE_ID": "9" * 32, "REQUEST_FULFILMENT_PRODUCTION_IMPORTS": "true"}
IMPORTS = PLACEMENT | {"REQUEST_FULFILMENT_PRODUCTION_START_IMPORTS": "true"}
RECORD = {"PRODUCTION_SOURCE_RECORD_HYPERDRIVE_ID": "7" * 32}


class LaunchConfig(Protocol):
    def stream_config(self, env: dict[str, str]) -> state.WorkerConfig: ...
    def api_config(self, env: dict[str, str], *, verified_hyperdrive_ids: list[str]) -> state.WorkerConfig: ...


def api_config(switch: str, **extra: str) -> state.WorkerConfig:
    """The API config the production renderer makes for this switch value."""
    env = rendered.BASE | rendered.KOFRA | rendered.PLAYBACK | rendered.PLAYBACK_SECRETS | {
        "PROGRAMMATIC_INGEST_PRODUCTION_ENABLED": "true",
        "PRIVATE_PLAYBACK_PRODUCTION_ENABLED": "true",
        "PRODUCTION_MB_HYPERDRIVE_ID": rendered.MB_DB,
        "PRODUCTION_PROGRAMMATIC_INGEST_AUTH_DB_ID": "d" * 32,
        "PRODUCTION_PROGRAMMATIC_INGEST_WRITER_DB_ID": "e" * 32,
        "PRODUCTION_REQUEST_FULFILMENT_DB_ID": WRITER_DB,
        "SERVICE_ACCOUNT_MONTHLY_REQUESTS": "-1",
        SWITCH: switch} | extra
    writer = [WRITER_DB] if switch == "true" or extra.items() >= FIXTURE.items() else []
    if switch == "true" and "PRODUCTION_MB_PLACEMENT_HYPERDRIVE_ID" in extra:
        writer.append(extra["PRODUCTION_MB_PLACEMENT_HYPERDRIVE_ID"])
    return cast(LaunchConfig, rendered.launch).api_config(
        env, verified_hyperdrive_ids=[rendered.APP_DB, rendered.MB_DB, "d" * 32, "e" * 32, *writer,
                                      *(id for name, id in extra.items() if name in RECORD)])


class EnvironmentReply(TypedDict, total=False):
    production_value: object
    status: int
    token: str | None
    response_body: bytes


def worker(secrets: list[str], **plain: str) -> state.WorkerSettings:
    return {"result": {"bindings": [{"name": n, "type": "secret_text"} for n in secrets]
                       + [{"name": n, "type": "plain_text", "text": v} for n, v in plain.items()]}}


class WorkerStateTests(unittest.TestCase):
    def setUp(self):
        self.before = state.live_state(lambda w: worker(["ROOT_KEY", "GRANT"], BUILD_SHA="old", FLAG="1"))

    def test_a_dropped_live_var_is_refused_and_a_new_one_is_not(self):
        self.assertEqual(state.dropped_vars(self.before, "nntune-api", {"BUILD_SHA": "n", "NEW": "1"}), ["FLAG"])
        self.assertEqual(state.dropped_vars(self.before, "nntune-api", {"BUILD_SHA": "n", "FLAG": "0"}), [])

    def test_switching_artwork_off_may_withdraw_its_vars(self):
        live = state.live_state(lambda w: worker(["ROOT_KEY"], BUILD_SHA="old", ART_ENABLED="1", ART_PUBLIC_ORIGIN="https://x"))
        self.assertEqual(state.dropped_vars(live, "nntune-api", {"BUILD_SHA": "n"}), [])

    def test_the_first_byte_switch_may_be_withdrawn_but_other_playback_vars_may_not(self):
        live = state.live_state(lambda w: worker(["ROOT_KEY"], BUILD_SHA="old", PRIVATE_PLAYBACK_PIPELINED_FIRST_BYTE="true",
                                                 PRIVATE_PLAYBACK_ENABLED="true"))
        self.assertEqual(state.dropped_vars(live, "nntune-stream", {"BUILD_SHA": "n"}), ["PRIVATE_PLAYBACK_ENABLED"])

    def check(
        self, live: dict[str, str], config: state.WorkerConfig, switch: str | None, worker: str = "nntune-api", *,
        production_value: object = None, status: int = 200, token: str | None = "test-token",
        response_body: bytes | None = None,
    ) -> str:
        """What the deploy's check prints when it passes, or why it refuses."""
        printed = io.StringIO()
        with tempfile.TemporaryDirectory() as directory:
            paths = [os.path.join(directory, name) for name in ("state.json", "config.json")]
            snapshot: dict[str, state.WorkerState] = {worker: {"vars": live, "secrets": []}}
            for path, value in zip(paths, (snapshot, config)):
                with open(path, "w", encoding="utf-8") as output:
                    json.dump(value, output)
            response = mock.Mock(
                status=status,
                read=mock.Mock(return_value=response_body if response_body is not None
                               else json.dumps({"name": SWITCH, "value": production_value}).encode()),
            )
            connection = mock.Mock(getresponse=mock.Mock(return_value=response))
            with (mock.patch.dict(os.environ), contextlib.redirect_stdout(printed),
                  mock.patch("http.client.HTTPSConnection", return_value=connection)):
                os.environ["DEPLOY_SHA"] = rendered.BASE["DEPLOY_SHA"]
                os.environ.pop(SWITCH, None)
                if switch is not None:
                    os.environ[SWITCH] = switch
                os.environ.pop(READ_TOKEN, None)
                if token is not None:
                    os.environ[READ_TOKEN] = token
                try:
                    state.main(["check", paths[0], worker, paths[1]])
                except SystemExit as refused:
                    return str(refused)
        return printed.getvalue()

    def test_a_requested_fulfilment_shutdown_removes_all_its_vars_and_can_be_undone(self):
        on, off = api_config("true"), api_config("false")
        every = "MUSIC_SOURCE_MAX_CONCURRENT_JOBS, REQUEST_FULFILMENT_ENABLED, REQUEST_FULFILMENT_SOURCE_AUDIO"
        goes = "Request fulfilment goes off with this deploy, which removes "
        self.assertEqual(self.check(on["vars"], off, "false", production_value="false"),
                         f"{goes}{every}, SERVICE_ACCOUNT_MONTHLY_REQUESTS\n")
        no_quota = api_config("true", SERVICE_ACCOUNT_MONTHLY_REQUESTS="")
        self.assertEqual(self.check(no_quota["vars"], off, "false", production_value="false"), f"{goes}{every}\n")
        for live, config, switch in ((off, off, "false"), (off, on, "true"), (on, on, "true"), (off, off, "")):
            self.assertEqual(self.check(live["vars"], config, switch), "")

    def test_a_fulfilment_shutdown_also_ends_new_imports_left_on(self):
        on, off = api_config("true", **IMPORTS), api_config("false", **IMPORTS)
        self.assertEqual(off, api_config("false"))
        self.assertIn("removes MUSIC_SOURCE_MAX_CONCURRENT_JOBS, REQUEST_FULFILMENT_ENABLED, "
                      "REQUEST_FULFILMENT_SOURCE_AUDIO, REQUEST_FULFILMENT_START_IMPORTS, SERVICE_ACCOUNT_MONTHLY_REQUESTS",
                      self.check(on["vars"], off, "false", production_value="false"))
        self.assertEqual(self.check(off["vars"], on, "true"), "")

    def test_new_imports_pause_without_a_shutdown_but_take_no_other_var_with_them(self):
        on, paused = api_config("true", **IMPORTS), api_config("true", **PLACEMENT)
        self.assertEqual(self.check(on["vars"], paused, "true"), "")
        with mock.patch.dict(os.environ, {"REQUEST_FULFILMENT_PRODUCTION_START_IMPORTS": "true"}):
            self.assertIn("would drop live vars: REQUEST_FULFILMENT_START_IMPORTS",
                          self.check(on["vars"], paused, "true"))
        self.assertIn("would drop live vars: REQUEST_FULFILMENT_START_IMPORTS",
                      self.check(on["vars"], paused, "true", "nntune-stream"))
        self.assertIn("would drop live vars: FLAG", self.check(on["vars"] | {"FLAG": "1"}, paused, "true"))

    def test_check_binds_the_rendered_worker_and_build_even_on_shutdown(self):
        on, off = api_config("true"), api_config("false")
        stream = cast(LaunchConfig, rendered.launch).stream_config(rendered.BASE)
        self.assertEqual(self.check(stream["vars"], stream, "false", worker="nntune-stream"), "")
        for config in (off, on):
            for name in (None, "nntune-stream"):
                wrong = config.copy()
                if name is None:
                    del wrong["name"]
                else:
                    wrong["name"] = name
                self.assertIn("Worker name does not match", self.check(on["vars"], wrong, "false"))
            stale = config | {"vars": config["vars"] | {"BUILD_SHA": "b" * 40}}
            self.assertIn("build does not match", self.check(on["vars"], stale, "false"))

    def test_a_fulfilment_shutdown_leaves_the_music_fixture_its_shared_var(self):
        on, fixture = api_config("true"), api_config("false", **FIXTURE)
        self.assertEqual(fixture["vars"]["REQUEST_FULFILMENT_SOURCE_AUDIO"], "1")
        passed = self.check(on["vars"], fixture, "false", production_value="false")
        self.assertIn("goes off", passed)
        self.assertNotIn("SOURCE_AUDIO", passed)
        del fixture["vars"]["REQUEST_FULFILMENT_SOURCE_AUDIO"]
        self.assertIn("would drop live vars", self.check(on["vars"], fixture, "false", production_value="false"))
        # Fulfilment is already off here, so losing the fixture's own vars is no shutdown.
        self.assertIn("would drop live vars: MUSIC_P1_FIXTURE_ENABLED, REQUEST_FULFILMENT_SOURCE_AUDIO",
                      self.check(api_config("false", **FIXTURE)["vars"], api_config("false"), "false"))

    def test_with_the_record_of_starts_a_shutdown_keeps_the_cron(self):
        on, off = api_config("true", **RECORD), api_config("false", **RECORD)
        self.assertIn("goes off", self.check(on["vars"], off, "false", production_value="false"))
        triggers: tuple[dict[str, list[str]], ...] = ({"crons": []}, {})
        for crons in triggers:
            with self.subTest(crons):
                disabled = off.copy()
                disabled["triggers"] = crons
                self.assertIn("would drop live vars",
                              self.check(on["vars"], disabled, "false", production_value="false"))
        self.assertIn("would drop live vars", self.check(on["vars"], off, ""))

    def test_fulfilment_vars_lost_any_other_way_are_refused(self):
        on, off = api_config("true", **IMPORTS), api_config("false")

        def keeping(name: str) -> state.WorkerConfig:
            config = copy.deepcopy(off)
            config["vars"][name] = on["vars"][name]
            return config

        with_cron = copy.deepcopy(off)
        with_cron["triggers"] = on.get("triggers", {})
        without_cron_setting = copy.deepcopy(off)
        del without_cron_setting["triggers"]
        with_writer = copy.deepcopy(off)
        placement = [b for b in on.get("hyperdrive", []) if b["binding"] == "MB_PLACEMENT_DB"]
        with_writer["hyperdrive"] = [b for b in on.get("hyperdrive", []) if b not in placement]
        with_placement = copy.deepcopy(off)
        with_placement["hyperdrive"] = off.get("hyperdrive", []) + placement
        refused: dict[str, tuple[state.WorkerConfig, str | None]] = {
            "the variable is missing": (off, None),
            "the variable is empty": (off, ""),
            "the variable still says on": (off, "true"),
            "the variable is not exactly false": (off, "False"),
            "the cron still runs": (with_cron, "false"),
            "the config leaves the live cron alone": (without_cron_setting, "false"),
            "the catalogue writer stays bound": (with_writer, "false"),
            "the placement coordinator stays bound": (with_placement, "false"),
            **{f"{name} stays": (keeping(name), "false") for name in state.FULFILMENT_VARS},
        }
        for reason, (config, switch) in refused.items():
            with self.subTest(reason):
                self.assertIn("would drop live vars", self.check(on["vars"], config, switch, production_value="false"))
        self.assertIn("nntune-stream config would drop live vars",
                      self.check(on["vars"], off, "false", worker="nntune-stream"))
        self.assertEqual(self.check(on["vars"] | {"FLAG": "1"}, off, "false"),
                         "The nntune-api config would drop live vars: FLAG")

    def test_a_resolved_false_cannot_pause_fulfilment_without_production_environment_confirmation(self):
        on, off = api_config("true"), api_config("false")
        unconfirmed: list[EnvironmentReply] = [
            {"production_value": "true"},  # A conflicting repository false.
            {"status": 404},  # The Environment copy was deleted or could not be read.
            {"status": 403},
            {"production_value": "False"},
            {"production_value": False},
            {"production_value": "false", "token": None},
            {"response_body": b'{"value":"false"}'},
            {"response_body": b'{"name":"ANOTHER_VARIABLE","value":"false"}'},
            {"response_body": b"not-json"},
        ]
        for reply in unconfirmed:
            with self.subTest(reply=reply):
                self.assertIn("GitHub did not confirm", self.check(on["vars"], off, "false", **reply))
        # A conflicting repository true still renders the feature on.
        self.assertEqual(self.check(on["vars"], on, "true", production_value="false"), "")

    def test_pause_authorization_reads_only_the_production_environment_endpoint(self):
        response = mock.Mock(status=200, read=mock.Mock(return_value=json.dumps({"name": SWITCH, "value": "false"}).encode()))
        get_response = mock.Mock(return_value=response)
        request = mock.Mock()
        connection = mock.Mock(getresponse=get_response, request=request)
        https = mock.Mock(return_value=connection)
        with mock.patch.dict(os.environ, {READ_TOKEN: "test-token"}), mock.patch("http.client.HTTPSConnection", https):
            self.assertTrue(state.production_fulfilment_pause_is_authorized())
            https.assert_called_once_with("api.github.com", timeout=15)
            request.assert_called_once_with(
                "GET", f"/repos/TogetherWeOwn/nntunev2/environments/production/variables/{SWITCH}",
                headers={"Authorization": "Bearer test-token", "Accept": "application/vnd.github+json",
                         "X-GitHub-Api-Version": "2022-11-28", "User-Agent": "nntunev2-production-deploy"},
            )
            get_response.side_effect = TimeoutError
            self.assertFalse(state.production_fulfilment_pause_is_authorized())

    def test_a_deploy_that_loses_a_secret_or_serves_the_old_build_is_caught(self):
        after = state.live_state(lambda w: worker(["ROOT_KEY"], BUILD_SHA="new", FLAG="1"))
        self.assertEqual(state.lost_secrets(self.before, after), {w: ["GRANT"] for w in state.WORKERS})
        self.assertEqual(state.stale_builds(after, "old"), list(state.WORKERS))
        self.assertEqual(state.stale_builds(after, "new"), [])

    def test_secrets_missing_on_the_first_read_but_present_later_pass(self):
        fetched: list[str] = []

        def fetch(w: str) -> state.WorkerSettings:
            fetched.append(w)
            return worker([] if len(fetched) <= len(state.WORKERS) else ["ROOT_KEY", "GRANT"], BUILD_SHA="new")

        live, reads = state.read_until_secrets_present(self.before, fetch, sleep=lambda _: None)
        self.assertEqual(reads, 2)
        self.assertEqual(state.lost_secrets(self.before, live), {})

    def test_secrets_missing_on_every_read_fail_after_the_last_read_naming_them(self):
        sleeps: list[int] = []

        def always_missing(_worker: str) -> state.WorkerSettings:
            return worker(["ROOT_KEY"], BUILD_SHA="new")
        live, reads = state.read_until_secrets_present(self.before, always_missing, sleep=sleeps.append)
        self.assertEqual((reads, len(sleeps)), (state.READ_ATTEMPTS, state.READ_ATTEMPTS - 1))
        self.assertEqual(state.lost_secrets(self.before, live), {w: ["GRANT"] for w in state.WORKERS})

        with tempfile.TemporaryDirectory() as directory:
            path = os.path.join(directory, "worker-state.json")
            with open(path, "w", encoding="utf-8") as output:
                json.dump(self.before, output)
            with mock.patch.object(state.time, "sleep"), mock.patch.dict(os.environ, {"DEPLOY_SHA": "new"}):
                with self.assertRaises(SystemExit) as raised:
                    state.main(["verify", path], always_missing)
        self.assertIn(f"after {state.READ_ATTEMPTS} reads", str(raised.exception))
        self.assertIn("GRANT", str(raised.exception))


if __name__ == "__main__":
    unittest.main()
