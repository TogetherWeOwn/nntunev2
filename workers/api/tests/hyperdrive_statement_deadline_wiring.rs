//! Worker sockets cannot be constructed natively. These source pins prove every
//! PgStore statement runs inside the per-method bound, complementing the
//! connect-time pins in hyperdrive_store_deadline_wiring.rs (which this file
//! must not duplicate: connect keeps its own dial/total budgets plus SET).
//!
//! Builder contract: PgStore::bounded(operation, timeout_ms) races one store
//! operation against the shared with_deadline helper, expiring to the opaque
//! StoreError. Every `Store for PgStore` method and `SingleUseStore::claim`
//! must await exactly one Self::bounded call with TOTAL_TIMEOUT_MS whose
//! async block contains that method's connects — self.connect(), the
//! self.connect_mirror() the catalogue reads use, or (catalogue_library)
//! both — plus all of its statements (connects and statements share one
//! bound: finishing one statement must not unbind a later stalled one).
//! Signup lookup then resolves explicit expiry through a separately bounded
//! best-effort audit, so audit failure cannot overwrite a completed denial.
//! Hyperdrive RESETs pooled backends, so these races bound statements where
//! they run.
//!
//! Breaks caught: a new Store method that connects without the seam, a
//! method that bounds an empty block while its statements run outside it,
//! a client that escapes the seam for a later statement, a rate-limit
//! pair that compensates in Rust instead of one transaction, a fresh
//! timeout literal instead of the vault total, or expiry that formats
//! driver detail instead of returning the opaque error.

fn production() -> String {
    let source = include_str!("../src/worker_entry.rs")
        .split_once("#[cfg(test)]")
        .expect("worker_entry test-module boundary")
        .0;
    // Keep string literals intact while removing comments, then normalize
    // whitespace. Quotes are still tracked by the delimiter scanner below.
    let bytes = source.as_bytes();
    let mut out = String::new();
    let mut i = 0;
    let mut quoted = false;
    let mut block_depth = 0;
    while i < bytes.len() {
        if block_depth > 0 {
            if bytes[i..].starts_with(b"/*") {
                block_depth += 1;
                i += 2;
            } else if bytes[i..].starts_with(b"*/") {
                block_depth -= 1;
                i += 2;
            } else {
                i += 1;
            }
        } else if quoted {
            if bytes[i] == b'\\' && i + 1 < bytes.len() {
                out.push(bytes[i] as char);
                out.push(bytes[i + 1] as char);
                i += 2;
            } else {
                quoted = bytes[i] != b'"';
                out.push(bytes[i] as char);
                i += 1;
            }
        } else if bytes[i..].starts_with(b"//") {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
        } else if bytes[i..].starts_with(b"/*") {
            block_depth = 1;
            i += 2;
        } else {
            quoted = bytes[i] == b'"';
            out.push(bytes[i] as char);
            i += 1;
        }
    }
    out.chars().filter(|ch| !ch.is_whitespace()).collect()
}

struct Call<'a> {
    args: Vec<&'a str>,
    after: &'a str,
}

// Split Rust call arguments on top-level commas only. Nested async blocks,
// json!/format! strings, and closures with nested calls remain single arguments.
fn calls<'a>(source: &'a str, name: &str) -> Vec<Call<'a>> {
    let needle = format!("{name}(");
    source
        .match_indices(&needle)
        .map(|(offset, _)| {
            let start = offset + needle.len();
            let mut arg_start = start;
            let mut depth = 1;
            let mut quoted = false;
            let mut escaped = false;
            let mut args = Vec::new();
            for (i, byte) in source.bytes().enumerate().skip(start) {
                if quoted {
                    if escaped {
                        escaped = false;
                    } else if byte == b'\\' {
                        escaped = true;
                    } else if byte == b'"' {
                        quoted = false;
                    }
                    continue;
                }
                match byte {
                    b'"' => quoted = true,
                    b'(' | b'{' | b'[' => depth += 1,
                    b')' | b'}' | b']' => {
                        depth -= 1;
                        if depth == 0 {
                            if i > arg_start {
                                args.push(&source[arg_start..i]);
                            }
                            return Call {
                                args,
                                after: &source[i + 1..],
                            };
                        }
                    }
                    b',' if depth == 1 => {
                        args.push(&source[arg_start..i]);
                        arg_start = i + 1;
                    }
                    _ => {}
                }
            }
            panic!("unclosed {name} call")
        })
        .collect()
}

fn function_body<'a>(source: &'a str, declaration: &str) -> &'a str {
    let signature = source
        .split_once(declaration)
        .expect("production function exists")
        .1;
    let start = signature.find('{').expect("function body starts");
    let mut depth = 0;
    let mut quoted = false;
    let mut escaped = false;
    for (i, byte) in signature.bytes().enumerate().skip(start) {
        if quoted {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                quoted = false;
            }
        } else {
            match byte {
                b'"' => quoted = true,
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        return &signature[start..=i];
                    }
                }
                _ => {}
            }
        }
    }
    panic!("unclosed function body")
}

fn method_name(piece: &str) -> &str {
    piece
        .split_once('(')
        .expect("method piece starts with a name")
        .0
}

fn assert_bounded(piece: &str, name: &str) {
    let (seam, budget, connection) = if name == "try_observe_invite_expiry" {
        (
            "PgStore::bounded",
            "AUDIT_BUDGET_MS",
            "client.transaction()",
        )
    } else if name == "catalogue_suggest" {
        // Typeahead gives up early; the statement timeout matches the race.
        (
            "Self::bounded",
            "suggest_cache::BUDGET_MS",
            "self.connect()",
        )
    } else if name == "play_counts" {
        // Counts are optional on a page, so a slow read gives up early.
        (
            "Self::bounded",
            "crate::play_counts::READ_TIMEOUT_MS",
            "self.connect()",
        )
    } else if name == "record_play_signal" {
        // The detector's write rides beside the Stream fetch and gives up early.
        (
            "Self::bounded",
            "crate::ripping::SIGNAL_TIMEOUT_MS",
            "self.connect()",
        )
    } else if name == "group_editions" {
        // Card covers only add to a list, so a slow read gives up early.
        ("Self::bounded", "COVER_READ_MS", "self.connect_mirror()")
    } else if name == "live_match" {
        // TWO Music abandons a live request after 8 s.
        ("Self::bounded", "LIVE_MATCH_TIMEOUT_MS", "self.connect()")
    } else {
        ("Self::bounded", "TOTAL_TIMEOUT_MS", "self.connect()")
    };
    let bounded = calls(piece, seam);
    assert_eq!(
        bounded.len(),
        1,
        "{name} must race exactly one operation through {seam}"
    );
    let call = &bounded[0];
    assert_eq!(
        call.args.len(),
        2,
        "{name} must pass (operation, budget) to Self::bounded"
    );
    assert!(
        call.args[0].starts_with("async{"),
        "{name} must bound one async operation"
    );
    // App-only, mirror-only, or (catalogue_library) both: every connect
    // the method runs must sit inside the bound operation, sharing the one
    // TOTAL_TIMEOUT_MS race with the statements.
    assert!(
        call.args[0].contains(connection)
            || (connection == "self.connect()"
                && (call.args[0].contains("self.connect_mirror()")
                    || call.args[0].contains("self.connect_owned()"))),
        "{name} must connect or open the audit transaction inside the bound operation"
    );
    assert_eq!(call.args[1], budget, "{name} must use its named budget");
    assert!(
        call.after.starts_with(".await"),
        "{name} must await the bound operation"
    );
    // Placement: every connect runs inside the bounded argument (the
    // remainder check below forbids both connect spellings outside it),
    // and no statement runs outside it either. A client that escapes the
    // seam — an extra connect, or a query/execute/transaction after the
    // awaited bound — fails here, not in production.
    let arg = call.args[0];
    let arg_start = arg.as_ptr() as usize - piece.as_ptr() as usize;
    let remainder = format!("{}{}", &piece[..arg_start], &piece[arg_start + arg.len()..]);
    for marker in [
        "self.connect()",
        "self.connect_mirror()",
        ".query",
        ".execute",
        ".batch_execute",
        ".transaction(",
        ".prepare",
        ".simple_query",
        ".commit(",
        ".rollback(",
        // Statement helpers are statement calls too: a client escaping
        // the seam into a helper is invisible to the driver markers.
        "claim_rate_limit_slot(",
        "rate_limit_exhausted(",
        "claim_open_rate_limit_slot(",
        "delete_expired_rate_limit_slots(",
    ] {
        assert!(
            !remainder.contains(marker),
            "{name} must run no statement outside the bound operation ({marker} escapes the seam)"
        );
    }
    // Durable escape rule: every statement, direct or via helper, needs an
    // await. The remainder keeps exactly one `.await` (the bounded call's
    // own: signatures cannot await, so the first one is it); strip it and
    // forbid any further await plus any handle use, so moving a helper
    // call after the awaited bound fails here, not in production.
    let awaited = ".await";
    let await_pos = remainder
        .find(awaited)
        .expect("the bounded call is awaited");
    let unawaited = format!(
        "{}{}",
        &remainder[..await_pos],
        &remainder[await_pos + awaited.len()..]
    );
    assert!(
        !unawaited.contains(awaited),
        "{name} must await nothing outside the bound operation (a second .await escapes the seam)"
    );
    for handle in ["&client", "&transaction"] {
        assert!(
            !unawaited.contains(handle),
            "{name} must use no client handle outside the bound operation ({handle} escapes the seam)"
        );
    }
}

#[test]
fn every_store_method_races_its_statements_through_the_shared_seam() {
    let source = production();
    assert_eq!(source.matches("reconcile_owned_subscription").count(), 1);
    assert!(source.contains("asyncfnreconcile_owned_subscription("));
    let store = source
        .split_once("implStoreforPgStore{")
        .expect("Store impl")
        .1
        .split_once("implSingleUseStoreforPgStore{")
        .expect("SingleUseStore impl bounds the Store impl")
        .0;
    let prototype_gate = "#[cfg(all(target_arch=\"wasm32\",feature=\"billing-owned-wasm-test\"))]";
    let prototype = format!("{prototype_gate}asyncfnstore_reconcile_outcome(");
    let owned_body = function_body(store, &prototype);
    assert!(owned_body.contains("self.store_reconcile_owned("));
    let release_gate =
        "#[cfg(not(all(target_arch=\"wasm32\",feature=\"billing-owned-wasm-test\")))]";
    let legacy_body = function_body(
        store,
        &format!("{release_gate}asyncfnstore_reconcile_outcome("),
    );
    assert!(legacy_body.contains("store_reconciled_subscription_statement()"));
    assert!(legacy_body.contains("insert_paid_invoice_history_statement()"));
    assert!(!legacy_body.contains("store_reconcile_owned("));
    let store = store.replacen(owned_body, "{}", 1);
    let mut pieces = store.split("asyncfn");
    pieces.next().expect("preamble before the first method");
    let pieces: Vec<&str> = pieces.collect();
    let names: Vec<&str> = pieces.iter().map(|piece| method_name(piece)).collect();
    // Anchors prove the splitter saw the whole impl, first method to last.
    for anchor in [
        "user_by_email",
        "replace_session_after_reauthentication",
        "reserve_rate_limit_pair",
        "reap_unverified_users",
    ] {
        assert!(
            names.contains(&anchor),
            "Store impl slice must contain {anchor}"
        );
    }
    assert_eq!(
        names
            .iter()
            .filter(|&&n| n == "store_reconcile_outcome")
            .count(),
        2
    );
    for gate in [prototype_gate, release_gate] {
        assert_eq!(
            store
                .matches(&format!("{gate}asyncfnstore_reconcile_outcome("))
                .count(),
            1
        );
    }
    for (index, piece) in pieces.iter().enumerate() {
        let name = method_name(piece);
        if name == "store_reconcile_outcome" && pieces[index - 1].ends_with(prototype_gate) {
            continue;
        }
        if name == "store_paid_reconcile_outcome" {
            assert!(function_body(piece, name).starts_with(
                "{self.store_reconcile_owned_inner(user_id.to_owned(),outcome.clone(),true,"
            ));
        } else if matches!(name, "like_delete" | "taste_delete") {
            let love_only = name == "like_delete";
            let body = function_body(piece, name);
            assert_eq!(
                body,
                format!("{{self.delete_preference(user_id,kind,target,{love_only}).await}}"),
                "{name} must delegate its entire operation to the bounded helper"
            );
        } else if name == "acquire_playback_lease" {
            assert_eq!(
                function_body(piece, name),
                "{self.acquire_private_aware_lease(user_id,session_id,track_id,play_id,now,continuation_deadline,takeover,max_streams,).await}",
                "lease acquisition must delegate its entire operation to the bounded helper"
            );
            assert_bounded(
                function_body(&source, "asyncfnacquire_private_aware_lease("),
                "acquire_private_aware_lease",
            );
        } else if name == "open_protected_play" {
            // A Stream service-binding call, not a statement: no database
            // client exists to escape the seam, so the whole body must be
            // the one bounded call.
            let body = function_body(piece, name);
            assert!(
                body.ends_with(
                    "Self::bounded(private_browser_custody::play_open(env,open),4_500).await}"
                ),
                "open_protected_play must race its one Stream call through Self::bounded"
            );
            assert!(
                !body.contains("connect"),
                "open_protected_play opens no database client"
            );
        } else if name == "invite_by_hash" {
            let lookup = function_body(piece, name)
                .strip_suffix("lookup.resolve(&mutclient).await}")
                .expect("lookup must end by handing off to the bounded expiry resolver");
            assert_bounded(lookup, name);
            let resolver = function_body(&source, "implInviteLookup{asyncfnresolve(");
            assert!(
                resolver.contains("try_observe_invite_expiry(client,invite.id).await;"),
                "the expiry resolver must hand its only awaited operation to the best-effort audit"
            );
            assert_eq!(resolver.matches(".await").count(), 1);
            assert_bounded(
                function_body(&source, "asyncfntry_observe_invite_expiry("),
                "try_observe_invite_expiry",
            );
        } else {
            assert_bounded(piece, name);
        }
    }
    assert_bounded(
        function_body(&source, "asyncfndelete_preference("),
        "delete_preference",
    );
}

#[test]
fn single_use_claim_races_its_statement_and_keeps_the_invalid_mapping() {
    let source = production();
    let single = source
        .split_once("implSingleUseStoreforPgStore{")
        .expect("SingleUseStore impl")
        .1
        .split_once("structDohDns")
        .expect("following item bounds the SingleUseStore impl")
        .0;
    assert_bounded(single, "claim");
    assert!(
        single.contains("AuthError::Invalid"),
        "claim must keep mapping store failure to AuthError::Invalid"
    );
}

#[test]
fn rate_limit_pair_commits_both_claims_in_one_cancellation_safe_transaction() {
    // Deadline expiry drops the raced future, so an Err-arm release written
    // inside it can never run: the pair must commit its delete plus both
    // claims in one database transaction (a dropped tokio-postgres
    // transaction rolls back) instead of compensating in Rust. PgStore
    // needs a Worker Env, so this source pin plus the seam drop test in
    // worker_entry.rs are the native proof; the drop itself is pinned by
    // hyperdrive_deadline.rs against the shared helper.
    let source = production();
    let store = source
        .split_once("implStoreforPgStore{")
        .expect("Store impl")
        .1
        .split_once("implSingleUseStoreforPgStore{")
        .expect("SingleUseStore impl bounds the Store impl")
        .0;
    let mut pieces = store.split("asyncfn");
    pieces.next().expect("preamble before the first method");
    let pair = pieces
        .find(|piece| method_name(piece) == "reserve_rate_limit_pair")
        .expect("pair piece");
    let in_transaction = pair
        .split_once(".transaction(")
        .expect("pair opens one transaction")
        .1;
    assert_eq!(
        in_transaction
            .matches("claim_open_rate_limit_slot(&transaction,")
            .count(),
        2,
        "both claims must run on the pair transaction handle"
    );
    assert_eq!(
        in_transaction
            .matches("rate_limit_exhausted(&transaction,")
            .count(),
        2,
        "both exhausted counts must run on the pair transaction handle"
    );
    assert!(
        in_transaction.contains("delete_expired_rate_limit_slots(&transaction,"),
        "the pair delete must run on the pair transaction handle"
    );
    assert!(
        in_transaction.contains(".commit("),
        "an allowed pair must commit both claims together"
    );
    assert!(
        in_transaction.contains(".rollback("),
        "a denied pair must roll back instead of compensating in Rust"
    );
    assert!(
        !pair.contains("release_rate_limit_slot"),
        "no Err-arm release may remain: rollback owns pair atomicity"
    );
    assert!(
        !source.contains("release_rate_limit_slot"),
        "the compensating helper is deleted, not just unused"
    );
}

#[test]
fn account_deleting_probe_runs_unnamed_with_a_text_owner() {
    let source = production();
    let probe = function_body(&source, "asyncfnaccount_deleting(");
    let queries = calls(probe, ".query_typed_opt");
    assert_eq!(queries.len(), 1, "the pooled probe must run unnamed");
    assert_eq!(
        queries[0].args.as_slice(),
        [
            "crate::account_deletion::ACCOUNT_DELETING_PROBE_SQL",
            "&[(&user_id,Type::TEXT)]",
        ]
    );
}

#[test]
fn private_trial_ingest_statements_run_unnamed() {
    // The API Clippy check covers the caller, but does not lint its ingest dependency.
    for (module, source) in [
        (
            "upload handoff",
            include_str!("../../ingest/src/multipart/session_upload.rs"),
        ),
        (
            "completion and replay",
            include_str!("../../ingest/src/digest_candidate_store/outcome.rs"),
        ),
        (
            "digest inventory",
            include_str!("../../ingest/src/digest_candidate_store/inventory.rs"),
        ),
        (
            "catalogue publication",
            include_str!("../../ingest/src/catalogue_publication.rs"),
        ),
    ] {
        let source: String = source.chars().filter(|ch| !ch.is_whitespace()).collect();
        for named in [
            ".prepare",
            ".prepare_typed",
            ".query",
            ".query_one",
            ".query_opt",
            ".query_raw",
            ".execute",
            ".execute_raw",
        ] {
            let called = source.match_indices(named).any(|(start, _)| {
                let suffix = &source[start + named.len()..];
                suffix.starts_with('(') || suffix.starts_with("::<")
            });
            assert!(!called, "{module} must not use {named}");
        }
    }
}

#[test]
fn mint_path_statements_run_unnamed_through_query_typed() {
    // TWO-222: tokio-postgres names prepared statements `sN` per isolate, and
    // a named statement can collide on, or go missing from, a
    // Hyperdrive-pooled backend between round-trips. The mint seam's three
    // statements must stay unnamed (`query_typed`); reverting any of them to
    // a named-preparing call fails here, not as a staging 500.
    let source = production();
    let store = source
        .split_once("implStoreforPgStore{")
        .expect("Store impl")
        .1
        .split_once("implSingleUseStoreforPgStore{")
        .expect("SingleUseStore impl bounds the Store impl")
        .0;
    let mut pieces = store.split("asyncfn");
    pieces.next().expect("preamble before the first method");
    let pieces: Vec<&str> = pieces.collect();
    for name in [
        "user_by_email",
        "insert_user",
        "insert_session",
        "private_session_active",
    ] {
        let piece = pieces
            .iter()
            .find(|piece| method_name(piece) == name)
            .unwrap_or_else(|| panic!("{name} piece"));
        assert_eq!(
            piece.matches(".query_typed(").count(),
            1,
            "{name} must run exactly one unnamed query_typed statement"
        );
        for named in [
            ".query(",
            ".query_one(",
            ".query_opt(",
            ".query_raw(",
            ".execute(",
            ".execute_raw(",
            ".prepare",
        ] {
            assert!(
                !piece.contains(named),
                "{name} must not run a named prepared statement ({named})"
            );
        }
    }
}

#[test]
fn signup_path_statements_run_unnamed_through_query_typed() {
    // TWO-434: after the mint path went unnamed, staging `register/start`
    // still answered 500 through Hyperdrive. Every statement the public
    // signup start and finish, its mail issuance and the code seam run must
    // stay unnamed too: the Store methods below plus the shared free helpers
    // they call (the reaper, the challenge prune, the rate-limit slot
    // claims and the registration transaction with its single-use claims).
    let source = production();
    let store = source
        .split_once("implStoreforPgStore{")
        .expect("Store impl")
        .1
        .split_once("implSingleUseStoreforPgStore{")
        .expect("SingleUseStore impl bounds the Store impl")
        .0;
    let methods = [
        "insert_challenge",
        "challenge_by_id",
        "credentials_for_user",
        "magic_by_hash",
        "invite_by_hash",
        "owner_bootstrap_available",
        "insert_audit",
        "insert_magic",
        "record_qa_issued_code",
        "qa_issued_code",
    ]
    .map(|name| (name, function_body(store, &format!("asyncfn{name}("))));
    let helpers = [
        "invite_by_hash_on",
        "try_observe_invite_expiry",
        "reap_unverified_users_on",
        "prune_expired_challenges_on",
        "delete_expired_rate_limit_slots",
        "rate_limit_exhausted",
        "claim_open_rate_limit_slot",
        "complete_registration_on",
        "claim_single_use_on",
        "insert_credential_on",
    ]
    .map(|name| (name, function_body(&source, &format!("asyncfn{name}("))));
    for (name, body) in methods.iter().chain(helpers.iter()) {
        assert!(
            body.contains(match *name {
                "invite_by_hash" => "invite_by_hash_on(&client,code_hash).await",
                "owner_bootstrap_available" => ".query_typed_one(",
                "invite_by_hash_on" => ".query_typed_opt(",
                _ => ".query_typed(",
            }),
            "{name} must run its statements unnamed via a typed query"
        );
        for named in [
            ".query(",
            ".query_one(",
            ".query_opt(",
            ".query_raw(",
            ".execute(",
            ".execute_raw(",
            ".prepare",
        ] {
            assert!(
                !body.contains(named),
                "{name} must not run a named prepared statement ({named})"
            );
        }
    }
}

#[test]
fn magic_finish_path_statements_run_unnamed_through_query_typed() {
    // TWO-539: after the signup path went unnamed, staging magic-link
    // finish still answered 500 through Hyperdrive (login-magic-link and
    // sign-out-everywhere on run 41278067667). Every statement those two
    // legs run must stay unnamed too: the redemption transaction's claim,
    // session insert and audit insert (in `magic_redemption.rs`, not
    // `worker_entry.rs`), plus the Store methods the legs hit next —
    // the session read behind `authenticate`,
    // and the two revoke-all sweeps. The finish path's rate-limit claim
    // and `magic_by_hash` are already pinned by the signup test above.
    const NAMED: [&str; 7] = [
        ".query(",
        ".query_one(",
        ".query_opt(",
        ".query_raw(",
        ".execute(",
        ".execute_raw(",
        ".prepare",
    ];
    let source = production();
    let store = source
        .split_once("implStoreforPgStore{")
        .expect("Store impl")
        .1
        .split_once("implSingleUseStoreforPgStore{")
        .expect("SingleUseStore impl bounds the Store impl")
        .0;
    let credential_store: String = include_str!("../src/credential_session_store.rs")
        .lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .collect::<String>()
        .chars()
        .filter(|ch| !ch.is_whitespace())
        .collect();
    for (source, name) in [
        (store, "session_by_id"),
        (
            credential_store.as_str(),
            "revoke_sessions_and_native_credentials",
        ),
        (credential_store.as_str(), "insert_native_credential"),
    ] {
        let body = function_body(source, &format!("asyncfn{name}("));
        assert!(
            body.contains(".query_typed("),
            "{name} must run its statements unnamed via query_typed"
        );
        for named in NAMED {
            assert!(
                !body.contains(named),
                "{name} must not run a named prepared statement ({named})"
            );
        }
    }
    // The production redemption transaction lives outside worker_entry:
    // slice its `PgTransaction` impl (comments stripped,
    // whitespace normalized, like `production()` above) and pin the
    // same rule. The wrapper owns the fixed `SET LOCAL` command.
    let redemption: String = include_str!("../src/magic_redemption.rs")
        .split_once("#[cfg(all(test,")
        .expect("magic_redemption test-module boundary")
        .0
        .lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .collect::<String>()
        .chars()
        .filter(|ch| !ch.is_whitespace())
        .collect();
    let pg_impl = redemption
        .split_once("implRedemptionTransactionforPgTransaction<'_>{")
        .expect("production redemption transaction impl")
        .1
        .split_once("pub(crate)asyncfnredeem(")
        .expect("redeem bounds the transaction impl")
        .0;
    assert_eq!(
        pg_impl.matches(".query_typed(").count(),
        3,
        "claim, session insert and audit insert must each run unnamed via query_typed"
    );
    for named in NAMED {
        assert!(
            !pg_impl.contains(named),
            "redemption transaction must not run a named prepared statement ({named})"
        );
    }
}

#[test]
fn history_controls_wire_to_postgres_storage() {
    let source = production();
    let dispatch = function_body(&source, "pubasyncfndispatch(");
    assert!(dispatch.contains("store:&PgStore{"));
    assert!(dispatch.contains("handle_with_transport_headers(&ctx,collected_request,&headers_map)"));
    let store = source.split_once("implStoreforPgStore{").unwrap().1;
    for (method, operation) in [
        ("export_listen_events", "export(&client,owner,before)"),
        ("clear_listen_events", "clear(&mutclient,owner)"),
    ] {
        let body = function_body(store, &format!("asyncfn{method}("));
        assert!(body.contains("self.connect().await?"), "{method}");
        assert!(
            body.contains(&format!("crate::listen_history::{operation}.await")),
            "{method}"
        );
    }
}

#[test]
fn listen_history_statements_run_unnamed_through_query_typed() {
    let source: String = include_str!("../src/listen_history.rs")
        .chars()
        .filter(|ch| !ch.is_whitespace())
        .collect();
    for name in [
        "owner_is_deleting",
        "record",
        "clear_in_transaction",
        "export",
    ] {
        let body = function_body(&source, &format!("asyncfn{name}("));
        assert!(
            body.contains(".query_typed("),
            "{name} must use unnamed statements"
        );
        for named in [
            ".query(",
            ".query_one(",
            ".query_opt(",
            ".query_raw(",
            ".execute(",
            ".execute_raw(",
            ".prepare",
        ] {
            assert!(!body.contains(named), "{name} must not use {named}");
        }
    }
}

#[test]
fn seam_delegates_to_the_shared_helper_with_the_opaque_error() {
    let source = production();
    let pgstore = source
        .split_once("implPgStore{")
        .expect("PgStore impl")
        .1
        .split_once("fnuser_from_row(")
        .expect("following function bounds PgStore")
        .0;
    let seam = function_body(pgstore, "asyncfnbounded");
    assert!(
        seam.contains("with_deadline("),
        "the seam must delegate to the shared with_deadline helper"
    );
    assert!(
        seam.contains("StoreError"),
        "expiry uses the opaque store error"
    );
    assert!(
        seam.contains(".await"),
        "the raced operation must be awaited"
    );
    for own_budget in ["TOTAL_TIMEOUT_MS", "DIAL_TIMEOUT_MS"] {
        assert!(
            !seam.contains(own_budget),
            "the budget is a caller parameter, never a literal in the seam"
        );
    }
    for forbidden in ["format!", "emit_record(", "console_"] {
        assert!(
            !seam.contains(forbidden),
            "the seam must not format or log on the expiry path"
        );
    }
}
