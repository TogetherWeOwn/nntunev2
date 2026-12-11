use crate::native_rest::{self, CredentialError, NativeRestRecord, Pepper, Scope};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Create,
    Upload,
    Status,
    Abort,
    Reuse,
}

#[derive(Clone)]
pub struct Grant {
    pub credential_id: String,
    pub environment: String,
    pub library_id: String,
    pub actions: Vec<Action>,
}

pub struct Job<'a> {
    pub id: &'a str,
    pub owner_id: &'a str,
    pub environment: &'a str,
    pub library_id: &'a str,
}

pub fn authorize(
    bearer: (Option<&NativeRestRecord>, Option<&str>),
    peppers: &[Pepper<'_>],
    now: u64,
    grant: Option<&Grant>,
    scope: (&str, &str),
    action: Action,
    job: Option<(&str, &Job<'_>)>,
) -> Result<(), CredentialError> {
    let (environment, library_id) = scope;
    let (credential, secret) = bearer;
    let record = credential.ok_or(CredentialError::Unauthenticated)?;
    let secret = secret.ok_or(CredentialError::Unauthenticated)?;
    if secret.is_empty() || !(record.created_at..record.expires_at).contains(&now) {
        return Err(CredentialError::Unauthenticated);
    }
    native_rest::authorize(
        record,
        secret,
        Scope::IngestSubmit,
        now,
        &record.user_id,
        peppers,
    )?;
    let grant = grant.ok_or(CredentialError::Forbidden)?;
    if record.id.is_empty()
        || record.user_id.is_empty()
        || environment.is_empty()
        || library_id.is_empty()
        || grant.credential_id != record.id
        || grant.environment != environment
        || grant.library_id != library_id
        || !grant.actions.contains(&action)
    {
        return Err(CredentialError::Forbidden);
    }
    match (action, job) {
        (Action::Create, None) => Ok(()),
        (Action::Upload | Action::Status | Action::Abort | Action::Reuse, Some((id, job)))
            if !id.is_empty()
                && id == job.id
                && job.owner_id == record.user_id
                && job.environment == environment
                && job.library_id == library_id =>
        {
            Ok(())
        }
        _ => Err(CredentialError::Forbidden),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &str = "synthetic-test-value";
    const PEPPER: &[u8] = b"synthetic-test-pepper";

    fn record() -> NativeRestRecord {
        NativeRestRecord {
            id: "credential".into(),
            user_id: "owner".into(),
            key_prefix: String::new(),
            key_hmac: native_rest::credential_hmac(SECRET, PEPPER),
            pepper_version: 1,
            scopes: vec![Scope::IngestSubmit],
            created_at: 0,
            expires_at: 10,
            revoked_at: None,
        }
    }

    #[test]
    fn bearer_and_narrow_grant_are_both_required() {
        let mut record = record();
        let peppers = [Pepper {
            version: 1,
            bytes: PEPPER,
        }];
        let grant = Grant {
            credential_id: "credential".into(),
            environment: "test".into(),
            library_id: "library".into(),
            actions: vec![Action::Create],
        };
        let check = |record: Option<&NativeRestRecord>, secret, now, grant| {
            authorize(
                (record, secret),
                &peppers,
                now,
                grant,
                ("test", "library"),
                Action::Create,
                None,
            )
        };
        let unauth = Err(CredentialError::Unauthenticated);
        let forbidden = Err(CredentialError::Forbidden);
        assert_eq!(check(Some(&record), Some(SECRET), 9, Some(&grant)), Ok(()));
        assert_eq!(check(Some(&record), Some(SECRET), 10, Some(&grant)), unauth);
        assert_eq!(check(None, None, 1, Some(&grant)), unauth);
        assert_eq!(check(Some(&record), None, 1, Some(&grant)), unauth);
        assert_eq!(check(Some(&record), Some("wrong"), 1, Some(&grant)), unauth);
        assert_eq!(check(Some(&record), Some(SECRET), 11, Some(&grant)), unauth);
        assert_eq!(check(Some(&record), Some(SECRET), 1, None), forbidden);
        let other = Grant {
            credential_id: "other".into(),
            ..grant.clone()
        };
        let wrong_grant = check(Some(&record), Some(SECRET), 1, Some(&other));
        record.scopes.clear();
        let no_scope = check(Some(&record), Some(SECRET), 1, Some(&grant));
        assert_eq!((wrong_grant, no_scope), (forbidden, forbidden));
        record.revoked_at = Some(1);
        assert_eq!(check(Some(&record), Some(SECRET), 1, Some(&grant)), unauth);
    }

    #[test]
    fn job_actions_require_matching_owner_and_scope() {
        let record = record();
        let peppers = [Pepper {
            version: 1,
            bytes: PEPPER,
        }];
        let grant = Grant {
            credential_id: "credential".into(),
            environment: "test".into(),
            library_id: "library".into(),
            actions: vec![Action::Status],
        };
        let job = Job {
            id: "job",
            owner_id: "owner",
            environment: "test",
            library_id: "library",
        };
        let check = |action, env, library, id, job| {
            authorize(
                (Some(&record), Some(SECRET)),
                &peppers,
                1,
                Some(&grant),
                (env, library),
                action,
                Some((id, job)),
            )
        };
        let forbidden = Err(CredentialError::Forbidden);
        let status = || check(Action::Status, "test", "library", "job", &job);
        assert_eq!(status(), Ok(()));
        for (action, env, library, id) in [
            (Action::Abort, "test", "library", "job"),
            (Action::Status, "other", "library", "job"),
            (Action::Status, "test", "other", "job"),
            (Action::Status, "test", "library", "other"),
        ] {
            assert_eq!(check(action, env, library, id, &job), forbidden);
        }
        let other_job = Job {
            owner_id: "other",
            ..job
        };
        let wrong_owner = check(Action::Status, "test", "library", "job", &other_job);
        assert_eq!(wrong_owner, forbidden);
    }

    #[test]
    fn create_needs_the_grants_own_environment_and_library() {
        let record = record();
        let peppers = [Pepper {
            version: 1,
            bytes: PEPPER,
        }];
        let grant = Grant {
            credential_id: "credential".into(),
            environment: "test".into(),
            library_id: "library".into(),
            actions: vec![Action::Create],
        };
        let create = |scope| {
            authorize(
                (Some(&record), Some(SECRET)),
                &peppers,
                1,
                Some(&grant),
                scope,
                Action::Create,
                None,
            )
        };
        assert_eq!(create(("test", "library")), Ok(()));
        for scope in [("other", "library"), ("test", "other")] {
            assert_eq!(create(scope), Err(CredentialError::Forbidden), "{scope:?}");
        }
    }

    #[test]
    fn reuse_action_requires_explicit_grant_matching_owner_and_scope() {
        let mut record = record();
        let peppers = [Pepper {
            version: 1,
            bytes: PEPPER,
        }];
        let grant = Grant {
            credential_id: "credential".into(),
            environment: "test".into(),
            library_id: "library".into(),
            actions: vec![Action::Upload, Action::Reuse],
        };
        let upload_only = Grant {
            actions: vec![Action::Upload],
            ..grant.clone()
        };
        let wrong_cred = Grant {
            credential_id: "other-credential".into(),
            ..grant.clone()
        };
        let job = Job {
            id: "session-1",
            owner_id: "owner",
            environment: "test",
            library_id: "library",
        };
        let check =
            |rec: &NativeRestRecord, secret, now, g, scope, target: Option<(&str, &Job<'_>)>| {
                authorize(
                    (Some(rec), secret),
                    &peppers,
                    now,
                    Some(g),
                    scope,
                    Action::Reuse,
                    target,
                )
            };
        let (unauth, forbidden) = (
            Err(CredentialError::Unauthenticated),
            Err(CredentialError::Forbidden),
        );
        let (scope, target) = (("test", "library"), Some(("session-1", &job)));

        assert_eq!(
            check(&record, Some(SECRET), 1, &grant, scope, target),
            Ok(())
        );
        for g in [&upload_only, &wrong_cred] {
            assert_eq!(check(&record, Some(SECRET), 1, g, scope, target), forbidden);
        }
        assert_eq!(
            check(&record, Some(SECRET), 1, &grant, scope, None),
            forbidden
        );
        for (env, lib, id) in [
            ("other", "library", "session-1"),
            ("test", "other", "session-1"),
            ("test", "library", "other-session"),
            ("test", "library", ""),
        ] {
            assert_eq!(
                check(
                    &record,
                    Some(SECRET),
                    1,
                    &grant,
                    (env, lib),
                    Some((id, &job))
                ),
                forbidden
            );
        }
        for mismatched_job in [
            Job {
                owner_id: "other-owner",
                ..job
            },
            Job {
                environment: "other",
                ..job
            },
            Job {
                library_id: "other",
                ..job
            },
        ] {
            assert_eq!(
                check(
                    &record,
                    Some(SECRET),
                    1,
                    &grant,
                    scope,
                    Some(("session-1", &mismatched_job))
                ),
                forbidden
            );
        }
        assert_eq!(
            check(&record, Some("wrong"), 1, &grant, scope, target),
            unauth
        );
        assert_eq!(
            check(&record, Some(SECRET), 10, &grant, scope, target),
            unauth
        );
        record.revoked_at = Some(1);
        assert_eq!(
            check(&record, Some(SECRET), 1, &grant, scope, target),
            unauth
        );
    }
}
