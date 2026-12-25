import contextlib
import copy
import io
import json
import os
import sys
import tempfile
import unittest
from unittest import mock

sys.path.insert(0, os.path.dirname(__file__))
import production_worker_state as state
import test_production_launch_config as rendered

SWITCH = "REQUEST_FULFILMENT_PRODUCTION_ENABLED"
FIXTURE = {"MUSIC_P1_PRODUCTION_FIXTURE_ENABLED": "true"}
WRITER_DB = "f" * 32
PLACEMENT = {"PRODUCTION_MB_PLACEMENT_HYPERDRIVE_ID": "9" * 32, "REQUEST_FULFILMENT_PRODUCTION_IMPORTS": "true"}
IMPORTS = PLACEMENT | {"REQUEST_FULFILMENT_PRODUCTION_START_IMPORTS": "true"}
RECORD = {"PRODUCTION_SOURCE_RECORD_HYPERDRIVE_ID": "7" * 32}


def api_config(switch, **extra):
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
    return rendered.launch.api_config(
        env, verified_hyperdrive_ids=[rendered.APP_DB, rendered.MB_DB, "d" * 32, "e" * 32, *writer,
                                      *(id for name, id in extra.items() if name in RECORD)])


def worker(secrets, **plain):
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

    def check(self, live, config, switch, worker="nntune-api"):
        """What the deploy's check prints when it passes, or why it refuses."""
        printed = io.StringIO()
        with tempfile.TemporaryDirectory() as directory:
            paths = [os.path.join(directory, name) for name in ("state.json", "config.json")]
            for path, value in zip(paths, ({worker: {"vars": live, "secrets": []}}, config)):
                with open(path, "w", encoding="utf-8") as output:
                    json.dump(value, output)
            with mock.patch.dict(os.environ), contextlib.redirect_stdout(printed):
                os.environ["DEPLOY_SHA"] = rendered.BASE["DEPLOY_SHA"]
                os.environ.pop(SWITCH, None)
                if switch is not None:
                    os.environ[SWITCH] = switch
                try:
                    state.main(["check", paths[0], worker, paths[1]])
                except SystemExit as refused:
                    return str(refused)
        return printed.getvalue()

    def test_a_requested_fulfilment_shutdown_removes_all_its_vars_and_can_be_undone(self):
        on, off = api_config("true"), api_config("false")
        every = "MUSIC_SOURCE_MAX_CONCURRENT_JOBS, REQUEST_FULFILMENT_ENABLED, REQUEST_FULFILMENT_SOURCE_AUDIO"
        goes = "Request fulfilment goes off with this deploy, which removes "
        self.assertEqual(self.check(on["vars"], off, "false"), f"{goes}{every}, SERVICE_ACCOUNT_MONTHLY_REQUESTS\n")
        no_quota = api_config("true", SERVICE_ACCOUNT_MONTHLY_REQUESTS="")
        self.assertEqual(self.check(no_quota["vars"], off, "false"), f"{goes}{every}\n")
        for live, config, switch in ((off, off, "false"), (off, on, "true"), (on, on, "true"), (off, off, "")):
            self.assertEqual(self.check(live["vars"], config, switch), "")

    def test_a_fulfilment_shutdown_also_ends_new_imports_left_on(self):
        on, off = api_config("true", **IMPORTS), api_config("false", **IMPORTS)
        self.assertEqual(off, api_config("false"))
        self.assertIn("removes MUSIC_SOURCE_MAX_CONCURRENT_JOBS, REQUEST_FULFILMENT_ENABLED, "
                      "REQUEST_FULFILMENT_SOURCE_AUDIO, REQUEST_FULFILMENT_START_IMPORTS, SERVICE_ACCOUNT_MONTHLY_REQUESTS",
                      self.check(on["vars"], off, "false"))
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
        stream = rendered.launch.stream_config(rendered.BASE)
        self.assertEqual(self.check(stream["vars"], stream, "false", worker="nntune-stream"), "")
        for config in (off, on):
            for name in (None, "nntune-stream"):
                wrong = dict(config)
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
        passed = self.check(on["vars"], fixture, "false")
        self.assertIn("goes off", passed)
        self.assertNotIn("SOURCE_AUDIO", passed)
        del fixture["vars"]["REQUEST_FULFILMENT_SOURCE_AUDIO"]
        self.assertIn("would drop live vars", self.check(on["vars"], fixture, "false"))
        # Fulfilment is already off here, so losing the fixture's own vars is no shutdown.
        self.assertIn("would drop live vars: MUSIC_P1_FIXTURE_ENABLED, REQUEST_FULFILMENT_SOURCE_AUDIO",
                      self.check(api_config("false", **FIXTURE)["vars"], api_config("false"), "false"))

    def test_with_the_record_of_starts_a_shutdown_keeps_the_cron(self):
        on, off = api_config("true", **RECORD), api_config("false", **RECORD)
        self.assertIn("goes off", self.check(on["vars"], off, "false"))
        for crons in ({"crons": []}, {}):
            with self.subTest(crons):
                self.assertIn("would drop live vars", self.check(on["vars"], off | {"triggers": crons}, "false"))
        self.assertIn("would drop live vars", self.check(on["vars"], off, ""))

    def test_fulfilment_vars_lost_any_other_way_are_refused(self):
        on, off = api_config("true", **IMPORTS), api_config("false")
        placement = [b for b in on["hyperdrive"] if b["binding"] == "MB_PLACEMENT_DB"]
        self.assertTrue(placement)

        def changed(**top):
            return copy.deepcopy(off) | top

        def keeping(name):
            return changed(vars=off["vars"] | {name: on["vars"][name]})

        refused = {
            "the variable is missing": (off, None),
            "the variable is empty": (off, ""),
            "the variable still says on": (off, "true"),
            "the variable is not exactly false": (off, "False"),
            "the cron still runs": (changed(triggers=on["triggers"]), "false"),
            "the config leaves the live cron alone": (changed(triggers={}), "false"),
            "the catalogue writer stays bound": (
                changed(hyperdrive=[b for b in on["hyperdrive"] if b not in placement]), "false"),
            "the placement coordinator stays bound": (changed(hyperdrive=off["hyperdrive"] + placement), "false"),
            **{f"{name} stays": (keeping(name), "false") for name in state.FULFILMENT_VARS},
        }
        for reason, (config, switch) in refused.items():
            with self.subTest(reason):
                self.assertIn("would drop live vars", self.check(on["vars"], config, switch))
        self.assertIn("nntune-stream config would drop live vars",
                      self.check(on["vars"], off, "false", worker="nntune-stream"))
        self.assertEqual(self.check(on["vars"] | {"FLAG": "1"}, off, "false"),
                         "The nntune-api config would drop live vars: FLAG")

    def test_a_deploy_that_loses_a_secret_or_serves_the_old_build_is_caught(self):
        after = state.live_state(lambda w: worker(["ROOT_KEY"], BUILD_SHA="new", FLAG="1"))
        self.assertEqual(state.lost_secrets(self.before, after), {w: ["GRANT"] for w in state.WORKERS})
        self.assertEqual(state.stale_builds(after, "old"), list(state.WORKERS))
        self.assertEqual(state.stale_builds(after, "new"), [])

    def test_secrets_missing_on_the_first_read_but_present_later_pass(self):
        fetched = []

        def fetch(w):
            fetched.append(w)
            return worker([] if len(fetched) <= len(state.WORKERS) else ["ROOT_KEY", "GRANT"], BUILD_SHA="new")

        live, reads = state.read_until_secrets_present(self.before, fetch, sleep=lambda _: None)
        self.assertEqual(reads, 2)
        self.assertEqual(state.lost_secrets(self.before, live), {})

    def test_secrets_missing_on_every_read_fail_after_the_last_read_naming_them(self):
        sleeps = []
        always_missing = lambda w: worker(["ROOT_KEY"], BUILD_SHA="new")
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
