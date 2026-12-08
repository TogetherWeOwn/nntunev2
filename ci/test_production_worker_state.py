import os
import sys
import unittest

sys.path.insert(0, os.path.dirname(__file__))
import production_worker_state as state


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

    def test_a_deploy_that_loses_a_secret_or_serves_the_old_build_is_caught(self):
        after = state.live_state(lambda w: worker(["ROOT_KEY"], BUILD_SHA="new", FLAG="1"))
        self.assertEqual(state.lost_secrets(self.before, after), {w: ["GRANT"] for w in state.WORKERS})
        self.assertEqual(state.stale_builds(after, "old"), list(state.WORKERS))
        self.assertEqual(state.stale_builds(after, "new"), [])


if __name__ == "__main__":
    unittest.main()
