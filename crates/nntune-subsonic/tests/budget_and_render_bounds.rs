use nntune_subsonic::capped_render::{encoded_len, Format, RenderError};
use nntune_subsonic::construction_budget::{BudgetExceeded, ConstructionBudget};
use nntune_subsonic::construction_permit::CONSTRUCTION_SLOT;
use nntune_subsonic::envelope::{JSON_CONTENT_TYPE, XML_CONTENT_TYPE};
use nntune_subsonic::staging_rejection::{
    fixed_staging_rejection, RejectionFormat, StagingRejection,
};
use nntune_subsonic::value::Value;

#[test]
fn failed_vector_reservation_preserves_previous_charges() {
    let mut budget = ConstructionBudget::new(usize::MAX);
    let previous = isize::MAX as usize - 32;
    budget.charge_payload_bytes(previous).unwrap();
    // The debit fits, but Vec rejects allocations larger than isize::MAX
    // before calling the allocator.
    let impossible = isize::MAX as usize + 1;
    assert_eq!(budget.allocate_exact::<u8>(impossible), Err(BudgetExceeded));
    assert_eq!(budget.charged(), previous);
    budget.charge_payload_bytes(usize::MAX - previous).unwrap();
}

#[test]
fn shared_permit_releases_after_drop_render_error_and_unwind() {
    let permit = CONSTRUCTION_SLOT.try_acquire().unwrap();
    assert!(CONSTRUCTION_SLOT.try_acquire().is_none());
    drop(permit);

    fn refuse_document() -> Result<(), RenderError> {
        let _permit = CONSTRUCTION_SLOT.try_acquire().unwrap();
        encoded_len(&Value::Null, Format::Json, 0)?;
        Ok(())
    }

    assert_eq!(refuse_document(), Err(RenderError::TooLarge));
    let unwind = std::panic::catch_unwind(|| {
        let _permit = CONSTRUCTION_SLOT.try_acquire().unwrap();
        panic!("synthetic construction unwind");
    });
    assert!(unwind.is_err());
    assert!(CONSTRUCTION_SLOT.try_acquire().is_some());
}

#[test]
fn ceiling_rejections_are_bounded_and_jsonp_refusals_are_plain_json() {
    use StagingRejection::{BusyOrCapacity, RequestOrDocumentTooLarge, Unavailable};

    for (reason, status, retry_after) in [
        (RequestOrDocumentTooLarge, 413, None),
        (BusyOrCapacity, 503, Some("1")),
        (Unavailable, 503, None),
    ] {
        let json = fixed_staging_rejection(reason, RejectionFormat::Json);
        let xml = fixed_staging_rejection(reason, RejectionFormat::Xml);
        assert_eq!(json.content_type, JSON_CONTENT_TYPE);
        assert_eq!(xml.content_type, XML_CONTENT_TYPE);
        assert!(json
            .body
            .starts_with(br#"{"subsonic-response":{"status":"failed""#));
        assert!(xml
            .body
            .starts_with(br#"<subsonic-response status="failed""#));
        for response in [json, xml] {
            assert_eq!(
                (response.status, response.retry_after),
                (status, retry_after)
            );
            assert!(response.body.len() <= 1024);
        }
        assert_eq!(
            fixed_staging_rejection(reason, RejectionFormat::from_safe_selector(Some("jsonp"))),
            json
        );
        assert_eq!(
            fixed_staging_rejection(reason, RejectionFormat::from_safe_selector(Some("other"))),
            xml
        );
    }
}
