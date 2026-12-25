//! Owner plan and term behaviour against a disposable PostgreSQL that has
//! every migration applied. These run with the `track_requests` Postgres
//! tests. Each test works in its own database cloned from `nntune_ci`, so
//! its audit rows and plans never reach the other tests' global counts.

use crate::billing::{self, resolve_effective_plan, EffectivePlan, SubscriptionView};
use crate::owner_plans::*;
use crate::playback::{subscription_refusal, MemberAccess, SubscriptionRefusal, SubscriptionRow};
use tokio_postgres::Client;
use tokio_postgres::{config::Host, Config, NoTls};

static CLONING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn connect_to(config: &Config) -> Client {
    let (client, connection) = config.connect(NoTls).await.unwrap();
    tokio::spawn(async move { connection.await.unwrap() });
    client
}

/// A fresh database for one test, cloned from the migrated `nntune_ci`.
async fn database(name: &str) -> Client {
    let mut config: Config = std::env::var("NNTUNE_TEST_DATABASE_URL")
        .expect("requires the disposable Actions database")
        .parse()
        .unwrap();
    assert!(config.get_hostaddrs().is_empty());
    assert!(matches!(config.get_hosts(), [Host::Tcp(host)]
        if matches!(host.as_str(), "localhost" | "127.0.0.1" | "::1")));
    assert!(name.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'));
    config.dbname("postgres");
    {
        let _one_at_a_time = CLONING.lock().await;
        let admin = connect_to(&config).await;
        for statement in [
            format!("DROP DATABASE IF EXISTS {name} WITH (FORCE)"),
            format!("CREATE DATABASE {name} TEMPLATE nntune_ci"),
        ] {
            admin.batch_execute(&statement).await.unwrap();
        }
    }
    config.dbname(name);
    let client = connect_to(&config).await;
    client
        .batch_execute("SET statement_timeout = '10s'")
        .await
        .unwrap();
    client
}

const NOW: u64 = 1_796_212_800;
const ADMIN: &str = "zz-op-admin";
const IP: &str = "198.51.100.7";

fn input(price_cents: u32) -> PlanInput {
    PlanInput {
        price_cents,
        stream_hours_month: 40,
        max_concurrent_streams: 2,
        hidden: true,
        enabled: true,
    }
}

fn email(user: &str) -> String {
    format!("{user}@example.test")
}

async fn fresh(client: &Client, prefix: &str, members: &[&str]) {
    client
        .batch_execute(&format!(
            "DELETE FROM users WHERE id LIKE '{prefix}%';
             DELETE FROM plan_prices WHERE plan_id LIKE '{prefix}-%';
             DELETE FROM plans WHERE id LIKE '{prefix}-%';
             INSERT INTO users (id, email, created_at, role) \
               VALUES ('{ADMIN}', '{ADMIN}@example.test', 1, 'admin') ON CONFLICT DO NOTHING;"
        ))
        .await
        .unwrap();
    for user in members {
        client
            .execute(
                "INSERT INTO users (id, email, created_at) VALUES ($1, $2, 1)",
                &[user, &email(user)],
            )
            .await
            .unwrap();
    }
}

async fn put(client: &mut Client, plan: &str, input: PlanInput) -> OwnerPlan {
    match put_plan_on(client, ADMIN, plan, input, IP, NOW)
        .await
        .unwrap()
    {
        PlanOutcome::Saved(plan) => plan,
        PlanOutcome::ActorNotAdmin => panic!("admin refused"),
    }
}

async fn assign(
    client: &mut Client,
    user: &str,
    plan: &str,
    ends_at: Option<i64>,
) -> AssignOutcome {
    assign_plan_on(client, ADMIN, &email(user), plan, ends_at, IP, NOW)
        .await
        .unwrap()
}

/// The entitlement every play, catalogue read and request resolves, read
/// through the shared live-subscription statement.
async fn entitlement(client: &Client, user: &str, at: u64) -> (EffectivePlan, bool) {
    let row = client
        .query_opt(billing::subscription_live_select_statement(), &[&user])
        .await
        .unwrap();
    let effective = match &row {
        None => resolve_effective_plan(None, at as i64),
        Some(row) => {
            let plan_id: String = row.get("plan_id");
            let status: String = row.get("status");
            let view = SubscriptionView {
                plan_id: &plan_id,
                status: &status,
                cancel_at_period_end: row.get("cancel_at_period_end"),
                paid_through_at_unix: row.get("paid_through_at_unix"),
                grace_until_unix: row.get("grace_until_unix"),
                current_period_end_unix: row.get("current_period_end_unix"),
            };
            resolve_effective_plan(Some(view), at as i64)
        }
    };
    let ever_paid: bool = client
        .query_one(billing::subscription_ever_paid_statement(), &[&user])
        .await
        .unwrap()
        .get("ever_paid");
    (effective, ever_paid)
}

async fn stripe_subscription(client: &Client, user: &str, plan: &str, status: &str, price: &str) {
    client
        .execute(
            "INSERT INTO subscriptions (user_id, stripe_subscription_id, stripe_customer_id, \
               stripe_subscription_item_id, stripe_price_id, plan_id, status, paid_through_at) \
             VALUES ($1, 'sub_' || $1, 'cus_' || $1, 'si_' || $1, $2, $3, $4, \
               CASE WHEN $4 = 'active' THEN clock_timestamp() + interval '1 day' END)",
            &[&user, &price, &plan, &status],
        )
        .await
        .unwrap();
}

async fn assignment_prices(client: &Client) -> Vec<(String, i32)> {
    client
        .query(
            "SELECT user_id, price_cents FROM plan_assignments WHERE user_id LIKE 'opc-%' ORDER BY 1",
            &[],
        )
        .await
        .unwrap()
        .iter()
        .map(|row| (row.get(0), row.get(1)))
        .collect()
}

async fn binding_selectable(client: &Client) -> bool {
    let sql = format!(
        "{} WHERE pp.stripe_price_id = 'price_opc_old'",
        crate::billing_reconcile::price_bindings_select_statement()
    );
    client.query_one(&sql, &[]).await.unwrap().get("selectable")
}

#[tokio::test]
async fn owner_plan_entitles_its_member_until_the_term_ends_and_only_that_member() {
    let mut client = database("owner_plans_owner_plan_entitles_its_member_until_t").await;
    fresh(&client, "opa", &["opa-one", "opa-two"]).await;
    put(&mut client, "opa-vip", input(0)).await;
    for user in ["opa-one", "opa-two"] {
        assert!(matches!(
            assign(&mut client, user, "opa-vip", None).await,
            AssignOutcome::Assigned(_)
        ));
    }
    let (open, _) = entitlement(&client, "opa-one", NOW).await;
    assert_eq!(
        open,
        EffectivePlan {
            plan: "opa-vip".into(),
            entitled: true
        }
    );

    let ended_at = NOW + 10;
    let EndOutcome::Ended(ended) = end_assignment_on(&mut client, ADMIN, "opa-one", IP, ended_at)
        .await
        .unwrap()
    else {
        panic!("active term must end");
    };
    assert_eq!(
        (ended.ends_at, ended.active),
        (Some(ended_at as i64), false)
    );
    let (before, _) = entitlement(&client, "opa-one", ended_at - 1).await;
    assert!(before.entitled, "the term holds until its end instant");
    let (after, ever_paid) = entitlement(&client, "opa-one", ended_at).await;
    assert!(!after.entitled);
    assert!(
        ever_paid,
        "an ended term reads as lapsed, not never subscribed"
    );
    assert_eq!(
        crate::playback::subscription_refusal(&after, ever_paid),
        Some(crate::playback::SubscriptionRefusal::Lapsed)
    );

    let (other, _) = entitlement(&client, "opa-two", ended_at + 1_000).await;
    assert!(
        other.entitled,
        "ending one member's term must not touch another's"
    );
    let plan_rows: i64 = client
        .query_one("SELECT count(*) FROM plans WHERE id = 'opa-vip'", &[])
        .await
        .unwrap()
        .get(0);
    assert_eq!(plan_rows, 1, "ending a term keeps the plan");
    let kept: i64 = client
        .query_one(
            "SELECT count(*) FROM plan_assignments WHERE user_id = 'opa-one'",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(kept, 1, "ending a term keeps the row");

    let EndOutcome::Ended(again) =
        end_assignment_on(&mut client, ADMIN, "opa-one", IP, ended_at + 500)
            .await
            .unwrap()
    else {
        panic!("an ended term answers again");
    };
    assert_eq!(
        again.ends_at,
        Some(ended_at as i64),
        "ending twice changes nothing"
    );
    let audited: i64 = client
        .query_one(
            "SELECT count(*) FROM audit_log WHERE action = $1 AND details->>'subject_user_id' = 'opa-one'",
            &[&ASSIGNMENT_ENDED_AUDIT_ACTION],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(audited, 1);
    assert_eq!(
        end_assignment_on(&mut client, ADMIN, "opa-nobody", IP, NOW)
            .await
            .unwrap(),
        EndOutcome::NoAssignment
    );
}

#[tokio::test]
async fn paid_subscription_outranks_a_term_and_reinstates_an_ended_member() {
    let mut client = database("owner_plans_paid_subscription_outranks_a_term_and_").await;
    fresh(&client, "opb", &["opb-ended", "opb-checkout"]).await;
    put(&mut client, "opb-vip", input(0)).await;
    assign(&mut client, "opb-ended", "opb-vip", None).await;
    end_assignment_on(&mut client, ADMIN, "opb-ended", IP, NOW)
        .await
        .unwrap();
    assert!(!entitlement(&client, "opb-ended", NOW + 1).await.0.entitled);
    stripe_subscription(&client, "opb-ended", "plus", "active", "price_opb").await;
    assert_eq!(
        entitlement(&client, "opb-ended", NOW + 1).await.0,
        EffectivePlan {
            plan: "plus".into(),
            entitled: true
        },
        "a paid subscription reinstates a member whose term ended"
    );

    assign(&mut client, "opb-checkout", "opb-vip", None).await;
    stripe_subscription(&client, "opb-checkout", "plus", "incomplete", "price_opb").await;
    assert_eq!(
        entitlement(&client, "opb-checkout", NOW + 1).await.0,
        EffectivePlan {
            plan: "opb-vip".into(),
            entitled: true
        },
        "a half-started checkout must not hide a running term"
    );
    let rows = client
        .query(
            billing::subscription_live_select_statement(),
            &[&"opb-checkout"],
        )
        .await
        .unwrap();
    assert_eq!(rows.len(), 1, "the live statement returns one row");
}

/// The member's own subscription, as the billing page is told about it.
async fn own_status(client: &Client, user: &str) -> Option<String> {
    client
        .query_opt(billing::subscription_own_status_statement(), &[&user])
        .await
        .unwrap()
        .map(|row| row.get("status"))
}

#[tokio::test]
async fn an_open_term_outranks_a_stale_past_due_or_unpaid_payment() {
    let mut client = database("owner_plans_open_term_outranks_stale_payment").await;
    fresh(&client, "opd", &["opd-past-due", "opd-unpaid", "opd-ended"]).await;
    put(&mut client, "opd-vip", input(0)).await;
    for (user, status) in [("opd-past-due", "past_due"), ("opd-unpaid", "unpaid")] {
        assign(&mut client, user, "opd-vip", None).await;
        assert_eq!(own_status(&client, user).await, None, "assignment only");
        stripe_subscription(&client, user, "plus", "canceled", "price_opd").await;
        assert_eq!(own_status(&client, user).await.as_deref(), Some("canceled"));
        client
            .execute(
                "UPDATE subscriptions SET stripe_subscription_id = 'sub_old_' || user_id WHERE user_id = $1",
                &[&user],
            )
            .await
            .unwrap();
        stripe_subscription(&client, user, "plus", status, "price_opd").await;
        assert_eq!(
            own_status(&client, user).await.as_deref(),
            Some(status),
            "an unfinished subscription comes before an old canceled one"
        );
        assert_eq!(
            entitlement(&client, user, NOW + 1).await.0,
            EffectivePlan {
                plan: "opd-vip".into(),
                entitled: true
            },
            "an open term keeps {status} member {user} listening"
        );
    }

    assign(&mut client, "opd-ended", "opd-vip", None).await;
    end_assignment_on(&mut client, ADMIN, "opd-ended", IP, NOW)
        .await
        .unwrap();
    stripe_subscription(&client, "opd-ended", "plus", "past_due", "price_opd").await;
    let chosen: String = client
        .query_one(
            billing::subscription_live_select_statement(),
            &[&"opd-ended"],
        )
        .await
        .unwrap()
        .get("status");
    assert_eq!(
        chosen, "past_due",
        "an ended term leaves a past_due payment and its grace in charge"
    );
}

/// What the library and catalogue gate reads, through the Worker's statements.
async fn member_access(client: &Client, user: &str) -> MemberAccess {
    let live = client
        .query_opt(billing::subscription_live_select_statement(), &[&user])
        .await
        .unwrap();
    let standing = client
        .query_one(&billing::member_standing_statement(), &[&user])
        .await
        .unwrap();
    MemberAccess {
        subscription: live.map(|row| SubscriptionRow {
            plan_id: row.get("plan_id"),
            status: row.get("status"),
            cancel_at_period_end: row.get("cancel_at_period_end"),
            paid_through_at_unix: row.get("paid_through_at_unix"),
            grace_until_unix: row.get("grace_until_unix"),
            current_period_end_unix: row.get("current_period_end_unix"),
        }),
        ever_paid: standing.get("ever_paid"),
        admin: standing.get("admin"),
    }
}

#[tokio::test]
async fn missing_payment_closes_browsing_with_or_without_a_term() {
    const DAY: i64 = 86_400;
    // The database compares payments with its own clock, so these times are real.
    let clock = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let now = clock as i64;
    let old = now - 90 * DAY;
    // member, payment (status, paid through, grace until), term ends, browsing refused, play refused
    type Payment = Option<(&'static str, i64, Option<i64>)>;
    let past_grace: Payment = Some(("past_due", old, Some(old + DAY)));
    let cases: [(&str, Payment, Option<Option<i64>>, bool, bool); 12] = [
        ("opi-never", None, None, false, true),
        (
            "opi-canceled",
            Some(("canceled", old, None)),
            None,
            true,
            true,
        ),
        ("opi-unpaid", Some(("unpaid", old, None)), None, true, true),
        ("opi-past-grace", past_grace, None, true, true),
        ("opi-ended", None, Some(Some(now)), true, true),
        (
            "opi-ended-canceled",
            Some(("canceled", old, None)),
            Some(Some(now)),
            true,
            true,
        ),
        (
            "opi-ended-past-grace",
            past_grace,
            Some(Some(now)),
            true,
            true,
        ),
        (
            "opi-ended-active",
            Some(("active", now + DAY, None)),
            Some(Some(now)),
            false,
            false,
        ),
        (
            "opi-ended-settling",
            Some(("active", now - 60, None)),
            Some(Some(now)),
            false,
            false,
        ),
        (
            "opi-ended-in-grace",
            Some(("past_due", now - DAY, Some(now + DAY))),
            Some(Some(now)),
            false,
            false,
        ),
        ("opi-open", None, Some(None), false, false),
        (
            "opi-dated",
            None,
            Some(Some(now + 3_650 * DAY)),
            false,
            false,
        ),
    ];
    let mut client = database("owner_plans_missing_payment_closes_browsing").await;
    fresh(&client, "opi", &cases.map(|(user, ..)| user)).await;
    put(&mut client, "opi-vip", input(0)).await;
    for (user, payment, term, ..) in cases {
        if let Some((status, paid, grace)) = payment {
            client
                .execute(
                    "INSERT INTO subscriptions (user_id, stripe_subscription_id, stripe_customer_id, \
                       stripe_subscription_item_id, stripe_price_id, plan_id, status, paid_through_at, grace_until) \
                     VALUES ($1, 'sub_' || $1, 'cus_' || $1, 'si_' || $1, 'price_opi', 'plus', $2, \
                       to_timestamp($3::bigint), to_timestamp($4::bigint))",
                    &[&user, &status, &paid, &grace],
                )
                .await
                .unwrap();
        }
        if let Some(ends_at) = term {
            assign(&mut client, user, "opi-vip", None).await;
            client
                .execute(
                    "UPDATE plan_assignments SET ends_at = $2 WHERE user_id = $1",
                    &[&user, &ends_at],
                )
                .await
                .unwrap();
        }
    }
    for (user, _, _, browsing_refused, play_refused) in cases {
        let access = member_access(&client, user).await;
        assert_eq!(
            access.browse_refusal(now),
            browsing_refused.then_some(SubscriptionRefusal::Lapsed),
            "{user}: {access:?}"
        );
        let (effective, ever_paid) = entitlement(&client, user, clock).await;
        assert_eq!(
            subscription_refusal(&effective, ever_paid).is_some(),
            play_refused,
            "{user} playback"
        );
    }
    client
        .execute(
            "UPDATE users SET role = 'admin' WHERE id = 'opi-ended'",
            &[],
        )
        .await
        .unwrap();
    assert_eq!(
        member_access(&client, "opi-ended")
            .await
            .browse_refusal(now),
        None,
        "an ended term never closes an admin's library"
    );
}

#[tokio::test]
async fn price_edits_never_change_a_term_or_a_continuing_subscription() {
    let mut client = database("owner_plans_price_edits_never_change_a_term_or_a_c").await;
    fresh(&client, "opc", &["opc-old", "opc-new", "opc-payer"]).await;
    put(&mut client, "opc-vip", input(500)).await;
    assign(&mut client, "opc-old", "opc-vip", None).await;
    put(&mut client, "opc-vip", input(900)).await;
    assign(&mut client, "opc-new", "opc-vip", None).await;
    assert_eq!(
        assignment_prices(&client).await,
        [("opc-new".to_string(), 900), ("opc-old".to_string(), 500)],
        "a later price edit leaves a continuing member's price; a new assignment takes the current one"
    );
    assign(&mut client, "opc-old", "opc-vip", None).await;
    assert_eq!(
        assignment_prices(&client).await[1].1,
        900,
        "a plan change takes the current price"
    );

    // A continuing Stripe subscription keeps its price id; checkout follows
    // the plan's current price only once a matching price is bound.
    put(
        &mut client,
        "opc-pay",
        PlanInput {
            hidden: false,
            ..input(800)
        },
    )
    .await;
    client
        .batch_execute(
            "INSERT INTO plan_prices (stripe_price_id, plan_id, currency, price_cents, billing_interval, livemode, selectable) \
             VALUES ('price_opc_old', 'opc-pay', 'usd', 800, 'month', FALSE, TRUE)",
        )
        .await
        .unwrap();
    stripe_subscription(&client, "opc-payer", "opc-pay", "active", "price_opc_old").await;
    assert!(binding_selectable(&client).await);
    put(
        &mut client,
        "opc-pay",
        PlanInput {
            hidden: false,
            ..input(1000)
        },
    )
    .await;
    assert!(
        !binding_selectable(&client).await,
        "the old price no longer matches the plan, so checkout cannot pick it"
    );
    client
        .batch_execute(
            "UPDATE plan_prices SET selectable = FALSE WHERE stripe_price_id = 'price_opc_old'; \
             INSERT INTO plan_prices (stripe_price_id, plan_id, currency, price_cents, billing_interval, livemode, selectable) \
             VALUES ('price_opc_new', 'opc-pay', 'usd', 1000, 'month', FALSE, TRUE)",
        )
        .await
        .unwrap();
    let new_selectable: bool = client
        .query_one(
            &format!(
                "{} WHERE pp.stripe_price_id = 'price_opc_new'",
                crate::billing_reconcile::price_bindings_select_statement()
            ),
            &[],
        )
        .await
        .unwrap()
        .get("selectable");
    assert!(new_selectable, "checkout uses the new selectable price");
    let kept: String = client
        .query_one(
            "SELECT stripe_price_id FROM subscriptions WHERE user_id = 'opc-payer'",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(
        kept, "price_opc_old",
        "a continuing subscription keeps its price"
    );

    // A hidden or disabled plan is never selectable, binding or not.
    for (hidden, enabled) in [(true, true), (false, false)] {
        put(
            &mut client,
            "opc-pay",
            PlanInput {
                hidden,
                enabled,
                ..input(1000)
            },
        )
        .await;
        let still: bool = client
            .query_one(
                &format!(
                    "{} WHERE pp.stripe_price_id = 'price_opc_new'",
                    crate::billing_reconcile::price_bindings_select_statement()
                ),
                &[],
            )
            .await
            .unwrap()
            .get("selectable");
        assert!(!still, "hidden={hidden} enabled={enabled}");
    }
}

#[tokio::test]
async fn assignment_refuses_free_unknown_and_disabled_plans_and_unknown_members() {
    let mut client = database("owner_plans_assignment_refuses_free_unknown_and_di").await;
    fresh(&client, "opd", &["opd-member", "opd-gone"]).await;
    put(
        &mut client,
        "opd-off",
        PlanInput {
            enabled: false,
            ..input(0)
        },
    )
    .await;
    put(&mut client, "opd-on", input(0)).await;
    for plan in ["free", "opd-nope", "opd-off"] {
        assert_eq!(
            assign(&mut client, "opd-member", plan, None).await,
            AssignOutcome::PlanNotAssignable,
            "{plan}"
        );
    }
    client
        .execute(
            "UPDATE users SET deleting_at = now() WHERE id = 'opd-gone'",
            &[],
        )
        .await
        .unwrap();
    assert_eq!(
        assign(&mut client, "opd-gone", "opd-on", None).await,
        AssignOutcome::MemberMissing
    );
    assert_eq!(
        assign(&mut client, "opd-nobody", "opd-on", None).await,
        AssignOutcome::MemberMissing
    );
    assert!(matches!(
        assign(&mut client, "opd-member", "opd-on", Some(NOW as i64 + 60)).await,
        AssignOutcome::Assigned(_)
    ));
    let none: i64 = client
        .query_one(
            "SELECT count(*) FROM plan_assignments WHERE user_id IN ('opd-gone')",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(none, 0);
}

#[tokio::test]
async fn only_an_admin_can_write_plans_and_terms() {
    let mut client = database("owner_plans_only_an_admin_can_write_plans_and_term").await;
    fresh(&client, "ope", &["ope-member"]).await;
    assert_eq!(
        put_plan_on(&mut client, "ope-member", "ope-vip", input(0), IP, NOW)
            .await
            .unwrap(),
        PlanOutcome::ActorNotAdmin
    );
    put(&mut client, "ope-vip", input(0)).await;
    assert_eq!(
        assign_plan_on(
            &mut client,
            "ope-member",
            &email("ope-member"),
            "ope-vip",
            None,
            IP,
            NOW
        )
        .await
        .unwrap(),
        AssignOutcome::ActorNotAdmin
    );
    assert_eq!(
        end_assignment_on(&mut client, "ope-member", "ope-member", IP, NOW)
            .await
            .unwrap(),
        EndOutcome::ActorNotAdmin
    );
}

#[tokio::test]
async fn owner_list_counts_active_members_and_reports_usage_without_the_free_plan() {
    let mut client = database("owner_plans_owner_list_counts_active_members_and_r").await;
    fresh(&client, "opf", &["opf-one", "opf-two"]).await;
    put(&mut client, "opf-vip", input(0)).await;
    assign(&mut client, "opf-one", "opf-vip", None).await;
    assign(&mut client, "opf-two", "opf-vip", None).await;
    end_assignment_on(&mut client, ADMIN, "opf-two", IP, NOW)
        .await
        .unwrap();
    let month = crate::ledger::period_month_for_timestamp(NOW);
    client
        .execute(
            "INSERT INTO stream_play_ledger (idempotency_key, user_id, track_id, period_month, \
               stream_seconds, bytes_served, recorded_at) \
             VALUES ('play:opf-one:t:1', 'opf-one', 't', $1, 10, 480000, 1)",
            &[&month],
        )
        .await
        .unwrap();
    client
        .batch_execute(&format!(
            "INSERT INTO track_requests (id, target_kind, target_mbid, title, status, created_at) \
               VALUES ('opf-req', 'recording', '7a1c0e1e-0000-4000-8000-0000000000f1', 'T', 'open', {NOW});
             INSERT INTO track_request_supporters (request_id, user_id, requested_at) \
               VALUES ('opf-req', 'opf-one', {NOW});"
        ))
        .await
        .unwrap();
    let read = owner_plans_on(&client, NOW + 5).await.unwrap();
    assert!(read.plans.iter().all(|plan| plan.id != "free"));
    let vip = read.plans.iter().find(|plan| plan.id == "opf-vip").unwrap();
    assert_eq!((vip.members, vip.hidden, vip.enabled), (1, true, true));
    let one = read
        .assignments
        .iter()
        .find(|a| a.user_id == "opf-one")
        .unwrap();
    assert_eq!(
        (
            one.stream_seconds_month,
            one.requests_month,
            one.active,
            one.email.as_str()
        ),
        (10, 1, true, "opf-one@example.test")
    );
    let two = read
        .assignments
        .iter()
        .find(|a| a.user_id == "opf-two")
        .unwrap();
    assert!(!two.active);
    client
        .batch_execute("DELETE FROM track_requests WHERE id = 'opf-req'")
        .await
        .unwrap();
}

#[tokio::test]
async fn erasing_a_member_removes_their_term_and_keeps_the_plan() {
    let mut client = database("owner_plans_erasing_a_member_removes_their_term_an").await;
    fresh(&client, "opg", &["opg-member"]).await;
    put(&mut client, "opg-vip", input(0)).await;
    assign(&mut client, "opg-member", "opg-vip", None).await;
    client
        .execute("DELETE FROM users WHERE id = 'opg-member'", &[])
        .await
        .unwrap();
    let left: i64 = client
        .query_one(
            "SELECT (SELECT count(*) FROM plan_assignments WHERE user_id = 'opg-member') \
                  + (SELECT count(*) FROM plans WHERE id = 'opg-vip' ) * 10",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(left, 10, "no term remains, the plan does");
}

#[tokio::test]
async fn assigned_member_requests_on_the_owner_plan_quota_until_the_term_ends() {
    use crate::track_requests::{create_on, month_window, Allowance, CreateOutcome, TargetKind};
    let mut client = database("owner_plans_assigned_member_requests_quota").await;
    super::seed(&client).await;
    fresh(&client, "oph", &["oph-member"]).await;
    put(&mut client, "oph-vip", input(0)).await;
    client
        .batch_execute(
            "INSERT INTO plan_features (plan_id, feature, enabled, monthly_quota, updated_at) \
             VALUES ('oph-vip', 'track_requests', TRUE, 2, 0)",
        )
        .await
        .unwrap();
    assign(&mut client, "oph-member", "oph-vip", None).await;
    let allowance = Allowance::Monthly {
        plan_id: "oph-vip".into(),
        limit: 2,
    };
    let month = month_window(NOW);
    let song = super::target(TargetKind::Recording, super::SONG_A);
    assert_eq!(
        create_on(
            &mut client,
            "oph-member",
            &song,
            allowance.clone(),
            month,
            NOW,
            "oph-req",
            async || Ok(false)
        )
        .await
        .unwrap(),
        CreateOutcome::Created("oph-req".into()),
        "an assigned member spends the owner plan's request quota"
    );
    end_assignment_on(&mut client, ADMIN, "oph-member", IP, NOW + 1)
        .await
        .unwrap();
    let song_b = super::target(TargetKind::Recording, super::SONG_B);
    assert_eq!(
        create_on(
            &mut client,
            "oph-member",
            &song_b,
            allowance,
            month,
            NOW + 2,
            "oph-req-2",
            async || Ok(false)
        )
        .await
        .unwrap(),
        CreateOutcome::NotEligible,
        "an ended term refuses new requests"
    );
}
