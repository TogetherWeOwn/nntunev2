use std::cell::RefCell;
use std::collections::HashMap;

use nntune_core::yenc::{encode_segment, SegmentParams};
use nntune_ingest::parse::ParsedFile;
use nntune_ingest::verify::{
    run_verifying_step, ArticleFetch, BodySource, ScratchStore, StagedFile, VerifyCaps,
    VerifyError, VerifyOutcome, VerifyProgress,
};

const JOB: &str = "job_0123456789abcdef";
const BLOCK: u64 = 256;
const DATA_NAME: &str = "track01.flac";
const PAR2_NAME: &str = "track01.par2";

fn payload(seed: u64, len: usize) -> Vec<u8> {
    let mut x = seed;
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 24) as u8
        })
        .collect()
}

fn packet(set_id: &[u8; 16], kind: &[u8; 16], body: &[u8]) -> Vec<u8> {
    let mut aligned = body.to_vec();
    while !aligned.len().is_multiple_of(4) {
        aligned.push(0);
    }
    let mut p = Vec::new();
    p.extend_from_slice(b"PAR2\0PKT");
    p.extend_from_slice(&((64 + aligned.len()) as u64).to_le_bytes());
    p.extend_from_slice(&[0u8; 16]);
    p.extend_from_slice(set_id);
    p.extend_from_slice(kind);
    p.extend_from_slice(&aligned);
    let digest = md5::compute(&p[32..]).0;
    p[16..32].copy_from_slice(&digest);
    p
}

fn ptype(suffix: &[u8]) -> [u8; 16] {
    let mut t = [0u8; 16];
    t[..8].copy_from_slice(b"PAR 2.0\0");
    t[8..8 + suffix.len().min(8)].copy_from_slice(&suffix[..suffix.len().min(8)]);
    t
}

fn par2_set(name: &str, data: &[u8], recovery_blocks: u32) -> (Vec<u8>, String) {
    let whole_md5 = md5::compute(data).0;
    let first16k = md5::compute(&data[..data.len().min(16 * 1024)]).0;
    let mut seed = Vec::new();
    seed.extend_from_slice(&first16k);
    seed.extend_from_slice(&(data.len() as u64).to_le_bytes());
    seed.extend_from_slice(name.as_bytes());
    let file_id = md5::compute(&seed).0;

    let mut main_body = Vec::new();
    main_body.extend_from_slice(&BLOCK.to_le_bytes());
    main_body.extend_from_slice(&1u32.to_le_bytes());
    main_body.extend_from_slice(&file_id);
    let set_id = md5::compute(&main_body).0;

    let mut fd_body = Vec::new();
    fd_body.extend_from_slice(&file_id);
    fd_body.extend_from_slice(&whole_md5);
    fd_body.extend_from_slice(&first16k);
    fd_body.extend_from_slice(&(data.len() as u64).to_le_bytes());
    fd_body.extend_from_slice(name.as_bytes());

    let mut ifsc_body = Vec::new();
    ifsc_body.extend_from_slice(&file_id);
    for block in data.chunks(BLOCK as usize) {
        let mut h = crc32fast::Hasher::new();
        h.update(block);
        if block.len() < BLOCK as usize {
            h.update(&vec![0u8; BLOCK as usize - block.len()]);
        }
        ifsc_body.extend_from_slice(&[0u8; 16]);
        ifsc_body.extend_from_slice(&h.finalize().to_le_bytes());
    }

    let mut set = Vec::new();
    set.extend(packet(&set_id, &ptype(b"Main\0\0\0\0"), &main_body));
    set.extend(packet(&set_id, &ptype(b"FileDesc"), &fd_body));
    set.extend(packet(&set_id, &ptype(b"IFSC\0\0\0\0"), &ifsc_body));
    for exp in 0..recovery_blocks {
        let mut body = Vec::new();
        body.extend_from_slice(&exp.to_le_bytes());
        body.extend_from_slice(&vec![0x5au8; BLOCK as usize]);
        set.extend(packet(&set_id, &ptype(b"RecvSlic"), &body));
    }
    (set, hex::encode(set_id))
}

#[derive(Default)]
struct MemoryScratch {
    objects: RefCell<HashMap<String, (Vec<u8>, StagedFile)>>,
}

impl ScratchStore for MemoryScratch {
    async fn head(&self, key: &str) -> Result<Option<StagedFile>, VerifyError> {
        Ok(self.objects.borrow().get(key).map(|(_, m)| m.clone()))
    }

    async fn get(&self, key: &str) -> Result<Option<Vec<u8>>, VerifyError> {
        Ok(self.objects.borrow().get(key).map(|(b, _)| b.clone()))
    }

    async fn list_keys(&self, prefix: &str) -> Result<Vec<String>, VerifyError> {
        Ok(self
            .objects
            .borrow()
            .keys()
            .filter(|k| k.starts_with(prefix))
            .cloned()
            .collect())
    }

    async fn put(&self, key: &str, bytes: Vec<u8>, meta: &StagedFile) -> Result<(), VerifyError> {
        self.objects
            .borrow_mut()
            .insert(key.to_string(), (bytes, meta.clone()));
        Ok(())
    }
}

#[derive(Default)]
struct StubSource {
    by_segment: HashMap<String, ArticleFetch>,
}

impl BodySource for StubSource {
    async fn fetch_body(&mut self, segment_id: &str) -> Result<ArticleFetch, VerifyError> {
        Ok(self
            .by_segment
            .get(segment_id)
            .cloned()
            .unwrap_or(ArticleFetch::Missing))
    }
}

fn encoded(params: &SegmentParams, data: &[u8]) -> Vec<u8> {
    let mut body = Vec::new();
    encode_segment(&mut body, params, data).expect("encode yEnc segment");
    body
}

fn case(
    parts: usize,
    recovery_blocks: u32,
) -> (Vec<ParsedFile>, HashMap<String, ArticleFetch>, String) {
    let data = payload(17, parts * BLOCK as usize);
    let (set_bytes, set_hex) = par2_set(DATA_NAME, &data, recovery_blocks);

    let mut present = HashMap::new();
    let mut segment_ids = Vec::new();
    for (i, chunk) in data.chunks(BLOCK as usize).enumerate() {
        let n = i as u32 + 1;
        let begin = (i * BLOCK as usize) as u64 + 1;
        let params = SegmentParams {
            name: DATA_NAME.into(),
            part: n,
            total: parts as u32,
            begin,
            end: begin + chunk.len() as u64 - 1,
            file_size: data.len() as u64,
        };
        let id = format!("d{n}@synthetic.invalid");
        present.insert(id.clone(), ArticleFetch::Present(encoded(&params, chunk)));
        segment_ids.push(id);
    }
    let par2_params = SegmentParams::single(PAR2_NAME);
    present.insert(
        "p1@synthetic.invalid".to_string(),
        ArticleFetch::Present(encoded(&par2_params, &set_bytes)),
    );

    let segments = segment_ids.len();
    let files = vec![
        ParsedFile {
            name: DATA_NAME.into(),
            is_par2: false,
            segment_ids,
            segment_bytes: vec![None; segments],
        },
        ParsedFile {
            name: PAR2_NAME.into(),
            is_par2: true,
            segment_ids: vec!["p1@synthetic.invalid".into()],
            segment_bytes: vec![None],
        },
    ];
    (files, present, set_hex)
}

async fn run(
    files: &[ParsedFile],
    mut by_segment: HashMap<String, ArticleFetch>,
    caps: &VerifyCaps,
) -> VerifyOutcome {
    let scratch = MemoryScratch::default();
    let mut progress = VerifyProgress::new(0);
    let mut source = StubSource {
        by_segment: std::mem::take(&mut by_segment),
    };
    run_verifying_step(
        JOB,
        files,
        &mut progress,
        &mut source,
        &scratch,
        caps,
        &|| false,
    )
    .await
    .expect("verify step must conclude, not error")
}

#[tokio::test]
async fn missing_segment_still_dispatches_repair_when_covered() {
    let (files, mut present, set_hex) = case(2, 2);
    present.insert("d2@synthetic.invalid".to_string(), ArticleFetch::Missing);
    let outcome = run(&files, present, &VerifyCaps::default()).await;
    match outcome {
        VerifyOutcome::RepairNeeded {
            par2_set_id,
            missing_blocks,
            ..
        } => {
            assert_eq!(
                par2_set_id, set_hex,
                "repair dispatches for the covering set"
            );
            assert_eq!(missing_blocks, 1, "one 256 B part at 256 B blocks");
        }
        other => panic!("covered missing segment must dispatch repair, got {other:?}"),
    }
}

#[tokio::test]
async fn size_refused_segment_skips_repair_dispatch() {
    let (files, mut present, set_hex) = case(2, 2);
    present.insert("d2@synthetic.invalid".to_string(), ArticleFetch::TooLarge);
    let outcome = run(&files, present, &VerifyCaps::default()).await;
    match outcome {
        VerifyOutcome::Unrecoverable {
            par2_set_id,
            missing_blocks,
            ..
        } => {
            assert_eq!(
                par2_set_id.as_deref(),
                Some(set_hex.as_str()),
                "the covering set is still identified in the outcome"
            );
            assert_eq!(missing_blocks, 1, "the refused part's block is still counted");
        }
        VerifyOutcome::RepairNeeded { .. } => panic!(
            "size-refused block must not dispatch repair (a refetch is refused identically), got {outcome:?}"
        ),
        other => panic!("size-refused segment must conclude Unrecoverable, got {other:?}"),
    }
}

#[tokio::test]
async fn article_over_the_in_worker_cap_is_size_refused_not_missing() {
    const CAP: usize = 4096;
    let (files, mut present, set_hex) = case(2, 2);
    for (id, fetch) in &present {
        if let ArticleFetch::Present(bytes) = fetch {
            assert!(
                bytes.len() <= CAP,
                "case article {id} ({} bytes) must fit under the test cap",
                bytes.len()
            );
        }
    }
    present.insert(
        "d2@synthetic.invalid".to_string(),
        ArticleFetch::Present(vec![b'x'; CAP + 1]),
    );
    let caps = VerifyCaps {
        max_article_bytes: CAP,
        ..VerifyCaps::default()
    };
    let outcome = run(&files, present, &caps).await;
    match outcome {
        VerifyOutcome::Unrecoverable {
            par2_set_id,
            missing_blocks,
            ..
        } => {
            assert_eq!(par2_set_id.as_deref(), Some(set_hex.as_str()));
            assert_eq!(missing_blocks, 1);
        }
        other => panic!(
            "an over-cap article must conclude like a size refusal (Unrecoverable, no repair), got {other:?}"
        ),
    }
}
