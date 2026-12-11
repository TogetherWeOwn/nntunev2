const RUNTIME: &str = include_str!("../src/runtime.rs");
const WRANGLER: &str = include_str!("../wrangler.toml");

#[test]
fn one_job_runs_offline_and_commits_its_result_last() {
    let squash = |s: &str| s.split_whitespace().collect::<String>();
    let runtime = squash(RUNTIME);
    for pin in [
        "if self.state.id().name().as_deref() != Some(parsed.job_id.as_str()) {",
        "options.enable_internet(false);",
        "if let ResponseBody::Stream(stream) = response.body() { let _ = stream.cancel(); }",
        "if !push_chunk_capped(&mut body, &chunk, cap) { return Err(ApiFault::new(413,",
    ] {
        assert!(runtime.contains(&squash(pin)), "{pin}");
    }
    let mut at = 0;
    for step in [
        "\"/cleanup\", Some(cleanup)",
        ".delete(result_key(prefix))",
        "self.stage_input(&bucket, &container, req, file).await?;",
        "self.fetch_output(&bucket, &container, req, output).await?;",
        ".put(result_key(prefix), result_body)",
    ] {
        at += runtime[at..]
            .find(&squash(step))
            .unwrap_or_else(|| panic!("{step} missing or out of order"));
    }
}

#[test]
fn no_environment_exposes_the_worker() {
    let sections: Vec<&str> = WRANGLER.split("\n[env.").collect();
    assert_eq!(sections.len(), 3, "top level, staging and production");
    for section in sections {
        let settings: Vec<&str> = section
            .lines()
            .map(str::trim)
            .filter(|line| !line.starts_with('#'))
            .collect();
        let workers_dev: Vec<&&str> = settings
            .iter()
            .filter(|line| line.starts_with("workers_dev"))
            .collect();
        assert_eq!(workers_dev, [&"workers_dev = false"], "{section}");
        assert!(
            !settings
                .iter()
                .any(|line| line.starts_with("route") || line.contains("routes]")),
            "{section}"
        );
    }
}
