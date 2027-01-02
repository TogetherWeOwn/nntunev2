import hashlib
import hmac
import importlib.util
import json
import os
import re
import shutil
import socket
import subprocess
import sys
import tempfile
import time
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
from functools import partial
from pathlib import Path

spec = importlib.util.spec_from_file_location("relay", Path(__file__).with_name("pg_commit_relay.py"))
relay = importlib.util.module_from_spec(spec)
spec.loader.exec_module(relay)
routing = relay.load("worker_routing_postgres_smoke")
BILLING_DB = relay.BILLING_DB
close_observer = relay.load("pg_close_observer")
WRANGLER_STARTS = 3
PORT_TAKEN = re.compile(r"^✘ \[ERROR\] (Address already in use.*?)\. Please check that", re.MULTILINE)


def parse_pids(status, body, marker, count):
    match = re.fullmatch(re.escape(marker) + r"(:[1-9][0-9]*)" * count, body)
    routing.check(status == 200 and match, f"unexpected test response: {status} {body[:300]!r}")
    pids = tuple(int(pid[1:]) for pid in match.groups())
    routing.check(len(set(pids)) == count, "expected distinct database sessions")
    return pids


def wait_for_sessions(settings, pids, *, clock=time.monotonic, sleep=time.sleep, observer=routing.psql):
    ids = ",".join(str(int(pid)) for pid in pids)
    deadline = clock() + 10
    while True:
        budget = deadline - clock()
        routing.check(budget > 0, "owned database sessions did not close")
        remaining = observer(settings, settings.get("admin", "nntune_ci"), tuples=True, timeout=budget, sql=(
            f"SELECT (SELECT count(*) FROM pg_stat_activity WHERE pid IN ({ids})) + "
            f"(SELECT count(*) FROM pg_locks WHERE pid IN ({ids}))"))
        budget = deadline - clock()
        routing.check(budget > 0, "owned database sessions did not close")
        if remaining == "0":
            return
        sleep(min(0.2, budget))


def check_observation_deadline():
    def exercise(finish, should_pass):
        ticks = iter((0, 0, finish))
        def observer(*args, timeout, **kwargs):
            routing.check(timeout == 10, "observer timeout did not use remaining budget")
            return "0"
        try:
            wait_for_sessions({}, (1, 2), clock=lambda: next(ticks), observer=observer)
        except routing.Failure as err:
            if should_pass or str(err) != "owned database sessions did not close":
                raise
        else:
            routing.check(should_pass, "late zero result was accepted")
    exercise(9, True)
    exercise(12, False)
    print("PASS: observation deadline rejects a late zero result", flush=True)


@contextmanager
def billing_database(settings):
    admin = partial(routing.psql, settings, settings["admin"], timeout=10)
    observe = partial(routing.psql, settings, BILLING_DB, timeout=10)
    admin(f"CREATE DATABASE {BILLING_DB}")
    try:
        for name in routing.app_migrations():
            observe(stdin=(routing.ROOT / "migrations" / name).read_text())
        yield observe
    finally:
        admin(f"DROP DATABASE {BILLING_DB}")


def check_write_deadline(base, settings, observe):
    status, _, body = routing.http("POST", base + "/owned-write-deadline-proof")
    pids = parse_pids(status, body, "owned-write-deadline-ok", 1)
    wait_for_sessions(settings, pids)
    count = observe("SELECT count(*) FROM users WHERE id = 'deadline_probe'", tuples=True)
    routing.check(count == "0", f"deadline write survived: {count!r}")
    print("PASS: standalone Worker deadline rolled back a prior write", flush=True)


def check_billing_ack(base, settings, observe):
    with relay.commit_relay() as ack:
        status, _, body = routing.http("POST", base + "/billing-ack-proof")
        pids = parse_pids(status, body, "billing-ack-ok", 1)
        ack.result(timeout=2)
    wait_for_sessions(settings, pids)
    actual = observe("SELECT id FROM users ORDER BY id", tuples=True)
    routing.check(actual.splitlines() == ["withheld"], f"unexpected durable rows: {actual!r}")
    print("PASS: withheld COMMIT; durable row and closed backend", flush=True)


def check_reconcile_ack(base):
    status, _, body = routing.http("POST", base + "/billing-ack-fixture")
    routing.check(status == 200 and body == "billing-ack-fixture-ok", body)
    with relay.commit_relay() as ack:
        status, _, body = routing.http("POST", base + "/billing-reconcile-ack-proof")
        routing.check(status == 200 and body == "billing-reconcile-ack-ok", body)
        routing.check(ack.result(timeout=2) == b"W", "relay did not withhold COMMIT")
    print("PASS: test-feature billing prototype lost COMMIT acknowledgement, retry and replay", flush=True)


def check_restricted_history(base, settings):
    admin = partial(routing.psql, settings, settings["admin"], timeout=10)
    observe = partial(routing.psql, settings, BILLING_DB, timeout=10)
    admin("""CREATE ROLE billing_history_fixture LOGIN NOSUPERUSER NOCREATEDB
             NOCREATEROLE NOINHERIT NOBYPASSRLS PASSWORD 'ci-throwaway'""")
    try:
        admin(f"CREATE DATABASE {BILLING_DB} TEMPLATE template0")
        try:
            exercise_restricted_history(base, observe)
        finally:
            admin(f"DROP DATABASE {BILLING_DB}")
    finally:
        admin("DROP ROLE billing_history_fixture")


def exercise_restricted_history(base, observe):
    status, _, body = routing.http("POST", base + "/billing-ack-fixture")
    routing.check(status == 200 and body == "billing-ack-fixture-ok", body)
    observe(
        stdin=f"""
        CREATE SCHEMA billing_history_fixture;
        CREATE TABLE billing_history_fixture.paid_invoice_history
            (LIKE public.paid_invoice_history INCLUDING ALL);
        GRANT USAGE ON SCHEMA public, billing_history_fixture TO billing_history_fixture;
        ALTER ROLE billing_history_fixture IN DATABASE {BILLING_DB}
            SET search_path TO billing_history_fixture, public;
        GRANT SELECT, INSERT, UPDATE ON public.subscriptions TO billing_history_fixture;
        CREATE SEQUENCE public.restricted_subscription_write;
        GRANT USAGE ON SEQUENCE public.restricted_subscription_write TO billing_history_fixture;
        CREATE FUNCTION public.note_restricted_subscription_write() RETURNS trigger
        LANGUAGE plpgsql AS $$ BEGIN
            IF current_user <> 'billing_history_fixture'
               OR current_schema() <> 'billing_history_fixture' THEN
                RAISE EXCEPTION 'restricted fixture context missing';
            END IF;
            PERFORM nextval('public.restricted_subscription_write');
            RETURN NEW;
        END; $$;
        CREATE TRIGGER note_restricted_subscription_write AFTER INSERT ON public.subscriptions
            FOR EACH ROW EXECUTE FUNCTION public.note_restricted_subscription_write();
    """
    )

    def snapshot():
        return json.loads(
            observe(
                """
            SELECT jsonb_build_array(
                COALESCE((SELECT jsonb_agg(s ORDER BY stripe_subscription_id)
                          FROM public.subscriptions s), '[]'),
                COALESCE((SELECT jsonb_agg(h ORDER BY stripe_invoice_id)
                          FROM public.paid_invoice_history h), '[]'),
                (SELECT count(*) FROM billing_history_fixture.paid_invoice_history))
        """,
                tuples=True,
            )
        )

    status, _, body = routing.http("POST", base + "/billing-restricted-history-proof")
    routing.check(status == 500 and body == "billing-restricted-history-failed", body)
    # A sequence advance survives rollback and proves this was not an early refusal.
    witness = observe(
        "SELECT is_called FROM public.restricted_subscription_write", tuples=True
    )
    routing.check(
        witness == "t", "restricted Worker did not reach the subscription insert"
    )
    routing.check(
        snapshot() == [[], [], 0], "denied history write left committed billing rows"
    )

    observe("""GRANT INSERT, UPDATE (covered_periods),
        SELECT (stripe_invoice_id, user_id, stripe_subscription_id, plan_id,
                period_start, period_end, amount_cents, currency, paid_at, covered_periods)
        ON public.paid_invoice_history TO billing_history_fixture""")
    status, _, body = routing.http("POST", base + "/billing-restricted-history-proof")
    routing.check(status == 200 and body == "billing-restricted-history-ok", body)
    committed = snapshot()
    subscriptions, invoices, alternative_rows = committed
    routing.check(
        len(subscriptions) == 1
        and subscriptions[0]["user_id"] == "worker_fault_user"
        and subscriptions[0]["stripe_subscription_id"] == "sub_worker_fault"
        and subscriptions[0]["paid_invoice_id"] == "in_worker_second"
        and [row["stripe_invoice_id"] for row in invoices]
        == ["in_worker_first", "in_worker_second"]
        and all(
            row["user_id"] == "worker_fault_user"
            and row["stripe_subscription_id"] == "sub_worker_fault"
            and row["plan_id"] == "plus"
            and row["amount_cents"] == 800
            for row in invoices
        )
        and alternative_rows == 0,
        "restricted retry did not commit the expected public billing rows",
    )
    status, _, body = routing.http("POST", base + "/billing-restricted-history-replay")
    routing.check(status == 200 and body == "billing-restricted-history-ok", body)
    routing.check(
        snapshot() == committed, "restricted replay changed committed billing rows"
    )
    print(
        "PASS: restricted Worker history denial rolled back; retry and replay used public history",
        flush=True,
    )


def setup_webhook_fixture(base, observe):
    status, _, body = routing.http("POST", base + "/billing-ack-fixture")
    routing.check(status == 200 and body == "billing-ack-fixture-ok", body)
    observe("""
        INSERT INTO public.billing_accounts (user_id, stripe_customer_id)
        VALUES ('worker_fault_user', 'cus_worker_fault');
        INSERT INTO public.plan_prices (stripe_price_id, plan_id, currency, price_cents, billing_interval, livemode)
        VALUES ('price_worker_fault', 'plus', 'usd', 800, 'month', false);
        INSERT INTO public.billing_operations (id, user_id, kind, state, request_key, request_payload)
        VALUES ('a0000000-0000-4000-8000-000000000001', 'worker_fault_user', 'checkout', 'pending',
                'webhook_ack_fixture', '{"kind":"checkout","price_id":"price_worker_fault","session_id":"cs_worker_fault"}');
    """)

def webhook_snapshot(observe):
    return json.loads(
        observe(
            """
            SELECT jsonb_build_array(
                COALESCE((SELECT jsonb_agg(s ORDER BY stripe_subscription_id) FROM public.subscriptions s), '[]'),
                COALESCE((SELECT jsonb_agg(h ORDER BY stripe_invoice_id) FROM public.paid_invoice_history h), '[]'),
                COALESCE((SELECT jsonb_agg(o ORDER BY id) FROM public.billing_operations o), '[]'),
                COALESCE((SELECT jsonb_agg(e ORDER BY stripe_event_id) FROM public.billing_webhook_events e), '[]'))
            """,
            tuples=True,
        )
    )


def signed_webhook():
    body = json.dumps(
        {
            "id": "evt_worker_fault",
            "type": "checkout.session.completed",
            "livemode": False,
            "data": {"object": {"id": "cs_worker_fault"}},
        }
    ).encode()
    stamp = "1786032000"
    digest = hmac.digest(
        b"webhook-ack-fixture", stamp.encode() + b"." + body, "sha256"
    ).hex()
    return body, {
        "Stripe-Signature": f"t={stamp},v1={digest}",
        "Content-Type": "application/json",
    }


def check_webhook_ack(base, observe):
    setup_webhook_fixture(base, observe)
    snapshot = partial(webhook_snapshot, observe)
    body, headers = signed_webhook()
    before = snapshot()
    routing.check(
        before[:2] == [[], []] and not before[3],
        "webhook fixture already has billing state",
    )
    with relay.commit_relay() as ack:
        status, _, error = routing.http(
            "POST", base + "/billing-webhook-ack-proof", body, headers
        )
        routing.check(
            status == 500 and error == '{"error":"internal error"}',
            f"first delivery: {status} {error}",
        )
        routing.check(
            ack.result(timeout=2) == b"W", "webhook relay did not withhold COMMIT"
        )

    subs, history, operations, claims = snapshot()
    routing.check(
        operations == before[2] and not claims,
        "failed delivery changed checkout or retained claim",
    )
    for row in subs + history:
        routing.check(
            row["user_id"] == "worker_fault_user"
            and row["stripe_subscription_id"] == "sub_worker_fault"
            and row["plan_id"] == "plus",
            "committed billing rows have incorrect attribution",
        )
    routing.check(
        [(s["status"], s["paid_invoice_id"]) for s in subs]
        == [("active", "in_worker_second")],
        "lost acknowledgement did not leave the expected committed subscription",
    )
    routing.check(
        [(h["stripe_invoice_id"], h["amount_cents"], h["currency"]) for h in history]
        == [("in_worker_first", 800, "usd"), ("in_worker_second", 800, "eur")],
        "lost acknowledgement did not leave both attributed history rows",
    )

    settled = None
    for phase in ("redelivery", "replay"):
        status, _, reply = routing.http(
            "POST", base + "/billing-webhook-retry-proof", body, headers
        )
        routing.check(
            status == 200 and reply == '{"ok":true}', f"{phase}: {status} {reply}"
        )
        after = snapshot()
        routing.check(
            after[:2] == [subs, history], f"{phase} changed committed billing state"
        )
        routing.check(len(after[2]) == 1, f"{phase} added or removed a checkout")
        op = after[2][0]
        routing.check(
            op["id"] == before[2][0]["id"]
            and op["state"] == "succeeded"
            and op["request_payload"] == before[2][0]["request_payload"],
            f"{phase} did not settle the original checkout",
        )
        routing.check(
            [claim["stripe_event_id"] for claim in after[3]] == ["evt_worker_fault"],
            f"{phase} did not retain the delivery claim",
        )
        if settled is not None:
            routing.check(after == settled, "replay changed settled checkout or claim")
        settled = after
    print(
        "PASS: signed webhook recovered and settled after a withheld billing COMMIT",
        flush=True,
    )


def check_checkout_hourly_overlap(base, observe):
    setup_webhook_fixture(base, observe)
    observe("""
        INSERT INTO public.users (id, email, created_at)
        VALUES ('worker_other_user', 'other@example.test', 1786032000);
        INSERT INTO public.subscriptions (user_id, stripe_subscription_id, stripe_customer_id,
            stripe_subscription_item_id, stripe_price_id, plan_id, status, current_period_end)
        VALUES ('worker_fault_user', 'sub_worker_fault', 'cus_worker_fault', 'si_worker_fault',
                'price_worker_fault', 'plus', 'past_due', to_timestamp(1786032100)),
               ('worker_other_user', 'sub_worker_other', 'cus_worker_other', 'si_worker_other',
                'price_worker_fault', 'plus', 'canceled', to_timestamp(1786032100));
        INSERT INTO public.paid_invoice_history (user_id, stripe_invoice_id, stripe_subscription_id,
            plan_id, period_start, period_end, amount_cents, currency, paid_at)
        VALUES ('worker_other_user', 'in_worker_other', 'sub_worker_other', 'plus',
            to_timestamp(1786032000), to_timestamp(1786032100), 800, 'usd', to_timestamp(1786032000));

        CREATE SEQUENCE public.checkout_overlap_writes;
        CREATE FUNCTION public.observe_checkout_overlap_writes() RETURNS trigger
        LANGUAGE plpgsql AS $$ BEGIN
            IF EXISTS (SELECT 1 FROM public.paid_invoice_history
                       WHERE user_id = NEW.user_id AND stripe_subscription_id = NEW.stripe_subscription_id
                         AND stripe_invoice_id = 'in_worker_first') THEN
                PERFORM setval('public.checkout_overlap_writes', CASE status
                    WHEN 'past_due' THEN 1 WHEN 'active' THEN 2 END)
                FROM public.subscriptions
                WHERE user_id = NEW.user_id AND stripe_subscription_id = NEW.stripe_subscription_id
                  AND paid_invoice_id = 'in_worker_second';
            END IF;
            RETURN NEW;
        END $$;
        CREATE TRIGGER observe_checkout_overlap_writes BEFORE INSERT ON public.paid_invoice_history
        FOR EACH ROW WHEN (NEW.stripe_invoice_id = 'in_worker_second' AND NEW.amount_cents = 801)
        EXECUTE FUNCTION public.observe_checkout_overlap_writes();
    """)
    before_subs, before_history, before_ops, before_claims = webhook_snapshot(observe)
    body, headers = signed_webhook()
    witness = (
        "SELECT CASE WHEN is_called THEN last_value ELSE 0 END "
        "FROM public.checkout_overlap_writes"
    )
    overlap = base + "/billing-checkout-hourly-overlap-proof"
    status, _, reply = routing.http(
        "POST", overlap, body, headers
    )
    routing.check(
        status == 500 and reply == '{"error":"internal error"}',
        f"conflicting checkout: {status} {reply}",
    )
    routing.check(
        observe(witness, tuples=True) == "1",
        "stale checkout did not preserve the hourly row while staging history before the conflict",
    )
    subs, history, ops, claims = webhook_snapshot(observe)
    hourly, unrelated = before_subs
    hourly = hourly | {
        "paid_invoice_id": "in_worker_second",
        "paid_through_at": hourly["current_period_end"],
    }
    routing.check(subs == [hourly, unrelated], "checkout changed hourly or unrelated subscription")
    old_invoice, hourly_invoice = history
    routing.check(
        [old_invoice] == before_history
        and (hourly_invoice["stripe_invoice_id"], hourly_invoice["user_id"],
             hourly_invoice["stripe_subscription_id"], hourly_invoice["plan_id"],
             hourly_invoice["amount_cents"], hourly_invoice["currency"])
        == ("in_worker_second", "worker_fault_user", "sub_worker_fault", "plus", 800, "eur"),
        "checkout retained a partial insert or changed attributed hourly evidence",
    )
    routing.check(ops == before_ops and claims == before_claims == [], "checkout lost its retry state")

    status, _, reply = routing.http("POST", overlap + "?conflict=refold", body, headers)
    routing.check(
        status == 500 and reply == '{"error":"internal error"}',
        f"fresh conflict: {status} {reply}",
    )
    routing.check(
        observe(witness, tuples=True) == "2",
        "fresh checkout did not stage both writes before the conflict",
    )
    routing.check(
        webhook_snapshot(observe) == [subs, history, ops, claims],
        "fresh conflict did not roll back both writes",
    )

    settled = None
    for phase in ("corrected retry", "replay"):
        status, _, reply = routing.http("POST", base + "/billing-webhook-retry-proof", body, headers)
        routing.check(status == 200 and reply == '{"ok":true}', f"{phase}: {status} {reply}")
        after = webhook_snapshot(observe)
        subs, history, ops, claims = after
        routing.check(subs == [hourly | {"status": "active"}, unrelated], f"{phase} changed subscription state")
        first, *retained_history = history
        routing.check(
            retained_history == [old_invoice, hourly_invoice]
            and (first["stripe_invoice_id"], first["user_id"], first["stripe_subscription_id"],
                 first["plan_id"], first["amount_cents"], first["currency"])
            == ("in_worker_first", "worker_fault_user", "sub_worker_fault", "plus", 800, "usd"),
            f"{phase} changed invoice attribution or retained evidence",
        )
        routing.check(
            len(ops) == 1 and ops == [before_ops[0] | {"state": "succeeded", "updated_at": ops[0]["updated_at"]}]
            and [claim["stripe_event_id"] for claim in claims] == ["evt_worker_fault"],
            f"{phase} did not settle the original checkout",
        )
        if settled is not None:
            routing.check(after == settled, "replay changed settled checkout state")
        settled = after
    print(
        "PASS: overlapping and fresh checkout conflicts rolled back, then corrected retry converged",
        flush=True,
    )


def first_session_pids(proc, port, deadline):
    while True:
        routing.check(proc.poll() is None, "wrangler exited before test response")
        routing.check(time.monotonic() < deadline, "test Worker timed out")
        try:
            status, _, body = routing.http("GET", f"http://127.0.0.1:{port}/")
        except OSError:
            time.sleep(1)
            continue
        return parse_pids(status, body, "owned-drive-ok:5", 2)


def start_worker(command, tmp, env, log):
    deadline = time.monotonic() + 180
    for starts_left in reversed(range(WRANGLER_STARTS)):
        with socket.socket() as sock:
            sock.bind(("127.0.0.1", 0))
            port = sock.getsockname()[1]
        log.seek(0)
        log.truncate()
        proc = subprocess.Popen([*command, "--port", str(port)], cwd=tmp, env=env, stdout=log,
                                stderr=subprocess.STDOUT, start_new_session=True)
        try:
            return proc, port, first_session_pids(proc, port, deadline)
        except BaseException as err:
            status = proc.poll()
            routing.process_group.shutdown_process_group(proc)
            if not isinstance(err, routing.Failure):
                raise
            output = re.sub(r"\x1b\[[0-9;]*m", "", Path(log.name).read_text(encoding="utf-8", errors="replace"))
            taken = PORT_TAKEN.search(output)
            if status is None or not taken or not starts_left or time.monotonic() >= deadline:
                state = "was still running" if status is None else f"exited with status {status}"
                tail = "\n".join(output.splitlines()[-40:])
                raise routing.Failure(f"{err}\nwrangler {state}; end of wrangler.log:\n{tail}") from None
            print(f"RETRY: {err}: {taken[1]}; starting again on a new port", flush=True)


def main():
    routing.check(os.environ.get("GITHUB_ACTIONS") == "true" and
                  os.environ.get("RUNNER_ENVIRONMENT") == "github-hosted", "hosted Actions only")
    check_observation_deadline()
    bundle = Path(os.environ["OWNED_TEST_BUNDLE"]).resolve()
    wasm = bundle / "index_bg.wasm"
    shim = bundle / "worker/shim.mjs"
    routing.check(wasm.is_file() and shim.is_file(), "test Worker bundle missing")
    wrangler = routing.find_wrangler(None)
    wasm_bytes = wasm.read_bytes()
    routing.check(b"owned-drive-ok:5" in wasm_bytes, "test entry marker missing from WASM")
    print(f"test wasm sha256: {hashlib.sha256(wasm_bytes).hexdigest()}", flush=True)
    subprocess.run(["node", str(wrangler), "--version"], check=True, timeout=30)
    workerd = list((routing.ROOT / "apps/web/node_modules/.pnpm").glob("workerd@*/node_modules/workerd/bin/workerd"))
    routing.check(len(workerd) == 1, f"expected one workerd executable, got {len(workerd)}")
    subprocess.run([str(workerd[0]), "--version"], check=True, timeout=30)
    settings = {"host": "127.0.0.1", "port": "5432", "user": "postgres",
                "password": "ci-throwaway", "admin": "nntune_ci"}
    print("PostgreSQL:", routing.psql(settings, "nntune_ci", "SHOW server_version", tuples=True), flush=True)
    with tempfile.TemporaryDirectory(prefix="owned-worker-smoke-") as directory:
        tmp = Path(directory)
        (tmp / "wrangler.toml").write_text(f'name = "owned-socket-test"\nmain = "{shim}"\ncompatibility_date = "2026-10-01"\n')
        (tmp / "home").mkdir()
        env = {"PATH": os.environ.get("PATH", "/usr/bin:/bin"), "HOME": str(tmp / "home"),
               "WRANGLER_SEND_METRICS": "false", "CI": "1", "NO_COLOR": "1"}
        with (tmp / "wrangler.log").open("w") as log:
            start = time.monotonic()
            proc, port, pids = start_worker(
                [shutil.which("node"), str(wrangler), "dev", "--config", str(tmp / "wrangler.toml"), "--local",
                 "--ip", "127.0.0.1", "--persist-to", str(tmp / "state"), "--show-interactive-dev-session=false"],
                tmp, env, log)
            try:
                wait_for_sessions(settings, pids)
                print("PASS: real Worker PostgreSQL sessions close after success and work deadline", flush=True)
                print("PASS: synthetic socket ownership and close, empty guard drop, deadline precedence, co-poll/drop, Worker timer", flush=True)
                print(f"startup and execution elapsed: {time.monotonic() - start:.3f}s", flush=True)
                with billing_database(settings) as observe:
                    check_write_deadline(f"http://127.0.0.1:{port}", settings, observe)
                    check_billing_ack(f"http://127.0.0.1:{port}", settings, observe)
                admin = partial(routing.psql, settings, settings["admin"], timeout=10)
                admin(f"CREATE DATABASE {BILLING_DB} TEMPLATE template0")
                try:
                    url = f"http://127.0.0.1:{port}/billing-deadline-proof"
                    status, _, body = routing.http("POST", url)
                    routing.check(status == 200 and body == "billing-deadline-ok", body)
                    print("PASS: billing deadline after writes rolled back", flush=True)
                    print(
                        "PASS: changed archived invoice evidence and attribution rolled back; "
                        "exact replay, legacy coverage hydration and fresh refold held",
                        flush=True,
                    )
                    print(
                        "PASS: dormant billing Store refused changed equal-end terminal proof; "
                        "fresh refold, uncancel and paid-end cutoff held",
                        flush=True,
                    )
                    print(
                        "PASS: PostgreSQL watchdog rolled back abandoned billing writes",
                        flush=True,
                    )
                finally:
                    admin(f"DROP DATABASE {BILLING_DB}")
                admin(f"CREATE DATABASE {BILLING_DB} TEMPLATE template0")
                try:
                    check_reconcile_ack(f"http://127.0.0.1:{port}")
                finally:
                    admin(f"DROP DATABASE {BILLING_DB}")
                admin(f"CREATE DATABASE {BILLING_DB} TEMPLATE template0")
                try:
                    observe = partial(routing.psql, settings, BILLING_DB, timeout=10)
                    check_webhook_ack(f"http://127.0.0.1:{port}", observe)
                finally:
                    admin(f"DROP DATABASE {BILLING_DB}")
                admin(f"CREATE DATABASE {BILLING_DB} TEMPLATE template0")
                try:
                    observe = partial(routing.psql, settings, BILLING_DB, timeout=10)
                    check_checkout_hourly_overlap(f"http://127.0.0.1:{port}", observe)
                finally:
                    admin(f"DROP DATABASE {BILLING_DB}")
                check_restricted_history(f"http://127.0.0.1:{port}", settings)
                admin(f"CREATE DATABASE {BILLING_DB} TEMPLATE template0")
                try:
                    url = f"http://127.0.0.1:{port}/billing-raw-update-proof"
                    status, _, body = routing.http("POST", url)
                    routing.check(
                        status == 200 and body == "billing-raw-update-ok", body
                    )
                    print(
                        "PASS: dormant store classified after a preceding raw UPDATE",
                        flush=True,
                    )
                finally:
                    admin(f"DROP DATABASE {BILLING_DB}")
                for finish in ("commit", "rollback"):
                    admin(f"CREATE DATABASE {BILLING_DB} TEMPLATE template0")
                    try:
                        url = (
                            f"http://127.0.0.1:{port}/billing-raw-insert-{finish}-proof"
                        )
                        status, _, body = routing.http("POST", url)
                        routing.check(
                            status == 200 and body == "billing-raw-insert-ok",
                            f"preceding raw INSERT {finish}: HTTP {status}: {body}",
                        )
                        print(
                            f"PASS: dormant store classified after preceding raw INSERT {finish}",
                            flush=True,
                        )
                    finally:
                        admin(f"DROP DATABASE {BILLING_DB}")
                for finish in ("commit", "rollback"):
                    admin(f"CREATE DATABASE {BILLING_DB} TEMPLATE template0")
                    try:
                        url = f"http://127.0.0.1:{port}/billing-worker-first-insert-{finish}-proof"
                        status, _, body = routing.http("POST", url)
                        routing.check(
                            status == 200 and body == "billing-worker-first-insert-ok",
                            f"Worker-first raw INSERT {finish}: HTTP {status}: {body}",
                        )
                        print(
                            f"PASS: raw INSERT waited on dormant Worker before {finish}",
                            flush=True,
                        )
                    finally:
                        admin(f"DROP DATABASE {BILLING_DB}")
                for finish in ("commit", "rollback"):
                    admin(f"CREATE DATABASE {BILLING_DB} TEMPLATE template0")
                    try:
                        url = f"http://127.0.0.1:{port}/billing-raw-replace-{finish}-proof"
                        status, _, body = routing.http("POST", url)
                        routing.check(
                            status == 200 and body == "billing-raw-replace-ok",
                            f"raw DELETE/reinsert {finish}: {body}",
                        )
                        print(
                            f"PASS: dormant store classified after raw DELETE/reinsert {finish}",
                            flush=True,
                        )
                    finally:
                        admin(f"DROP DATABASE {BILLING_DB}")
                for finish in ("commit", "rollback"):
                    admin(f"CREATE DATABASE {BILLING_DB} TEMPLATE template0")
                    try:
                        url = f"http://127.0.0.1:{port}/billing-parent-delete-{finish}-proof"
                        status, _, body = routing.http("POST", url)
                        routing.check(
                            status == 200 and body == "billing-parent-delete-ok",
                            f"Worker-first parent delete {finish}: HTTP {status}: {body}",
                        )
                        print(
                            f"PASS: parent DELETE waited on dormant Worker before {finish}",
                            flush=True,
                        )
                    finally:
                        admin(f"DROP DATABASE {BILLING_DB}")
                for finish in ("commit", "rollback"):
                    admin(f"CREATE DATABASE {BILLING_DB} TEMPLATE template0")
                    try:
                        url = f"http://127.0.0.1:{port}/billing-parent-first-delete-{finish}-proof"
                        status, _, body = routing.http("POST", url)
                        routing.check(
                            status == 200 and body == "billing-parent-first-delete-ok",
                            f"Parent-first delete {finish}: HTTP {status}: {body}",
                        )
                        print(
                            f"PASS: dormant store classified after preceding parent DELETE {finish}",
                            flush=True,
                        )
                    finally:
                        admin(f"DROP DATABASE {BILLING_DB}")
                for cycle, writer in (
                    ("parent", "parent cascade"),
                    ("row-update", "raw row-lock UPDATE"),
                ):
                    admin(f"CREATE DATABASE {BILLING_DB} TEMPLATE template0")
                    try:
                        url = f"http://127.0.0.1:{port}/billing-{cycle}-cycle-proof"
                        status, _, body = routing.http("POST", url)
                        routing.check(
                            status == 200 and body == "billing-lock-cycle-ok",
                            f"{cycle} lock cycle: HTTP {status}: {body}",
                        )
                        print(
                            f"PASS: dormant store and {writer} resolved their lock cycle atomically",
                            flush=True,
                        )
                    finally:
                        admin(f"DROP DATABASE {BILLING_DB}")
                admin(f"CREATE DATABASE {BILLING_DB} TEMPLATE template0")
                try:
                    url = f"http://127.0.0.1:{port}/billing-cancel-proof"
                    with close_observer.close_observer() as (closed, relay_result):
                        with ThreadPoolExecutor(max_workers=1) as pool:
                            started = time.monotonic()
                            request = pool.submit(routing.http, "POST", url)
                            saw_eof = closed.wait(8)
                            status, _, body = request.result(timeout=30)
                            elapsed = time.monotonic() - started
                            routing.check(
                                elapsed < 3,
                                f"cancellation observation exceeded host bound: {elapsed:.3f}s",
                            )
                        routing.check(
                            status == 200 and body == "billing-cancel-ok", body
                        )
                        routing.check(
                            saw_eof,
                            "client EOF was not observed",
                        )
                        relay_result.result(timeout=2)
                    print(
                        "PASS: in-flight billing prototype cancellation rolled back",
                        flush=True,
                    )
                finally:
                    admin(f"DROP DATABASE {BILLING_DB}")
            finally:
                routing.process_group.shutdown_process_group(proc)
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (routing.Failure, relay.ProtocolError, relay.barrier.BarrierError,
            OSError, subprocess.SubprocessError, KeyError) as err:
        print(f"FAIL: {err}", file=sys.stderr)
        sys.exit(1)
