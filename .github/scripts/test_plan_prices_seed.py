import copy
import io
import json
import os
import pathlib
import subprocess
import unittest
from unittest.mock import patch

import plan_prices_seed as seed
from test_ingest_session_migration_postgres import require_disposable_runner


ACCOUNT = "acct_1Fixture"
IDS = {"plus": "price_1Plus", "pro": "price_1Pro", "max": "price_1Max"}
CENTS = {"plus": 800, "pro": 1500, "max": 2500}


def price(plan):
    return {
        "id": IDS[plan], "object": "price", "active": True, "livemode": False,
        "type": "recurring", "billing_scheme": "per_unit", "currency": "usd",
        "unit_amount": CENTS[plan], "metadata": {"plan": "ignored"}, "currency_options": {"usd": {}},
        "recurring": {"interval": "month", "interval_count": 1, "usage_type": "licensed"},
    }


def evidence():
    return {
        "environment": "staging", "expected_account": ACCOUNT,
        "account": {"id": ACCOUNT, "object": "account"},
        "plans": dict(IDS), "prices": [price(plan) for plan in IDS],
    }


def run(raw, flag="1"):
    out, err = io.StringIO(), io.StringIO()
    environ = {"NNTUNE_PLAN_PRICES_SEED": flag} if flag else {}
    code = seed.main(io.BytesIO(raw), out, err, environ)
    return code, out.getvalue(), err.getvalue()


def render(doc):
    code, out, err = run(json.dumps(doc).encode())
    assert code == 0, err
    return out


class Offline(unittest.TestCase):
    def refused(self, mutate, code):
        doc = evidence()
        mutate(doc)
        self.assertEqual(run(json.dumps(doc).encode()), (2, "", f"refused: {code}\n"))

    def test_disabled_without_flag(self):
        raw = json.dumps(evidence()).encode()
        self.assertEqual(run(raw, flag=None), (3, "", "disabled\n"))
        self.assertEqual(run(raw, flag="true"), (3, "", "disabled\n"))

    def test_valid_evidence_renders_three_test_mode_rows(self):
        sql = render(evidence())
        for plan in IDS:
            self.assertIn(f"('{IDS[plan]}', '{plan}', 'usd', {CENTS[plan]}, 'month', FALSE)", sql)
        self.assertNotIn("'free'", sql)
        self.assertTrue(sql.startswith("\\set ON_ERROR_STOP on\nBEGIN;"))
        self.assertTrue(sql.endswith("COMMIT;\n"))

    def test_price_object_refusals(self):
        cases = {
            "price_mode": lambda p: p.update(livemode=True),
            "price_inactive": lambda p: p.update(active=False),
            "price_currency": lambda p: p.update(currency="eur"),
            "price_amount": lambda p: p.update(unit_amount=801),
            "price_scheme": lambda p: p.update(billing_scheme="tiered"),
            "price_not_recurring": lambda p: p.update(type="one_time"),
        }
        recurring = {
            "price_interval": [("interval", "year"), ("interval_count", 3),
                               ("interval_count", True)],
            "price_usage_type": [("usage_type", "metered")],
        }
        for code, change in cases.items():
            with self.subTest(code):
                self.refused(lambda d: change(d["prices"][0]), code)
        for code, changes in recurring.items():
            for key, value in changes:
                with self.subTest(code, key=key, value=value):
                    self.refused(lambda d: d["prices"][1]["recurring"].update({key: value}), code)
        self.refused(lambda d: d["prices"][2].update(unit_amount=2500.0), "price_amount")
        self.refused(lambda d: d["prices"][0].update(transform_quantity={"divide_by": 2}), "price_amount")
        self.refused(lambda d: d["prices"][0]["recurring"].update(trial_period_days=7), "price_amount")
        for options in (None, {"usd": {}, "eur": {}}):
            self.refused(lambda d: d["prices"][1].update(currency_options=options), "price_currency")

    def test_evidence_refusals(self):
        self.refused(lambda d: d.update(environment="production"), "environment_not_admitted")
        self.refused(lambda d: d["account"].update(id="acct_1Other"), "account_mismatch")
        self.refused(lambda d: d.update(expected_account="acct_1'x"), "expected_account")
        self.refused(lambda d: d["plans"].update(free="price_1Free"), "plan_set")
        self.refused(lambda d: d["plans"].pop("max"), "plan_set")
        self.refused(lambda d: d["plans"].update(pro=IDS["plus"]), "price_reused")
        self.refused(lambda d: d["plans"].update(plus="price_1'); DROP TABLE plans; --"), "price_id")
        self.refused(lambda d: d["prices"].append(copy.deepcopy(d["prices"][0])), "price_set")
        self.refused(lambda d: d["prices"][0].update(id=["price_1Plus"]), "price_shape")
        self.refused(lambda d: d["prices"][0].update(id="price_1Other"), "price_set")
        self.refused(lambda d: d.update(extra=True), "evidence_fields")

    def test_input_refusals(self):
        self.assertEqual(run(b"{"), (2, "", "refused: invalid_json\n"))
        self.assertEqual(run(b'{"a":1,"a":2}'), (2, "", "refused: duplicate_key\n"))
        self.assertEqual(run(b" " * (seed.MAX_BYTES + 1)), (2, "", "refused: too_large\n"))

    def test_postgres_cases_refuse_off_the_disposable_runner_before_psql(self):
        for runner in ({}, {"GITHUB_ACTIONS": "true"}, {"RUNNER_ENVIRONMENT": "github-hosted"},
                       {"GITHUB_ACTIONS": "true", "RUNNER_ENVIRONMENT": "self-hosted"}):
            for entry in (lambda: psql("SELECT 1"), Postgres("test_seed_is_selectable_and_idempotent").setUp):
                with self.subTest(runner=runner), \
                        patch.dict(os.environ, {**runner, "NNTUNE_PLAN_PRICES_SEED_PG": "1"}, clear=True), \
                        patch.object(subprocess, "run") as started:
                    with self.assertRaisesRegex(SystemExit, "disposable GitHub-hosted PostgreSQL"):
                        entry()
                    started.assert_not_called()


ADMIN = {
    "PATH": os.defpath, "PGHOSTADDR": "127.0.0.1",
    "PGPORT": os.environ.get("NNTUNE_PLAN_PRICES_SEED_PGPORT", "5432"),
    "PGDATABASE": "postgres", "PGUSER": "postgres", "PGPASSWORD": "ci-throwaway",
    "PGPASSFILE": "/dev/null", "PGSSLMODE": "disable", "PGCONNECT_TIMEOUT": "3",
}
DATABASE = "nntunev2_staging"
MIGRATIONS = ("0002_auth_vault.sql", "0021_billing_schema.sql", "0026_plan_reseed_no_trial.sql")
RUNTIME = (
    "SELECT pp.plan_id FROM plan_prices pp JOIN plans p ON p.id = pp.plan_id "
    "WHERE pp.selectable AND pp.currency = 'usd' AND pp.billing_interval = 'month' "
    "AND pp.price_cents = p.price_cents AND p.price_cents > 0 AND NOT pp.livemode "
    "ORDER BY pp.plan_id"
)


def psql(statement, database=DATABASE):
    require_disposable_runner()
    return subprocess.run(
        ["psql", "-XqAtw"], input=statement, env={**ADMIN, "PGDATABASE": database},
        capture_output=True, text=True, timeout=15,
    )


def sql(statement, database=DATABASE):
    result = psql(statement, database)
    if result.returncode:
        raise RuntimeError(f"fixture SQL failed: {result.stderr}")
    return result.stdout


@unittest.skipUnless(os.environ.get("NNTUNE_PLAN_PRICES_SEED_PG") == "1", "needs api-migrations PostgreSQL")
class Postgres(unittest.TestCase):
    def setUp(self):
        sql(f"DROP DATABASE IF EXISTS {DATABASE}; CREATE DATABASE {DATABASE} TEMPLATE template0;",
            "postgres")
        migrations = pathlib.Path(__file__).resolve().parents[2] / "migrations"
        sql("\n".join((migrations / name).read_text() for name in MIGRATIONS))

    def tearDown(self):
        sql(f"DROP DATABASE {DATABASE};", "postgres")

    def rows(self):
        return sql("SELECT stripe_price_id, plan_id, selectable FROM plan_prices ORDER BY 1")

    def refuses(self, script, message):
        before = self.rows()
        result = psql(script)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn(message, result.stderr)
        self.assertEqual(self.rows(), before)

    def test_seed_is_selectable_and_idempotent(self):
        script = render(evidence())
        sql(script)
        self.assertEqual(sql(RUNTIME), "max\nplus\npro\n")
        sql(script)
        self.assertEqual(sql("SELECT count(*) FROM plan_prices"), "3\n")

    def test_existing_mapping_is_never_repointed(self):
        for row in ("'pro', 'usd', 1500", "'plus', 'eur', 800"):
            sql(f"INSERT INTO plan_prices VALUES ('price_1Plus', {row}, 'month', FALSE, FALSE)")
            self.refuses(render(evidence()), "never repoint a price")
            sql("DELETE FROM plan_prices")

    def test_second_selectable_price_is_refused(self):
        sql("INSERT INTO plan_prices VALUES ('price_1OldPlus', 'plus', 'usd', 800, 'month', FALSE, TRUE)")
        self.refuses(render(evidence()), "another selectable price exists")

    def test_historical_row_is_not_reselected(self):
        sql("INSERT INTO plan_prices VALUES ('price_1Plus', 'plus', 'usd', 800, 'month', FALSE, FALSE)")
        self.refuses(render(evidence()), "not selectable after the seed")

    def test_live_mapping_in_test_environment_is_refused(self):
        sql("INSERT INTO plan_prices VALUES ('price_1Live', 'plus', 'usd', 800, 'month', TRUE, FALSE)")
        self.refuses(render(evidence()), "other Stripe mode")

    def test_wrong_database_is_refused(self):
        result = psql(render(evidence()), "postgres")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("connected to the wrong database", result.stderr)

    def test_plans_row_drift_is_refused(self):
        sql("UPDATE plans SET price_cents = 900 WHERE id = 'plus'")
        self.refuses(render(evidence()), "plans rows differ")


if __name__ == "__main__":
    unittest.main()
