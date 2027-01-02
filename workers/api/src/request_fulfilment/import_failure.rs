//! PostgreSQL errors shared by staging and promotion.
use tokio_postgres::error::SqlState;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Failure {
    Raced,
    Refused,
    Unconfirmed,
}

pub(super) fn failure(error: tokio_postgres::Error) -> Failure {
    match error.code() {
        Some(&SqlState::T_R_SERIALIZATION_FAILURE | &SqlState::T_R_DEADLOCK_DETECTED) => {
            Failure::Raced
        }
        // Both staging and promotion use the tick's authorization. A later
        // tick supplies a fresh deadline. Other constraint failures still refuse.
        Some(&SqlState::CHECK_VIOLATION)
            if error
                .as_db_error()
                .is_some_and(|db| db.message() == "publication authorization expired") =>
        {
            Failure::Unconfirmed
        }
        Some(&SqlState::CHECK_VIOLATION | &SqlState::INSUFFICIENT_PRIVILEGE) => Failure::Refused,
        // Evidence that disagrees with what this import already recorded.
        Some(&SqlState::UNIQUE_VIOLATION) => Failure::Refused,
        _ => Failure::Unconfirmed,
    }
}
