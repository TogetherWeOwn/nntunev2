//! Test-only contract pins for scheduled account deletion.
//!
//! These checks read migration/SQL text and exercise only pure outcome
//! mapping. They do not contact a database or network. The implementation
//! belongs in the API module and a forward-only migration.

use nntune_api::account_deletion::{
    CANCEL_ACCOUNT_DELETION_SQL, LOCK_ACCOUNT_DELETION_USER_SQL, OPERATION_STATUS_SQL,
    START_ACCOUNT_ERASURE_SQL,
};

fn normalize(value: &str) -> String {
    value
        .chars()
        .filter(|character| !character.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect()
}

#[test]
fn cancel_sql_is_owner_scoped_compare_and_set_and_clears_fence() {
    let sql = normalize(CANCEL_ACCOUNT_DELETION_SQL);
    assert!(
        sql.contains("whereid=$1anduser_id=$2andstate='scheduled'andscope='account'"),
        "cancellation must win only for this owner's scheduled account operation: {sql}"
    );
    assert!(sql.contains("updateusers"), "{sql}");
    assert!(sql.contains("setdeleting_at=null"), "{sql}");
    assert!(sql.contains("fromcancelled"), "{sql}");
    assert!(sql.contains("whereusers.id=cancelled.user_id"), "{sql}");
}

#[test]
fn user_lock_sql_locks_the_user_before_operation_cancellation() {
    let sql = normalize(LOCK_ACCOUNT_DELETION_USER_SQL);
    assert!(
        sql.contains("selectidfromuserswhereid=$1forupdate"),
        "cancellation must lock the user row before the operation row: {sql}"
    );
}

#[test]
fn erasure_start_sql_is_deadline_guarded_compare_and_set() {
    let sql = normalize(START_ACCOUNT_ERASURE_SQL);
    assert!(
        sql.contains("whereid=$1andscope='account'andstate='scheduled'anderase_after<=now()"),
        "only a scheduled account operation past its deadline can start: {sql}"
    );
    assert!(
        sql.contains("andexists(select1fromuserswhereusers.id=delete_operations.user_idanddeleting_atisnotnull)"),
        "the operation must belong to a fenced account: {sql}"
    );
    assert!(sql.contains("setstate='running'"), "{sql}");
}

#[test]
fn operation_status_sql_is_owner_scoped() {
    let sql = normalize(OPERATION_STATUS_SQL);
    assert!(
        sql.contains("whereid=$1anduser_id=$2"),
        "status lookup must bind both the operation id and owning user: {sql}"
    );
}
