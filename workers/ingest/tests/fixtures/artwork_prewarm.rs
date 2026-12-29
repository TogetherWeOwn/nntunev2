struct ArtworkMatchWrite {
    release: Option<&'static str>,
    enabled: bool,
    fail_write: bool,
    calls: std::cell::RefCell<Vec<String>>,
}

impl MatchWriteRuntime for ArtworkMatchWrite {
    async fn resolve(&self, msg: &QueueMsg) -> Result<crate::queue::LibraryWrite, JobError> {
        Ok(crate::matching::library_write_for(
            msg,
            self.release.map(str::to_owned),
            Vec::new(),
        ))
    }

    async fn meter_match(&self, _msg: &QueueMsg) -> Result<(), ()> {
        self.calls.borrow_mut().push("meter:match".into());
        Ok(())
    }

    type Receipt = ();

    async fn upsert(&self, _write: &crate::queue::LibraryWrite) -> Result<(), JobError> {
        self.calls.borrow_mut().push("upsert".into());
        if self.fail_write {
            return Err(JobError::transient(
                ERR_WRITE_FAILED,
                "fixture write refusal",
            ));
        }
        Ok(())
    }

    async fn meter_write(&self, _msg: &QueueMsg, (): ()) -> Result<(), ()> {
        self.calls.borrow_mut().push("meter:write".into());
        Ok(())
    }

    fn artwork_enabled(&self) -> bool {
        self.enabled
    }

    async fn prewarm(&self, release: &str) {
        self.calls.borrow_mut().push(format!("prewarm:{release}"));
    }
}

#[tokio::test]
async fn artwork_prewarms_only_enabled_successful_identified_writes() {
    let id = "1a8928ae-4395-4e31-8d8a-6e757c7626a9";
    let warm = format!("prewarm:{id}");
    for (release, enabled, fail_write, expected) in [
        (Some(id), true, false, vec!["upsert", "meter:write", &warm]),
        (Some(id), false, false, vec!["upsert", "meter:write"]),
        (Some(id), true, true, vec!["upsert"]),
        (None, true, false, vec!["upsert", "meter:write"]),
        (Some("invalid"), true, false, vec![]),
    ] {
        let runtime = ArtworkMatchWrite {
            release,
            enabled,
            fail_write,
            calls: Default::default(),
        };
        let msg = search_message();
        let mut checkpoint = crate::checkpoint::initial(&msg);
        checkpoint.state = JobState::Writing;
        let result = run_match_write_with(&runtime, &msg, &mut checkpoint).await;
        assert_eq!(result.is_err(), fail_write || release == Some("invalid"));
        assert_eq!(runtime.calls.into_inner(), expected);
    }
}
