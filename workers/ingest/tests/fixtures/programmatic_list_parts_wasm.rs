use super::*;
use crate::multipart::s3_completion::ProgrammaticPartReceipt;
use nntune_core::media::Header;

#[wasm_bindgen]
pub async fn s3_programmatic_list_parts_test(short_receipts: bool) -> Result<u32, JsValue> {
    let context = EnvelopeContext {
        identities: [id(1), id(2), id(3), id(0xab), id(0xcd), id(7)],
        plaintext_len: 12 * 80 * PLAIN_CHUNK_SIZE + 1,
        header: [0; 48],
    };
    let [_, environment, library, object, generation, configuration] = context.identities;
    let object = hex::encode(object);
    let generation = hex::encode(generation);
    let key = format!("media/{object}/{generation}");
    let target = UploadTarget {
        bucket: "fixture-bucket",
        key: &key,
        upload_id: "fixture+/=?",
    };
    let sender = S3CompletionSender::new(
        configuration,
        target.bucket.into(),
        "https://fixture.test:8443",
        "fixture-region".into(),
        "FIXTUREACCESS".into(),
        "fixture-secret".into(),
    )
    .expect("test fixture");
    let session = "fixture-session";
    let upload = DurableUpload::new(target, &context, session, now() + Duration::from_secs(10));
    let plan = Plan::new(
        target,
        Header::from_bytes(&context.header),
        context.plaintext_len,
    )
    .expect("test fixture");
    let binding = ResumeBinding {
        plan,
        configuration,
        environment: &hex::encode(environment),
        library: &hex::encode(library),
        session,
        object: &object,
        generation: &generation,
        envelope_scheme: 2,
    };
    assert_eq!(plan.part_count(), 13);
    let count = if short_receipts { 12 } else { 13 };
    let tags: Vec<_> = (1..=count).map(|n| format!("\"part-{n}\"")).collect();
    let receipts: Vec<_> = tags
        .iter()
        .enumerate()
        .map(|(index, etag)| ProgrammaticPartReceipt {
            etag,
            checksum: [index as u8 + 1; 32],
        })
        .collect();
    sender
        .confirm_programmatic_parts(&upload, &context, binding, &receipts)
        .await
        .map(|complete| complete.manifest().count() as u32)
        .map_err(|error| JsValue::from_str(&format!("{error:?}")))
}
