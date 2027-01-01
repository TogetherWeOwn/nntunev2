use std::cell::RefCell;
use std::collections::HashMap;

use nntune_core::yenc::{encode_segment, SegmentParams};
use nntune_ingest::parse::ParsedFile;
use nntune_ingest::verify::{
    run_verifying_step, ArticleFetch, BodySource, ScratchStore, StagedFile, VerifyCaps,
    VerifyError, VerifyOutcome, VerifyProgress,
};

const JOB: &str = "job_0123456789abcdef";
const COUNT_MSG: &str = "file count out of bounds";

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

struct NoFetch;

impl BodySource for NoFetch {
    async fn fetch_body(&mut self, segment_id: &str) -> Result<ArticleFetch, VerifyError> {
        panic!("count gate must reject before fetching {segment_id}");
    }
}

struct NoScratch;

impl ScratchStore for NoScratch {
    async fn head(&self, key: &str) -> Result<Option<StagedFile>, VerifyError> {
        panic!("count gate must reject before scratch head {key}");
    }

    async fn get(&self, key: &str) -> Result<Option<Vec<u8>>, VerifyError> {
        panic!("count gate must reject before scratch get {key}");
    }

    async fn list_keys(&self, prefix: &str) -> Result<Vec<String>, VerifyError> {
        panic!("count gate must reject before scratch listing {prefix}");
    }

    async fn put(&self, key: &str, _bytes: Vec<u8>, _meta: &StagedFile) -> Result<(), VerifyError> {
        panic!("count gate must reject before scratch put {key}");
    }
}

struct AlwaysPresent {
    article: Vec<u8>,
}

impl BodySource for AlwaysPresent {
    async fn fetch_body(&mut self, _segment_id: &str) -> Result<ArticleFetch, VerifyError> {
        Ok(ArticleFetch::Present(self.article.clone()))
    }
}

fn one_byte_article() -> Vec<u8> {
    let mut body = Vec::new();
    encode_segment(&mut body, &SegmentParams::single("probe.flac"), b"X").expect("encode yEnc");
    body
}

fn files_with(n: usize) -> Vec<ParsedFile> {
    (0..n)
        .map(|i| ParsedFile {
            name: format!("file{i:04}.flac"),
            is_par2: false,
            segment_ids: vec![format!("seg{i}@synthetic.invalid")],
            segment_bytes: vec![None],
        })
        .collect()
}

#[tokio::test]
async fn exactly_1024_passes_count_gate() {
    let article = one_byte_article();
    let mut files = files_with(1024);
    files.reverse();
    assert_eq!(files.len(), 1024);
    let scratch = MemoryScratch::default();
    let mut progress = VerifyProgress::new(0);
    let mut source = AlwaysPresent { article };
    let caps = VerifyCaps {
        max_files_per_delivery: 2048,
        max_segments_per_delivery: 4096,
        ..VerifyCaps::default()
    };
    let outcome = run_verifying_step(
        JOB,
        &files,
        &mut progress,
        &mut source,
        &scratch,
        &caps,
        &|| false,
    )
    .await
    .expect("exactly 1024 files must pass the count gate");
    assert_eq!(
        outcome,
        VerifyOutcome::Complete,
        "1024 present one-byte files with no par2 cover must complete healthy"
    );
    assert_eq!(progress.missing_blocks, 0);
    assert_eq!(
        progress.staged.len(),
        1024,
        "every boundary file must stage"
    );
    for (index, file) in files.iter().enumerate() {
        assert_eq!(
            progress.staged[&index].key,
            VerifyProgress::file_key(JOB, 0, index, &file.name),
            "wrong staged key for {} at index {index}",
            file.name
        );
    }
}

#[tokio::test]
async fn count_1025_fails_closed() {
    let files = files_with(1025);
    assert_eq!(files.len(), 1025);
    let scratch = NoScratch;
    let mut progress = VerifyProgress::new(0);
    let mut source = NoFetch;
    let result = run_verifying_step(
        JOB,
        &files,
        &mut progress,
        &mut source,
        &scratch,
        &VerifyCaps::default(),
        &|| false,
    )
    .await;
    assert_eq!(
        result,
        Err(VerifyError::Permanent(COUNT_MSG.into())),
        "1025 files must fail closed with the exact count error"
    );
    assert!(
        progress.staged.is_empty(),
        "the rejected step must stage nothing"
    );
}
