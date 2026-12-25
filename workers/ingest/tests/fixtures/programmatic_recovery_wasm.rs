use super::*;
use crate::multipart::CompletedVersionedMedia;
use nntune_core::s3_locator::{S3Locator, S3MediaMetadata};

const VERSION: &str = "fixture-version+/=?";
const BUCKET: &str = "fixture-bucket";

fn sender(configuration: [u8; 16], bucket: &str) -> S3CompletionSender {
    S3CompletionSender::new(
        configuration,
        bucket.into(),
        "https://fixture.test:8443",
        "fixture-region".into(),
        "FIXTUREACCESS".into(),
        "fixture-secret".into(),
    )
    .expect("test fixture")
}

fn media_key(identities: &[[u8; 16]; 6]) -> String {
    format!(
        "media/{}/{}",
        hex::encode(identities[3]),
        hex::encode(identities[4])
    )
}

#[wasm_bindgen]
pub async fn s3_programmatic_recovery_entry_test(mode: &str) -> Result<String, JsValue> {
    let target_bucket = if mode == "kofra" {
        "nntune-staging"
    } else {
        BUCKET
    };
    let context = EnvelopeContext {
        identities: [id(1), id(2), id(3), id(0xab), id(0xcd), id(7)],
        plaintext_len: 80 * PLAIN_CHUNK_SIZE + 1,
        header: [0; 48],
    };
    let key = media_key(&context.identities);
    let target = UploadTarget {
        bucket: target_bucket,
        key: &key,
        upload_id: "fixture+/=?",
    };
    let deadline = now() + Duration::from_secs(if mode == "expired" { 1 } else { 5 });
    let upload = DurableUpload::new(target, &context, "fixture-session", deadline);
    let bucket = if mode == "wrong-bucket" {
        "other-fixture-bucket"
    } else {
        target_bucket
    };
    let provider = if mode == "wrong-provider" {
        id(8)
    } else {
        id(7)
    };
    let sender = sender(provider, bucket).with_media_address(&[3; 230], &[4; 32]);
    let parts = [[1; 32], [2; 32]];
    let parts = if mode == "wrong-count" {
        &parts[..1]
    } else {
        &parts
    };
    let completed = sender
        .recover_programmatic_completion(&upload, parts)
        .await
        .map_err(|error| JsValue::from_str(&format!("{error:?}")))?;
    Ok(completed
        .metadata()
        .locator()
        .binding()
        .storage_pin()
        .expect("test fixture")
        .into())
}

#[wasm_bindgen]
pub async fn s3_programmatic_readback_entry_test(
    mode: &str,
    install: Function,
) -> Result<u32, JsValue> {
    let identities = [id(1), id(2), id(3), id(0xab), id(0xcd), id(7)];
    let [_, media_ids @ ..] = identities;
    let map = id(0xef);
    let plain_len = FLAC.len() as u64;
    let mut sealer = DigestEnrollment::new(plain_len, media_ids, map).expect("test fixture");
    let header = sealer.header().to_bytes();
    let mut context = EnvelopeContext {
        identities,
        plaintext_len: plain_len,
        header,
    };
    let root = [11; 32];
    let record = wrap_scheme2(&root, &context, sealer.key().expose_secret()).expect("test fixture");
    let mut wire = header.to_vec();
    for chunk in FLAC.chunks(PLAIN_CHUNK_SIZE as usize) {
        wire.extend(sealer.seal_chunk(chunk).expect("test fixture").bytes);
    }
    let part = Sha256::digest(&wire).into();
    let plain_digest = Sha256::digest(FLAC).into();
    let bytes = Uint8Array::from(wire.as_slice());
    install.call1(&JsValue::NULL, bytes.as_ref())?;

    let key = media_key(&identities);
    let binding = if mode == "etag" {
        S3Binding::Etag("\"fixture\"".into())
    } else {
        S3Binding::VersionId(VERSION.into())
    };
    let locator = S3Locator::new(BUCKET.into(), key, binding).expect("test fixture");
    let completed = CompletedVersionedMedia(
        S3MediaMetadata::from_trusted_context(locator, &context).expect("test fixture"),
    );
    if mode == "context" {
        context.header[0] ^= 1;
    }
    let bucket = if mode == "bucket" {
        "other-fixture-bucket"
    } else {
        BUCKET
    };
    let outcome = sender(id(7), bucket)
        .enroll_programmatic(
            &completed,
            EnrolledEnvelope {
                authorized_root: &root,
                context: &context,
                trusted_record: &record,
                retained_record: &record,
            },
            map,
            &plain_digest,
            &[part],
            now() + Duration::from_secs(5),
        )
        .await
        .map_err(|error| JsValue::from_str(&format!("{error:?}")))?;
    assert_eq!(outcome.manifest.plaintext_sha256(), &plain_digest);
    Ok(outcome.pages.len() as u32)
}
