use std::collections::{BTreeMap, HashMap, HashSet};
use std::future::Future;

use nntune_core::par2::{peek_set_id, RecoveryFile, RecoverySet, RecoverySetBuilder};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::dispatch::content_sha256_hex;
use crate::jobs::validate_job_id;
use crate::parse::ParsedFile;

pub const SCRATCH_BINDING: &str = "INGEST_SCRATCH";

pub const MAX_VERIFY_FILES: usize = 1024;

/// The defaults are sized against the 128 MB per-isolate Worker memory limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VerifyCaps {
    pub max_files_per_delivery: usize,
    pub max_segments_per_delivery: usize,
    pub max_bytes_per_delivery: u64,
    pub max_file_bytes: u64,
    pub max_article_bytes: usize,
    pub max_par2_bytes: u64,
    pub max_logical_bytes: u64,
}

impl Default for VerifyCaps {
    fn default() -> Self {
        Self {
            max_files_per_delivery: 16,
            max_segments_per_delivery: 512,
            max_bytes_per_delivery: 64 << 20,
            max_file_bytes: 32 << 20,
            max_article_bytes: 16 << 20,
            max_par2_bytes: 24 << 20,
            max_logical_bytes: 64 << 30,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerifyError {
    Transient(String),
    Permanent(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StagedFile {
    pub key: String,
    pub size: u64,
    pub sha256: String,
    #[serde(default)]
    pub missing_blocks: u32,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub size_refused_blocks: u32,
    #[serde(default)]
    pub par2_set_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub spool: Vec<StagedSpoolSegment>,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub crc32: u32,
    #[serde(default, skip_serializing_if = "is_false")]
    pub missing: bool,
}

fn is_zero_u32(v: &u32) -> bool {
    *v == 0
}

fn is_false(v: &bool) -> bool {
    !*v
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StagedSpoolSegment {
    pub key: String,
    pub size: u64,
    pub crc32: u32,
    #[serde(default)]
    pub missing: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub size_refused: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JudgeCursor {
    pub segment: usize,
    pub pos: u64,
    pub block_index: usize,
    pub in_block: u64,
    pub crc32: u32,
    pub bad: u32,
    pub fingerprint: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerifyProgress {
    pub round: u32,
    pub staged: BTreeMap<usize, StagedFile>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub spool: BTreeMap<usize, Vec<StagedSpoolSegment>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub judging: BTreeMap<usize, JudgeCursor>,
    #[serde(default)]
    pub par2_set_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub repair_set_ids: Vec<String>,
    #[serde(default)]
    pub missing_blocks: u32,
    #[serde(default)]
    pub size_refused_blocks: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScratchManifest {
    pub staging_id: String,
    pub files: Vec<ManifestEntry>,
}

impl VerifyProgress {
    pub fn new(round: u32) -> Self {
        Self {
            round,
            ..Self::default()
        }
    }

    pub fn scratch_prefix(job_id: &str, round: u32) -> String {
        format!("ingest-scratch/{job_id}/r{round}/")
    }

    pub fn file_key(job_id: &str, round: u32, file_index: usize, file_name: &str) -> String {
        format!(
            "{}in/{file_index:04}-{}",
            Self::scratch_prefix(job_id, round),
            content_sha256_hex(file_name.as_bytes())
        )
    }

    pub fn manifest_key(job_id: &str, round: u32) -> String {
        format!("{}in/manifest.json", Self::scratch_prefix(job_id, round))
    }

    pub fn spool_key(job_id: &str, round: u32, file_index: usize, segment: usize) -> String {
        format!(
            "{}spool/{file_index:04}/{segment:06}",
            Self::scratch_prefix(job_id, round)
        )
    }

    pub fn spool_prefix(job_id: &str, round: u32, file_index: usize) -> String {
        format!(
            "{}spool/{file_index:04}/",
            Self::scratch_prefix(job_id, round)
        )
    }

    pub fn spool_meta_key(job_id: &str, round: u32, file_index: usize) -> String {
        format!(
            "{}spool/{file_index:04}/index.json",
            Self::scratch_prefix(job_id, round)
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerifyOutcome {
    Complete,
    RepairNeeded {
        par2_set_id: String,
        missing_blocks: u32,
    },
    Unrecoverable {
        par2_set_id: Option<String>,
        missing_blocks: u32,
        size_refused_blocks: u32,
    },
    Incomplete,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArticleFetch {
    Present(Vec<u8>),
    Missing,
    TooLarge,
}

pub trait BodySource {
    fn fetch_body<'a>(
        &'a mut self,
        segment_id: &'a str,
    ) -> impl Future<Output = Result<ArticleFetch, VerifyError>> + 'a;
}

pub trait ScratchStore {
    fn head<'a>(
        &'a self,
        key: &'a str,
    ) -> impl Future<Output = Result<Option<StagedFile>, VerifyError>> + 'a;
    fn get<'a>(
        &'a self,
        key: &'a str,
    ) -> impl Future<Output = Result<Option<Vec<u8>>, VerifyError>> + 'a;
    fn put<'a>(
        &'a self,
        key: &'a str,
        bytes: Vec<u8>,
        meta: &'a StagedFile,
    ) -> impl Future<Output = Result<(), VerifyError>> + 'a;
    fn list_keys<'a>(
        &'a self,
        prefix: &'a str,
    ) -> impl Future<Output = Result<Vec<String>, VerifyError>> + 'a;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestEntry {
    pub file_name: String,
    pub key: String,
    pub size: u64,
    pub role: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub segments: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing: Vec<usize>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub size_refused: Vec<usize>,
}

enum LoadedFile {
    Assembled { bytes: Vec<u8>, vanished: u32 },
    Spooled { logical_len: u64 },
}

struct Spend {
    files: usize,
    segments: usize,
    bytes: u64,
}

impl Spend {
    fn exhausted(&self, caps: &VerifyCaps) -> bool {
        self.files >= caps.max_files_per_delivery
            || self.segments >= caps.max_segments_per_delivery
            || self.bytes >= caps.max_bytes_per_delivery
    }
}

fn spool_keys_match(spool: &[StagedSpoolSegment], job: &str, round: u32, index: usize) -> bool {
    spool
        .iter()
        .enumerate()
        .all(|(n, segment)| segment.key == VerifyProgress::spool_key(job, round, index, n))
}

fn scratch_progress_matches(job_id: &str, files: &[ParsedFile], progress: &VerifyProgress) -> bool {
    let round = progress.round;
    progress.staged.iter().all(|(&index, staged)| {
        files.get(index).is_some_and(|file| {
            if staged.spool.is_empty() {
                staged.key == VerifyProgress::file_key(job_id, round, index, &file.name)
            } else {
                staged.key == VerifyProgress::spool_meta_key(job_id, round, index)
                    && staged.spool.len() == file.segment_ids.len()
                    && spool_keys_match(&staged.spool, job_id, round, index)
            }
        })
    }) && progress.spool.iter().all(|(&index, segments)| {
        files.get(index).is_some_and(|file| {
            segments.len() <= file.segment_ids.len()
                && spool_keys_match(segments, job_id, round, index)
        })
    })
}

pub async fn run_verifying_step<B: BodySource, S: ScratchStore>(
    job_id: &str,
    files: &[ParsedFile],
    progress: &mut VerifyProgress,
    source: &mut B,
    scratch: &S,
    caps: &VerifyCaps,
    deadline_exceeded: &dyn Fn() -> bool,
) -> Result<VerifyOutcome, VerifyError> {
    if !validate_job_id(job_id) {
        return Err(VerifyError::Permanent("invalid job id".into()));
    }
    if files.is_empty() || files.len() > MAX_VERIFY_FILES {
        return Err(VerifyError::Permanent("file count out of bounds".into()));
    }
    if files.iter().any(|file| {
        file.segment_ids.is_empty() || file.segment_ids.len() != file.segment_bytes.len()
    }) {
        return Err(VerifyError::Permanent(
            "invalid file segment inventory".into(),
        ));
    }
    if !scratch_progress_matches(job_id, files, progress) {
        *progress = VerifyProgress::new(progress.round);
    }
    let round = progress.round;
    let mut spend = Spend {
        files: 0,
        segments: 0,
        bytes: 0,
    };
    let mut dirty = false;

    let order: Vec<usize> = files
        .iter()
        .enumerate()
        .filter(|(_, f)| f.is_par2)
        .chain(files.iter().enumerate().filter(|(_, f)| !f.is_par2))
        .map(|(i, _)| i)
        .collect();

    let mut sets: Vec<RecoverySet> = Vec::new();
    let mut sets_loaded = false;
    let mut claimed: HashSet<[u8; 16]> = HashSet::new();

    for &idx in &order {
        let file = &files[idx];
        if !file.is_par2 && !sets_loaded {
            sets = load_sets(files, progress, scratch, caps).await?;
            sets_loaded = true;
            claim_staged(&sets, files, progress, &mut claimed);
        }

        if let Some(existing) = progress.staged.get(&idx).cloned() {
            match scratch.head(&existing.key).await? {
                Some(meta) if meta.sha256 == existing.sha256 && meta.size == existing.size => {
                    if existing.spool.is_empty() {
                        continue;
                    }
                    let prefix = VerifyProgress::spool_prefix(job_id, round, idx);
                    let present: HashSet<String> =
                        scratch.list_keys(&prefix).await?.into_iter().collect();
                    let first_gone = existing
                        .spool
                        .iter()
                        .position(|rec| !rec.missing && !present.contains(&rec.key));
                    let Some(first_gone) = first_gone else {
                        continue;
                    };
                    progress.staged.remove(&idx);
                    let mut cursor = existing.spool.clone();
                    cursor.truncate(first_gone);
                    progress.spool.insert(idx, cursor);
                    claimed = HashSet::new();
                    claim_staged(&sets, files, progress, &mut claimed);
                    dirty = true;
                }
                _ => {
                    progress.staged.remove(&idx);
                    claimed = HashSet::new();
                    claim_staged(&sets, files, progress, &mut claimed);
                    dirty = true;
                }
            }
        } else {
            let key = VerifyProgress::file_key(job_id, round, idx, &file.name);
            if let Some(meta) = scratch.head(&key).await? {
                if meta.key == key && meta.spool.is_empty() {
                    progress.staged.insert(idx, meta);
                    if !file.is_par2 {
                        claim_staged(&sets, files, progress, &mut claimed);
                    }
                    dirty = true;
                    continue;
                }
            }
            let meta_key = VerifyProgress::spool_meta_key(job_id, round, idx);
            let mut adopted_spooled = false;
            if let Some(meta) = scratch.head(&meta_key).await? {
                if meta.key == meta_key {
                    if let Some(body) = scratch.get(&meta_key).await? {
                        if let Ok(mut adopted) = serde_json::from_slice::<StagedFile>(&body) {
                            if adopted.key == meta_key
                                && adopted.sha256 == meta.sha256
                                && adopted.size == meta.size
                                && adopted.spool.len() == file.segment_ids.len()
                                && spool_keys_match(&adopted.spool, job_id, round, idx)
                            {
                                let prefix = VerifyProgress::spool_prefix(job_id, round, idx);
                                let spool_intact = adopted.spool.iter().all(|s| s.missing)
                                    || scratch
                                        .list_keys(&prefix)
                                        .await?
                                        .iter()
                                        .collect::<HashSet<_>>()
                                        .is_superset(
                                            &adopted
                                                .spool
                                                .iter()
                                                .filter(|s| !s.missing)
                                                .map(|s| &s.key)
                                                .collect::<HashSet<_>>(),
                                        );
                                if spool_intact {
                                    adopted.missing_blocks = meta.missing_blocks;
                                    adopted.size_refused_blocks = meta.size_refused_blocks;
                                    adopted.par2_set_id = meta.par2_set_id.clone();
                                    progress.staged.insert(idx, adopted);
                                    if !file.is_par2 {
                                        claim_staged(&sets, files, progress, &mut claimed);
                                    }
                                    dirty = true;
                                    adopted_spooled = true;
                                }
                            }
                        }
                    }
                }
            }
            if adopted_spooled {
                continue;
            }
            #[allow(
                clippy::map_entry,
                reason = "entry borrow cannot be held across async scratch.head() calls"
            )]
            if !progress.spool.contains_key(&idx) {
                let mut adopted = Vec::new();
                for n in 0..file.segment_ids.len() {
                    if deadline_exceeded() {
                        break;
                    }
                    let key = VerifyProgress::spool_key(job_id, round, idx, n);
                    match scratch
                        .head(&key)
                        .await?
                        .filter(|meta| meta.key == key && !meta.missing)
                    {
                        Some(meta) => adopted.push(StagedSpoolSegment {
                            key: meta.key,
                            size: meta.size,
                            crc32: meta.crc32,
                            missing: meta.missing,
                            size_refused: false,
                        }),
                        None => break,
                    }
                }
                if !adopted.is_empty() {
                    progress.spool.insert(idx, adopted);
                    dirty = true;
                }
            }
        }

        if spend.exhausted(caps) || deadline_exceeded() {
            write_manifest(job_id, round, files, progress, scratch, dirty).await?;
            return Ok(VerifyOutcome::Incomplete);
        }

        if let Some(spool) = progress.spool.get(&idx).cloned() {
            let mut valid = spool.len();
            if spool.iter().any(|rec| !rec.missing) {
                let prefix = VerifyProgress::spool_prefix(job_id, round, idx);
                let present: HashSet<String> =
                    scratch.list_keys(&prefix).await?.into_iter().collect();
                for (n, rec) in spool.iter().enumerate() {
                    if !rec.missing && !present.contains(&rec.key) {
                        valid = n;
                        break;
                    }
                }
            }
            if valid < spool.len() {
                progress
                    .spool
                    .get_mut(&idx)
                    .expect("cursor")
                    .truncate(valid);
                dirty = true;
            }
        }

        let total_segments = file.segment_ids.len();
        let mut stopped = false;
        loop {
            let have = progress.spool.get(&idx).map_or(0, Vec::len);
            if have >= total_segments {
                break;
            }
            if spend.segments >= caps.max_segments_per_delivery
                || spend.bytes >= caps.max_bytes_per_delivery
                || deadline_exceeded()
            {
                stopped = true;
                break;
            }
            let rec = spool_one(
                job_id,
                round,
                idx,
                have,
                &file.segment_ids[have],
                source,
                scratch,
                caps,
                &mut spend,
            )
            .await?;
            progress.spool.entry(idx).or_default().push(rec);
            dirty = true;
        }
        if stopped {
            write_manifest(job_id, round, files, progress, scratch, dirty).await?;
            return Ok(VerifyOutcome::Incomplete);
        }
        spend.files += 1;
        let segs = progress.spool.get(&idx).cloned().unwrap_or_default();

        let matched = if file.is_par2 {
            None
        } else {
            match_set_file(&sets, file, &segs, total_segments, &mut claimed)
        };
        let expected_len = matched.map(|(_, f)| f.length);
        let seg_crcs: Vec<(u32, u64)> = segs.iter().map(seg_crc_len).collect();
        let missing_segments = {
            let answered = segs.iter().filter(|s| s.missing).count();
            let unfetched = total_segments.saturating_sub(segs.len());
            (answered + unfetched) as u32
        };

        // The NZB's own bound on this file's decoded length: yEnc
        // expands, never compresses, so the decoded bytes cannot
        // outgrow the encoded `bytes=` declarations.
        let nzb_bound = file
            .segment_bytes
            .iter()
            .try_fold(0u64, |acc, b| acc.checked_add((*b)?));
        let load = load_segments(
            &segs,
            total_segments,
            expected_len,
            nzb_bound,
            caps,
            scratch,
        )
        .await?;
        let Some(load) = load else {
            return Err(VerifyError::Permanent("file geometry out of bounds".into()));
        };

        let staged = match load {
            LoadedFile::Assembled { bytes, vanished } => {
                let (missing_blocks, par2_set_id) = if file.is_par2 {
                    (0, None)
                } else {
                    judge_file(matched, missing_segments, vanished, &seg_crcs, &bytes)
                };
                let key = VerifyProgress::file_key(job_id, round, idx, &file.name);
                let staged = StagedFile {
                    size: bytes.len() as u64,
                    sha256: content_sha256_hex(&bytes),
                    key: key.clone(),
                    missing_blocks,
                    size_refused_blocks: segs.iter().filter(|s| s.size_refused).count() as u32,
                    par2_set_id,
                    spool: Vec::new(),
                    crc32: 0,
                    missing: false,
                };
                scratch.put(&key, bytes, &staged).await?;
                progress.spool.remove(&idx);
                progress.judging.remove(&idx);
                Some(staged)
            }
            LoadedFile::Spooled { logical_len } => {
                let mut cursor = progress.judging.remove(&idx);
                let judged = if file.is_par2 {
                    Ok(Some((0, None, spool_digest(&segs, logical_len))))
                } else {
                    judge_spooled(
                        matched,
                        missing_segments,
                        &seg_crcs,
                        &segs,
                        total_segments,
                        logical_len,
                        &VerifyProgress::spool_prefix(job_id, round, idx),
                        scratch,
                        deadline_exceeded,
                        &mut cursor,
                    )
                    .await
                };
                if let Some(cursor) = cursor {
                    progress.judging.insert(idx, cursor);
                }
                let judged = judged?;
                match judged {
                    None => None,
                    Some((missing_blocks, par2_set_id, sha256)) => {
                        let key = VerifyProgress::spool_meta_key(job_id, round, idx);
                        let staged = StagedFile {
                            size: logical_len,
                            sha256,
                            key: key.clone(),
                            missing_blocks,
                            size_refused_blocks: segs.iter().filter(|s| s.size_refused).count()
                                as u32,
                            par2_set_id,
                            spool: segs.clone(),
                            crc32: 0,
                            missing: false,
                        };
                        let body = serde_json::to_vec(&staged).map_err(|_| {
                            VerifyError::Transient("spool index encode failed".into())
                        })?;
                        scratch.put(&key, body, &staged).await?;
                        Some(staged)
                    }
                }
            }
        };
        let Some(staged) = staged else {
            write_manifest(job_id, round, files, progress, scratch, dirty).await?;
            return Ok(VerifyOutcome::Incomplete);
        };
        progress.staged.insert(idx, staged);
        progress.judging.remove(&idx);
        dirty = true;
    }

    write_manifest(job_id, round, files, progress, scratch, dirty).await?;
    Ok(finalize(files, &sets, progress))
}

pub(crate) fn format_size_refused_event(
    job_id: &str,
    round: u32,
    file_index: usize,
    segment: usize,
    reason: &str,
) -> String {
    format!(
        "article_size_refused job={job_id} round={round} file={file_index} segment={segment} reason={reason}"
    )
}

#[allow(
    clippy::too_many_arguments,
    reason = "internal async spool step passes explicit scratch, budget and deadline handles"
)]
async fn spool_one<B: BodySource, S: ScratchStore>(
    job_id: &str,
    round: u32,
    file_index: usize,
    segment: usize,
    segment_id: &str,
    source: &mut B,
    scratch: &S,
    caps: &VerifyCaps,
    spend: &mut Spend,
) -> Result<StagedSpoolSegment, VerifyError> {
    spend.segments += 1;
    let key = VerifyProgress::spool_key(job_id, round, file_index, segment);
    let missing_rec = StagedSpoolSegment {
        key: key.clone(),
        size: 0,
        crc32: 0,
        missing: true,
        size_refused: false,
    };
    let refused_rec = |reason: &'static str| {
        let line = format_size_refused_event(job_id, round, file_index, segment, reason);
        #[cfg(target_arch = "wasm32")]
        worker::console_log!("{}", line);
        #[cfg(not(target_arch = "wasm32"))]
        let _ = line.as_str();
        StagedSpoolSegment {
            size_refused: true,
            ..missing_rec.clone()
        }
    };
    let article = match source.fetch_body(segment_id).await? {
        ArticleFetch::Present(article) => article,
        ArticleFetch::Missing => return Ok(missing_rec),
        ArticleFetch::TooLarge => return Ok(refused_rec("fetch_too_large")),
    };
    spend.bytes = spend.bytes.saturating_add(article.len() as u64);
    if article.len() > caps.max_article_bytes {
        return Ok(refused_rec("over_article_cap"));
    }
    let Some(bytes) = decode_segment(segment_id, &article) else {
        return Ok(missing_rec);
    };
    let rec = StagedSpoolSegment {
        key: key.clone(),
        size: bytes.len() as u64,
        crc32: crc32fast::hash(&bytes),
        missing: false,
        size_refused: false,
    };
    let meta = StagedFile {
        size: rec.size,
        sha256: content_sha256_hex(&bytes),
        key: key.clone(),
        missing_blocks: 0,
        size_refused_blocks: 0,
        par2_set_id: None,
        spool: Vec::new(),
        crc32: rec.crc32,
        missing: false,
    };
    scratch.put(&key, bytes, &meta).await?;
    Ok(rec)
}

fn decode_segment(segment_id: &str, article: &[u8]) -> Option<Vec<u8>> {
    // Decoded output is never larger than the encoded article (yEnc
    // expands, never compresses), so the article length bounds `dst`.
    let mut dst = vec![0u8; article.len()];
    let written = nntune_core::yenc::decode_to(segment_id, article, &mut dst).ok()?;
    dst.truncate(written);
    Some(dst)
}

fn seg_crc_len(seg: &StagedSpoolSegment) -> (u32, u64) {
    if seg.missing {
        (0, 0)
    } else {
        (seg.crc32, seg.size)
    }
}

fn uniform_part_size(segs: &[StagedSpoolSegment], total_segments: usize) -> Option<u64> {
    let non_last = total_segments.saturating_sub(1);
    let mut size: Option<u64> = None;
    for (i, seg) in segs.iter().enumerate() {
        if i >= non_last {
            break;
        }
        if seg.missing {
            continue;
        }
        match size {
            None => size = Some(seg.size),
            Some(s) if s != seg.size => return None,
            _ => {}
        }
    }
    size.filter(|s| *s > 0)
}

fn implied_len(segs: &[StagedSpoolSegment], total_segments: usize) -> Option<u64> {
    if total_segments == 0 {
        return Some(0);
    }
    if segs.len() >= total_segments && segs.iter().all(|s| !s.missing) {
        return segs.iter().try_fold(0u64, |acc, s| acc.checked_add(s.size));
    }
    let part_size = uniform_part_size(segs, total_segments)?;
    let last_len = match segs.get(total_segments - 1) {
        Some(s) if !s.missing => s.size,
        _ => part_size,
    };
    part_size
        .checked_mul((total_segments - 1) as u64)?
        .checked_add(last_len)
}

async fn load_segments<S: ScratchStore>(
    segs: &[StagedSpoolSegment],
    total_segments: usize,
    expected_len: Option<u64>,
    nzb_bound: Option<u64>,
    caps: &VerifyCaps,
    scratch: &S,
) -> Result<Option<LoadedFile>, VerifyError> {
    if segs.len() >= total_segments && segs.iter().all(|s| !s.missing) {
        let Some(total) = segs.iter().try_fold(0u64, |acc, s| acc.checked_add(s.size)) else {
            return Ok(None);
        };
        if total > caps.max_logical_bytes {
            return Ok(None);
        }
        if total > caps.max_file_bytes || usize::try_from(total).is_err() {
            return Ok(Some(LoadedFile::Spooled { logical_len: total }));
        }
        let mut out = Vec::with_capacity(total as usize);
        let mut vanished = 0u32;
        for seg in segs {
            match scratch.get(&seg.key).await? {
                Some(bytes) => out.extend_from_slice(&bytes),
                None => {
                    vanished += 1;
                    out.resize(out.len() + seg.size as usize, 0);
                }
            }
        }
        return Ok(Some(LoadedFile::Assembled {
            bytes: out,
            vanished,
        }));
    }
    let Some(part_size) = uniform_part_size(segs, total_segments) else {
        let mut out = Vec::new();
        let mut vanished = 0u32;
        for seg in segs {
            if seg.missing {
                break;
            }
            match scratch.get(&seg.key).await? {
                Some(bytes) => {
                    if (out.len() as u64).saturating_add(bytes.len() as u64) > caps.max_file_bytes {
                        break;
                    }
                    out.extend_from_slice(&bytes);
                }
                None => {
                    vanished += 1;
                    break;
                }
            }
        }
        return Ok(Some(LoadedFile::Assembled {
            bytes: out,
            vanished,
        }));
    };
    let Some(geometry) = implied_len(segs, total_segments) else {
        return Ok(None);
    };
    let mut total = expected_len.map_or(geometry, |len| len.min(geometry));
    if let Some(bound) = nzb_bound {
        total = total.min(bound);
    }
    if total > caps.max_logical_bytes {
        return Ok(None);
    }
    if total > caps.max_file_bytes || usize::try_from(total).is_err() {
        return Ok(Some(LoadedFile::Spooled { logical_len: total }));
    }
    let mut out = vec![0u8; total as usize];
    let mut vanished = 0u32;
    for (i, seg) in segs.iter().enumerate() {
        if seg.missing {
            continue;
        }
        let Some(bytes) = scratch.get(&seg.key).await? else {
            vanished += 1;
            continue;
        };
        let start = i as u64 * part_size;
        if start >= total {
            break;
        }
        let start = start as usize;
        let take = bytes.len().min(out.len() - start);
        out[start..start + take].copy_from_slice(&bytes[..take]);
    }
    Ok(Some(LoadedFile::Assembled {
        bytes: out,
        vanished,
    }))
}

fn zero_crc_hasher(mut n: u64) -> crc32fast::Hasher {
    let mut result = crc32fast::Hasher::new();
    let mut power = crc32fast::Hasher::new();
    power.update(&[0u8; 1]);
    while n > 0 {
        if n & 1 == 1 {
            result.combine(&power);
        }
        n >>= 1;
        if n > 0 {
            let doubled = power.clone();
            power.combine(&doubled);
        }
    }
    result
}

fn crc32_zeros(hasher: &mut crc32fast::Hasher, n: u64) {
    if n > 0 {
        hasher.combine(&zero_crc_hasher(n));
    }
}

trait LogicalSink {
    fn bytes(&mut self, bytes: &[u8]);
    fn zeros(&mut self, n: u64);
    fn boundary(&mut self, _segment: usize, _pos: u64) {}
}

enum Streamed {
    Done,
    Stopped,
}

fn feed_zeros_polled(
    mut n: u64,
    feed: &mut dyn LogicalSink,
    deadline_exceeded: &dyn Fn() -> bool,
) -> bool {
    const PIECE: u64 = 1 << 20;
    while n > 0 {
        if deadline_exceeded() {
            return false;
        }
        let take = n.min(PIECE);
        feed.zeros(take);
        n -= take;
    }
    true
}

#[allow(
    clippy::too_many_arguments,
    reason = "internal logical stream decoder passes explicit segment, scratch and deadline handles"
)]
async fn stream_logical<S: ScratchStore>(
    segs: &[StagedSpoolSegment],
    total_segments: usize,
    logical_len: u64,
    start_segment: usize,
    start_pos: u64,
    scratch: &S,
    deadline_exceeded: &dyn Fn() -> bool,
    feed: &mut dyn LogicalSink,
) -> Result<Streamed, VerifyError> {
    let all_present = segs.len() >= total_segments && segs.iter().all(|s| !s.missing);
    let part_size = if all_present {
        0
    } else {
        uniform_part_size(segs, total_segments).unwrap_or(0)
    };
    let mut pos: u64 = start_pos;
    for (i, seg) in segs.iter().enumerate().skip(start_segment) {
        if pos >= logical_len {
            break;
        }
        feed.boundary(i, pos);
        if deadline_exceeded() {
            return Ok(Streamed::Stopped);
        }
        let start = if all_present {
            pos
        } else {
            i as u64 * part_size
        };
        if start > pos {
            let gap = (start - pos).min(logical_len - pos);
            if !feed_zeros_polled(gap, feed, deadline_exceeded) {
                return Ok(Streamed::Stopped);
            }
            pos += gap;
            if pos >= logical_len {
                break;
            }
        }
        if seg.missing {
            continue;
        }
        let Some(bytes) = scratch.get(&seg.key).await? else {
            if all_present {
                let fill = seg.size.min(logical_len - pos);
                if !feed_zeros_polled(fill, feed, deadline_exceeded) {
                    return Ok(Streamed::Stopped);
                }
                pos += fill;
            }
            continue;
        };
        let skip = pos.saturating_sub(start) as usize;
        if skip >= bytes.len() {
            continue;
        }
        // Compare in u64 before narrowing: `(logical_len - pos) as
        // usize` truncates on wasm32 for files over 4 GiB.
        let take = ((bytes.len() - skip) as u64).min(logical_len - pos) as usize;
        feed.bytes(&bytes[skip..skip + take]);
        pos += take as u64;
    }
    if pos < logical_len {
        feed.boundary(segs.len(), pos);
        if !feed_zeros_polled(logical_len - pos, feed, deadline_exceeded) {
            return Ok(Streamed::Stopped);
        }
    }
    Ok(Streamed::Done)
}

fn spool_digest(segs: &[StagedSpoolSegment], logical_len: u64) -> String {
    let mut hasher = Sha256::new();
    hasher.update(logical_len.to_le_bytes());
    for seg in segs {
        hasher.update(seg.size.to_le_bytes());
        hasher.update(seg.crc32.to_le_bytes());
        hasher.update([u8::from(seg.missing)]);
    }
    hex::encode(hasher.finalize())
}

async fn count_vanished<S: ScratchStore>(
    segs: &[StagedSpoolSegment],
    spool_prefix: &str,
    scratch: &S,
) -> Result<u32, VerifyError> {
    if segs.iter().all(|s| s.missing) {
        return Ok(0);
    }
    let present: HashSet<String> = scratch.list_keys(spool_prefix).await?.into_iter().collect();
    Ok(segs
        .iter()
        .filter(|s| !s.missing && !present.contains(&s.key))
        .count() as u32)
}

struct BlockCounter<'a> {
    block_crc32s: &'a [u32],
    block_size: u64,
    hasher: crc32fast::Hasher,
    in_block: u64,
    index: usize,
    bad: u32,
    fingerprint: String,
    boundary: Option<JudgeCursor>,
}

impl<'a> BlockCounter<'a> {
    fn new(block_crc32s: &'a [u32], block_size: u64, fingerprint: String) -> Self {
        Self {
            block_crc32s,
            block_size,
            hasher: crc32fast::Hasher::new(),
            in_block: 0,
            index: 0,
            bad: 0,
            fingerprint,
            boundary: None,
        }
    }

    fn resume(block_crc32s: &'a [u32], block_size: u64, cursor: &JudgeCursor) -> Self {
        Self {
            block_crc32s,
            block_size,
            hasher: crc32fast::Hasher::new_with_initial_len(cursor.crc32, cursor.in_block),
            in_block: cursor.in_block,
            index: cursor.block_index,
            bad: cursor.bad,
            fingerprint: cursor.fingerprint.clone(),
            boundary: Some(cursor.clone()),
        }
    }

    fn snapshot(&self, segment: usize, pos: u64) -> JudgeCursor {
        JudgeCursor {
            segment,
            pos,
            block_index: self.index,
            in_block: self.in_block,
            crc32: self.hasher.clone().finalize(),
            bad: self.bad,
            fingerprint: self.fingerprint.clone(),
        }
    }
}

fn valid_cursor(
    cursor: &JudgeCursor,
    fingerprint: &str,
    segments: usize,
    logical_len: u64,
    block_size: u64,
    block_count: usize,
) -> bool {
    if cursor.fingerprint != fingerprint
        || cursor.segment > segments
        || cursor.pos > logical_len
        || cursor.block_index > block_count
        || cursor.bad as usize > cursor.block_index
    {
        return false;
    }
    if cursor.block_index >= block_count {
        return cursor.in_block == 0
            && (block_count as u64)
                .checked_mul(block_size)
                .is_some_and(|covered| cursor.pos >= covered);
    }
    if cursor.in_block >= block_size {
        return false;
    }
    (cursor.block_index as u64)
        .checked_mul(block_size)
        .and_then(|bytes| bytes.checked_add(cursor.in_block))
        == Some(cursor.pos)
}

impl BlockCounter<'_> {
    fn update(&mut self, mut bytes: &[u8]) {
        while !bytes.is_empty() {
            if self.index >= self.block_crc32s.len() {
                return;
            }
            // Keep the room in u64 until bounded by the input length:
            // narrowing first would truncate on wasm32 for a block
            // size above 4 GiB.
            let room = self.block_size - self.in_block;
            let take = room.min(bytes.len() as u64) as usize;
            self.hasher.update(&bytes[..take]);
            self.in_block += take as u64;
            bytes = &bytes[take..];
            if self.in_block == self.block_size {
                self.finish_block();
            }
        }
    }

    fn zeros(&mut self, mut n: u64) {
        while n > 0 {
            if self.index >= self.block_crc32s.len() {
                return;
            }
            let room = self.block_size - self.in_block;
            let take = room.min(n);
            crc32_zeros(&mut self.hasher, take);
            self.in_block += take;
            n -= take;
            if self.in_block == self.block_size {
                self.finish_block();
            }
        }
    }

    fn finish_block(&mut self) {
        let want = self.block_crc32s[self.index];
        let got = std::mem::replace(&mut self.hasher, crc32fast::Hasher::new()).finalize();
        if got != want {
            self.bad += 1;
        }
        self.index += 1;
        self.in_block = 0;
    }

    fn finish(mut self) -> u32 {
        // PAR2 checksums a short final block as if zero-padded to the block size.
        if self.index < self.block_crc32s.len() && self.in_block > 0 {
            let pad = self.block_size - self.in_block;
            crc32_zeros(&mut self.hasher, pad);
            self.finish_block();
        }
        self.bad + (self.block_crc32s.len() - self.index) as u32
    }
}

impl LogicalSink for BlockCounter<'_> {
    fn bytes(&mut self, bytes: &[u8]) {
        self.update(bytes);
    }

    fn zeros(&mut self, n: u64) {
        BlockCounter::zeros(self, n);
    }

    fn boundary(&mut self, segment: usize, pos: u64) {
        self.boundary = Some(self.snapshot(segment, pos));
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "internal spooled verdict helper passes explicit recovery, scratch and deadline state"
)]
async fn judge_spooled<S: ScratchStore>(
    matched: Option<(&RecoverySet, &RecoveryFile)>,
    missing_segments: u32,
    seg_crcs: &[(u32, u64)],
    segs: &[StagedSpoolSegment],
    total_segments: usize,
    logical_len: u64,
    spool_prefix: &str,
    scratch: &S,
    deadline_exceeded: &dyn Fn() -> bool,
    cursor: &mut Option<JudgeCursor>,
) -> Result<Option<(u32, Option<String>, String)>, VerifyError> {
    let digest = spool_digest(segs, logical_len);
    let (missing_blocks, par2_set_id) = match matched {
        None => {
            let vanished = count_vanished(segs, spool_prefix, scratch).await?;
            (missing_segments + vanished, None)
        }
        Some((set, entry)) => {
            let set_hex = hex::encode(set.set_id);
            let healthy = missing_segments == 0
                && set
                    .precheck_bytes(&entry.filename_bytes, seg_crcs)
                    .unwrap_or(false);
            let intact = healthy && count_vanished(segs, spool_prefix, scratch).await? == 0;
            if intact {
                (0, Some(set_hex))
            } else if set.block_size == 0 || logical_len > entry.length {
                (entry.block_crc32s.len() as u32, Some(set_hex))
            } else {
                let fingerprint = format!(
                    "{digest}:{set_hex}:{}:{}",
                    set.block_size,
                    entry.block_crc32s.len()
                );
                let resume = cursor.take().filter(|saved| {
                    valid_cursor(
                        saved,
                        &fingerprint,
                        segs.len(),
                        logical_len,
                        set.block_size,
                        entry.block_crc32s.len(),
                    )
                });
                let (mut counter, start_segment, start_pos) = match &resume {
                    Some(saved) => (
                        BlockCounter::resume(&entry.block_crc32s, set.block_size, saved),
                        saved.segment,
                        saved.pos,
                    ),
                    None => (
                        BlockCounter::new(&entry.block_crc32s, set.block_size, fingerprint),
                        0,
                        0,
                    ),
                };
                let streamed = match stream_logical(
                    segs,
                    total_segments,
                    logical_len,
                    start_segment,
                    start_pos,
                    scratch,
                    deadline_exceeded,
                    &mut counter,
                )
                .await
                {
                    Ok(streamed) => streamed,
                    Err(error) => {
                        *cursor = counter.boundary;
                        return Err(error);
                    }
                };
                match streamed {
                    Streamed::Done => (counter.finish(), Some(set_hex)),
                    Streamed::Stopped => {
                        *cursor = counter.boundary;
                        return Ok(None);
                    }
                }
            }
        }
    };
    *cursor = None;
    Ok(Some((missing_blocks, par2_set_id, digest)))
}

async fn load_sets<S: ScratchStore>(
    files: &[ParsedFile],
    progress: &VerifyProgress,
    scratch: &S,
    caps: &VerifyCaps,
) -> Result<Vec<RecoverySet>, VerifyError> {
    let mut builders: BTreeMap<[u8; 16], RecoverySetBuilder> = BTreeMap::new();
    let mut any_par2 = false;
    for (idx, file) in files.iter().enumerate() {
        if !file.is_par2 {
            continue;
        }
        any_par2 = true;
        let Some(staged) = progress.staged.get(&idx) else {
            continue;
        };
        if staged.spool.is_empty() {
            let Some(bytes) = scratch.get(&staged.key).await? else {
                continue;
            };
            let complete = complete_packet_prefix(&bytes);
            if complete > 0 {
                feed_par2_bytes(&mut builders, &bytes[..complete], caps.max_par2_bytes);
            }
            continue;
        }
        let mut pending: Vec<u8> = Vec::new();
        let mut usable = true;
        for seg in &staged.spool {
            if seg.missing {
                usable = false;
                break;
            }
            let Some(bytes) = scratch.get(&seg.key).await? else {
                usable = false;
                break;
            };
            pending.extend_from_slice(&bytes);
            let complete = complete_packet_prefix(&pending);
            if complete > 0 {
                feed_par2_bytes(&mut builders, &pending[..complete], caps.max_par2_bytes);
                pending.drain(..complete);
            }
            if pending.len() as u64 > caps.max_par2_bytes {
                usable = false;
                break;
            }
        }
        if usable && !pending.is_empty() {
            feed_par2_bytes(&mut builders, &pending, caps.max_par2_bytes);
        }
    }
    if !any_par2 {
        return Ok(Vec::new());
    }
    let mut sets = Vec::new();
    for builder in builders.into_values() {
        if let Ok(set) = builder.finish() {
            sets.push(set);
        }
    }
    sets.sort_by_key(|s| s.set_id);
    Ok(sets)
}

fn feed_par2_bytes(
    builders: &mut BTreeMap<[u8; 16], RecoverySetBuilder>,
    bytes: &[u8],
    max_packet: u64,
) {
    let Some(set_id) = peek_set_id(bytes) else {
        return;
    };
    if !packets_within_bound(bytes, max_packet) {
        return;
    }
    let mut trial = builders.get(&set_id).cloned().unwrap_or_default();
    if trial.add_stream(bytes).is_ok() {
        builders.insert(set_id, trial);
    }
}

fn complete_packet_prefix(bytes: &[u8]) -> usize {
    let mut offset = 0usize;
    while let Some(header) = bytes
        .get(offset..)
        .and_then(|rest| rest.first_chunk::<16>())
    {
        let len = u64::from_le_bytes([
            header[8], header[9], header[10], header[11], header[12], header[13], header[14],
            header[15],
        ]);
        if len < 64 || len % 4 != 0 {
            break;
        }
        let Ok(len) = usize::try_from(len) else {
            break;
        };
        let Some(next) = offset.checked_add(len) else {
            break;
        };
        if next > bytes.len() {
            break;
        }
        offset = next;
    }
    offset
}

fn packets_within_bound(bytes: &[u8], max_packet: u64) -> bool {
    let mut offset = 0usize;
    while offset < bytes.len() {
        let Some(header) = bytes
            .get(offset..)
            .and_then(|rest| rest.first_chunk::<16>())
        else {
            return false;
        };
        let len = u64::from_le_bytes([
            header[8], header[9], header[10], header[11], header[12], header[13], header[14],
            header[15],
        ]);
        if len > max_packet || len < 64 || len % 4 != 0 {
            return false;
        }
        let Ok(len) = usize::try_from(len) else {
            return false;
        };
        let Some(next) = offset.checked_add(len) else {
            return false;
        };
        if next > bytes.len() {
            return false;
        }
        offset = next;
    }
    true
}

fn match_set_file<'a>(
    sets: &'a [RecoverySet],
    file: &ParsedFile,
    segs: &[StagedSpoolSegment],
    total_segments: usize,
    claimed: &mut HashSet<[u8; 16]>,
) -> Option<(&'a RecoverySet, &'a RecoveryFile)> {
    for set in sets {
        if let Some(entry) = set.protected_file_by_name(&file.name) {
            if claimed.insert(entry.file_id) {
                return Some((set, entry));
            }
        }
    }
    if segs.len() >= total_segments && segs.iter().all(|s| !s.missing) {
        let len = segs
            .iter()
            .try_fold(0u64, |acc, s| acc.checked_add(s.size))?;
        let mut found: Option<(&RecoverySet, &RecoveryFile)> = None;
        for set in sets {
            for entry in set.files.values() {
                if entry.protected
                    && entry.has_file_desc
                    && entry.length == len
                    && !claimed.contains(&entry.file_id)
                {
                    if found.is_some() {
                        return None;
                    }
                    found = Some((set, entry));
                }
            }
        }
        if let Some((set, entry)) = found {
            claimed.insert(entry.file_id);
            return Some((set, entry));
        }
    }
    None
}

fn claim_staged(
    sets: &[RecoverySet],
    files: &[ParsedFile],
    progress: &VerifyProgress,
    claimed: &mut HashSet<[u8; 16]>,
) {
    for (idx, file) in files.iter().enumerate() {
        if file.is_par2 {
            continue;
        }
        let Some(staged) = progress.staged.get(&idx) else {
            continue;
        };
        let Some(set_hex) = &staged.par2_set_id else {
            continue;
        };
        let mut candidates: Vec<&str> = set_hex.split('+').collect();
        if candidates.is_empty() {
            candidates.push(set_hex.as_str());
        }
        for set in sets {
            if !candidates.contains(&hex::encode(set.set_id).as_str()) {
                continue;
            }
            if let Some(entry) = set.protected_file_by_name(&file.name) {
                claimed.insert(entry.file_id);
            } else if let Some(entry) = set
                .files
                .values()
                .find(|e| e.protected && e.has_file_desc && e.length == staged.size)
            {
                claimed.insert(entry.file_id);
            }
        }
    }
}

fn judge_file(
    matched: Option<(&RecoverySet, &RecoveryFile)>,
    missing_segments: u32,
    vanished: u32,
    seg_crcs: &[(u32, u64)],
    assembled: &[u8],
) -> (u32, Option<String>) {
    let Some((set, entry)) = matched else {
        return (missing_segments + vanished, None);
    };
    let set_hex = hex::encode(set.set_id);
    if missing_segments == 0
        && vanished == 0
        && (set
            .precheck_bytes(&entry.filename_bytes, seg_crcs)
            .unwrap_or(false)
            || set.verify_bytes(&entry.filename_bytes, assembled).is_ok())
    {
        return (0, Some(set_hex));
    }
    (count_bad_blocks(set, entry, assembled), Some(set_hex))
}

fn count_bad_blocks(set: &RecoverySet, entry: &RecoveryFile, assembled: &[u8]) -> u32 {
    let total = entry.block_crc32s.len() as u32;
    if set.block_size == 0 || assembled.len() as u64 > entry.length {
        return total;
    }
    let bs = set.block_size as usize;
    let mut bad = 0u32;
    for (i, &want) in entry.block_crc32s.iter().enumerate() {
        let start = i * bs;
        if start >= assembled.len() {
            bad += 1;
            continue;
        }
        let end = (start + bs).min(assembled.len());
        let mut h = crc32fast::Hasher::new();
        h.update(&assembled[start..end]);
        if end - start < bs {
            const ZEROS: [u8; 8192] = [0u8; 8192];
            let mut pad = bs - (end - start);
            while pad > 0 {
                let take = pad.min(ZEROS.len());
                h.update(&ZEROS[..take]);
                pad -= take;
            }
        }
        if h.finalize() != want {
            bad += 1;
        }
    }
    bad
}

fn data_size_refused(files: &[ParsedFile], progress: &VerifyProgress) -> u32 {
    files
        .iter()
        .enumerate()
        .filter(|(_, file)| !file.is_par2)
        .filter_map(|(idx, _)| progress.staged.get(&idx))
        .map(|staged| staged.size_refused_blocks)
        .sum()
}

fn finalize(
    files: &[ParsedFile],
    sets: &[RecoverySet],
    progress: &mut VerifyProgress,
) -> VerifyOutcome {
    progress.repair_set_ids = Vec::new();
    let recovery_by_set: HashMap<String, u32> = sets
        .iter()
        .map(|s| (hex::encode(s.set_id), s.recovery_blocks as u32))
        .collect();
    let mut missing_by_set: BTreeMap<String, u32> = BTreeMap::new();
    for (idx, file) in files.iter().enumerate() {
        if file.is_par2 {
            continue;
        }
        let Some(staged) = progress.staged.get(&idx) else {
            return VerifyOutcome::Incomplete;
        };
        if staged.missing_blocks == 0 {
            continue;
        }
        match &staged.par2_set_id {
            None => {
                progress.par2_set_id = None;
                progress.missing_blocks = staged.missing_blocks;
                progress.size_refused_blocks = data_size_refused(files, progress);
                return VerifyOutcome::Unrecoverable {
                    par2_set_id: None,
                    missing_blocks: staged.missing_blocks,
                    size_refused_blocks: progress.size_refused_blocks,
                };
            }
            Some(set_id) => {
                *missing_by_set.entry(set_id.clone()).or_default() += staged.missing_blocks;
            }
        }
    }
    for (set_id, missing) in &missing_by_set {
        let recovery = recovery_by_set.get(set_id).copied().unwrap_or(0);
        if *missing > recovery {
            progress.par2_set_id = Some(set_id.clone());
            progress.missing_blocks = *missing;
            progress.size_refused_blocks = data_size_refused(files, progress);
            return VerifyOutcome::Unrecoverable {
                par2_set_id: Some(set_id.clone()),
                missing_blocks: *missing,
                size_refused_blocks: progress.size_refused_blocks,
            };
        }
    }
    if !missing_by_set.is_empty() {
        let set_ids: Vec<String> = missing_by_set.keys().cloned().collect();
        let missing: u32 = missing_by_set.values().sum();
        let set_id = if set_ids.len() == 1 {
            progress.repair_set_ids = Vec::new();
            set_ids.into_iter().next().expect("one set")
        } else {
            let combined = content_sha256_hex(set_ids.join("+").as_bytes());
            progress.repair_set_ids = set_ids;
            combined
        };
        progress.par2_set_id = Some(set_id.clone());
        progress.missing_blocks = missing;
        progress.size_refused_blocks = data_size_refused(files, progress);
        if progress.size_refused_blocks > 0 {
            return VerifyOutcome::Unrecoverable {
                par2_set_id: Some(set_id),
                missing_blocks: missing,
                size_refused_blocks: progress.size_refused_blocks,
            };
        }
        return VerifyOutcome::RepairNeeded {
            par2_set_id: set_id,
            missing_blocks: missing,
        };
    }
    progress.repair_set_ids = Vec::new();
    progress.par2_set_id = sets.first().map(|s| hex::encode(s.set_id));
    progress.missing_blocks = 0;
    progress.size_refused_blocks = data_size_refused(files, progress);
    VerifyOutcome::Complete
}

async fn write_manifest<S: ScratchStore>(
    job_id: &str,
    round: u32,
    files: &[ParsedFile],
    progress: &VerifyProgress,
    scratch: &S,
    dirty: bool,
) -> Result<(), VerifyError> {
    if !dirty {
        return Ok(());
    }
    let entries: Vec<ManifestEntry> = files
        .iter()
        .enumerate()
        .filter_map(|(idx, file)| {
            progress.staged.get(&idx).map(|staged| ManifestEntry {
                file_name: file.name.clone(),
                key: staged.key.clone(),
                size: staged.size,
                role: if file.is_par2 { "par2" } else { "data" }.to_string(),
                segments: staged.spool.iter().map(|s| s.key.clone()).collect(),
                missing: staged
                    .spool
                    .iter()
                    .enumerate()
                    .filter(|(_, s)| s.missing)
                    .map(|(i, _)| i)
                    .collect(),
                size_refused: staged
                    .spool
                    .iter()
                    .enumerate()
                    .filter(|(_, s)| s.size_refused)
                    .map(|(i, _)| i)
                    .collect(),
            })
        })
        .collect();
    let mut staging_hasher = Sha256::new();
    for idx in 0..files.len() {
        if let Some(staged) = progress.staged.get(&idx) {
            staging_hasher.update(idx.to_le_bytes());
            staging_hasher.update(staged.sha256.as_bytes());
            staging_hasher.update(staged.size.to_le_bytes());
        }
    }
    let manifest = ScratchManifest {
        staging_id: hex::encode(staging_hasher.finalize()),
        files: entries,
    };
    let json = serde_json::to_string(&manifest)
        .map_err(|_| VerifyError::Transient("manifest encode failed".into()))?;
    let key = VerifyProgress::manifest_key(job_id, round);
    let meta = StagedFile {
        size: json.len() as u64,
        sha256: content_sha256_hex(json.as_bytes()),
        key: key.clone(),
        missing_blocks: 0,
        size_refused_blocks: 0,
        par2_set_id: None,
        spool: Vec::new(),
        crc32: 0,
        missing: false,
    };
    scratch.put(&key, json.into_bytes(), &meta).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn srec(size: u64) -> StagedSpoolSegment {
        StagedSpoolSegment {
            key: "k".into(),
            size,
            crc32: 0,
            missing: false,
            size_refused: false,
        }
    }

    fn smissing() -> StagedSpoolSegment {
        StagedSpoolSegment {
            missing: true,
            ..srec(0)
        }
    }

    const JOB: &str = "job_x";

    #[test]
    fn scratch_keys_follow_the_plan_layout() {
        assert_eq!(
            VerifyProgress::scratch_prefix(JOB, 2),
            "ingest-scratch/job_x/r2/"
        );
        let key = VerifyProgress::file_key(JOB, 0, 3, "a/b.flac");
        assert!(key.starts_with("ingest-scratch/job_x/r0/in/0003-"));
        assert!(!key.contains("a/b"), "hostile names never reach key space");
        assert_ne!(
            VerifyProgress::file_key(JOB, 0, 0, "track.flac"),
            VerifyProgress::file_key(JOB, 0, 1, "track.flac")
        );
        assert_eq!(
            VerifyProgress::manifest_key(JOB, 0),
            "ingest-scratch/job_x/r0/in/manifest.json"
        );
        assert_eq!(
            VerifyProgress::spool_key(JOB, 1, 2, 3),
            "ingest-scratch/job_x/r1/spool/0002/000003"
        );
        assert_eq!(
            VerifyProgress::spool_meta_key(JOB, 1, 2),
            "ingest-scratch/job_x/r1/spool/0002/index.json"
        );
    }

    #[test]
    fn implied_len_uses_only_proven_geometry() {
        let gapped = vec![srec(4), smissing(), smissing()];
        assert_eq!(implied_len(&gapped, 3), Some(12));
        assert_eq!(implied_len(&[srec(4), srec(3), srec(2)], 3), Some(9));
        assert_eq!(implied_len(&[smissing(), srec(5)], 2), None);
    }

    fn parsed(name: &str, is_par2: bool) -> ParsedFile {
        ParsedFile {
            name: name.into(),
            is_par2,
            segment_ids: vec!["s@x".into()],
            segment_bytes: vec![None],
        }
    }

    fn set(byte: u8, recovery_blocks: usize) -> RecoverySet {
        RecoverySet {
            set_id: [byte; 16],
            block_size: 256,
            recovery_blocks,
            files: HashMap::new(),
        }
    }

    fn staged(sha: &str, missing_blocks: u32, par2_set_id: Option<String>) -> StagedFile {
        StagedFile {
            key: "k".into(),
            size: 1,
            sha256: sha.into(),
            missing_blocks,
            size_refused_blocks: 0,
            par2_set_id,
            spool: Vec::new(),
            crc32: 0,
            missing: false,
        }
    }

    #[test]
    fn finalize_judges_every_damaged_set_before_dispatching_repair() {
        let a = set(0x0a, 4);
        let b = set(0x0b, 1);
        let a_hex = hex::encode(a.set_id);
        let b_hex = hex::encode(b.set_id);
        let files = vec![parsed("a.flac", false), parsed("b.flac", false)];
        let mut progress = VerifyProgress::new(0);
        progress.staged.insert(0, staged("sha", 2, Some(a_hex)));
        progress
            .staged
            .insert(1, staged("sha", 3, Some(b_hex.clone())));
        let outcome = finalize(&files, &[a, b], &mut progress);
        assert_eq!(
            outcome,
            VerifyOutcome::Unrecoverable {
                par2_set_id: Some(b_hex),
                missing_blocks: 3,
                size_refused_blocks: 0,
            }
        );
    }

    #[test]
    fn finalize_combined_id_stays_bounded_past_eight_sets() {
        let sets: Vec<RecoverySet> = (0..9u8).map(|i| set(0x10 + i, 4)).collect();
        let files: Vec<ParsedFile> = (0..9)
            .map(|i| parsed(&format!("f{i}.flac"), false))
            .collect();
        let mut progress = VerifyProgress::new(0);
        for (i, s) in sets.iter().enumerate() {
            progress
                .staged
                .insert(i, staged("sha", 1, Some(hex::encode(s.set_id))));
        }
        let outcome = finalize(&files, &sets, &mut progress);
        let VerifyOutcome::RepairNeeded {
            par2_set_id,
            missing_blocks,
        } = outcome
        else {
            panic!("expected repair, got {outcome:?}");
        };
        assert_eq!(missing_blocks, 9);
        assert_eq!(par2_set_id.len(), 64);
        assert_eq!(progress.repair_set_ids.len(), 9);
        let decided = crate::repair::decide_repair(
            "job_0123456789abcdef",
            "user",
            "idem",
            &par2_set_id,
            missing_blocks,
            1,
        );
        assert!(matches!(decided, Ok(Some(_))), "{decided:?}");
    }

    #[test]
    fn finalize_single_set_dispatch_keeps_its_own_id() {
        let a = set(0x0a, 4);
        let a_hex = hex::encode(a.set_id);
        let files = vec![parsed("a.flac", false)];
        let mut progress = VerifyProgress::new(0);
        progress
            .staged
            .insert(0, staged("sha", 2, Some(a_hex.clone())));
        let outcome = finalize(&files, &[a], &mut progress);
        assert_eq!(
            outcome,
            VerifyOutcome::RepairNeeded {
                par2_set_id: a_hex,
                missing_blocks: 2,
            }
        );
        assert!(progress.repair_set_ids.is_empty());
    }

    fn reference_crc32(bytes: &[u8]) -> u32 {
        let mut crc = !0u32;
        for &byte in bytes {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                crc = (crc >> 1) ^ (0xEDB88320 & 0u32.wrapping_sub(crc & 1));
            }
        }
        !crc
    }

    #[test]
    fn reference_crc32_check_vectors() {
        assert_eq!(reference_crc32(b""), 0);
        assert_eq!(reference_crc32(b"123456789"), 0xCBF43926);
    }

    #[test]
    fn block_counter_matches_independent_reference_across_resume_boundaries() {
        const BLOCK: usize = 128;
        let mut input: Vec<u8> = (0..309).map(|i| ((i * 37 + 11) % 251 + 1) as u8).collect();
        input[65..130].fill(0);
        let wants: Vec<u32> = input
            .chunks(BLOCK)
            .map(|chunk| {
                let mut padded = chunk.to_vec();
                padded.resize(BLOCK, 0);
                reference_crc32(&padded)
            })
            .collect();

        fn feed(counter: &mut BlockCounter<'_>, data: &[u8], start: usize, end: usize) {
            let mut pos = start;
            while pos < end {
                let stop = if pos < 65 {
                    end.min(65)
                } else if pos < 130 {
                    end.min(130)
                } else {
                    end
                };
                if (65..130).contains(&pos) {
                    counter.zeros((stop - pos) as u64);
                } else {
                    counter.bytes(&data[pos..stop]);
                }
                pos = stop;
            }
        }

        for corrupt in [false, true] {
            let mut data = input.clone();
            if corrupt {
                data[175] ^= 1;
            }
            for split in [63, 64, 65, 127, 128, 129] {
                let mut first = BlockCounter::new(&wants, BLOCK as u64, "fp".into());
                feed(&mut first, &data, 0, split);
                first.boundary(1, split as u64);
                let cursor = first.boundary.expect("snapshot");
                assert!(valid_cursor(
                    &cursor,
                    "fp",
                    2,
                    data.len() as u64,
                    BLOCK as u64,
                    wants.len()
                ));
                let mut resumed = BlockCounter::resume(&wants, BLOCK as u64, &cursor);
                feed(&mut resumed, &data, split, data.len());
                assert_eq!(
                    resumed.finish(),
                    u32::from(corrupt),
                    "split={split}, corrupt={corrupt}"
                );
            }
        }
    }

    #[test]
    fn crc32_zeros_matches_hashing_real_zeros() {
        for n in [0u64, 1, 7, 255, 256, 100_000, (1 << 20) + 3] {
            let mut fast = crc32fast::Hasher::new();
            fast.update(b"prefix");
            crc32_zeros(&mut fast, n);
            fast.update(b"suffix");
            let mut slow = crc32fast::Hasher::new();
            slow.update(b"prefix");
            let zeros = [0u8; 8192];
            let mut remaining = n;
            while remaining > 0 {
                let take = remaining.min(zeros.len() as u64) as usize;
                slow.update(&zeros[..take]);
                remaining -= take as u64;
            }
            slow.update(b"suffix");
            assert_eq!(fast.finalize(), slow.finalize(), "n={n}");
        }
    }

    #[test]
    fn block_counter_resumes_from_a_boundary_snapshot() {
        let crc = |bytes: &[u8]| crc32fast::hash(bytes);
        let wants = [crc(b"abcd\0\0\0\0"), crc(b"not-zero"), crc(&[0u8; 8])];
        let mut first = BlockCounter::new(&wants, 8, "fp".into());
        first.bytes(b"abc");
        first.boundary(1, 3);
        let cursor = first.boundary.expect("snapshot");
        assert!(valid_cursor(&cursor, "fp", 4, 20, 8, wants.len()));
        let mut resumed = BlockCounter::resume(&wants, 8, &cursor);
        resumed.bytes(b"d");
        resumed.zeros(16);
        assert_eq!(resumed.finish(), 1);
    }

    #[test]
    fn valid_cursor_rejects_foreign_or_inconsistent_state() {
        let base = JudgeCursor {
            segment: 1,
            pos: 10,
            block_index: 1,
            in_block: 2,
            crc32: 7,
            bad: 1,
            fingerprint: "fp".into(),
        };
        assert!(valid_cursor(&base, "fp", 4, 64, 8, 8));
        assert!(!valid_cursor(&base, "other", 4, 64, 8, 8), "foreign");
        assert!(
            !valid_cursor(
                &JudgeCursor {
                    pos: 11,
                    ..base.clone()
                },
                "fp",
                4,
                64,
                8,
                8
            ),
            "pos disagrees with the block state"
        );
        assert!(
            !valid_cursor(
                &JudgeCursor {
                    bad: 2,
                    ..base.clone()
                },
                "fp",
                4,
                64,
                8,
                8
            ),
            "more bad blocks than finished blocks"
        );
        assert!(
            !valid_cursor(
                &JudgeCursor {
                    in_block: 8,
                    pos: 16,
                    ..base.clone()
                },
                "fp",
                4,
                64,
                8,
                8
            ),
            "a full block would have finished"
        );
        assert!(
            !valid_cursor(
                &JudgeCursor {
                    segment: 5,
                    ..base.clone()
                },
                "fp",
                4,
                64,
                8,
                8
            ),
            "segment out of range"
        );
        let done = JudgeCursor {
            segment: 4,
            pos: 70,
            block_index: 8,
            in_block: 0,
            crc32: 0,
            bad: 3,
            fingerprint: "fp".into(),
        };
        assert!(valid_cursor(&done, "fp", 4, 80, 8, 8));
    }

    #[test]
    fn spool_digest_binds_the_segment_records() {
        let segs = vec![srec(4), smissing()];
        let a = spool_digest(&segs, 12);
        assert_eq!(a, spool_digest(&segs, 12), "deterministic");
        assert_ne!(a, spool_digest(&segs, 13), "length is bound");
        let mut changed = segs.clone();
        changed[0].crc32 = 42;
        assert_ne!(a, spool_digest(&changed, 12), "records are bound");
        assert_eq!(a.len(), 64);
    }

    struct MapScratch(HashMap<String, Vec<u8>>);

    impl ScratchStore for MapScratch {
        async fn head(&self, _key: &str) -> Result<Option<StagedFile>, VerifyError> {
            Ok(None)
        }

        async fn get(&self, key: &str) -> Result<Option<Vec<u8>>, VerifyError> {
            Ok(self.0.get(key).cloned())
        }

        async fn put(
            &self,
            _key: &str,
            _bytes: Vec<u8>,
            _meta: &StagedFile,
        ) -> Result<(), VerifyError> {
            Ok(())
        }

        async fn list_keys(&self, prefix: &str) -> Result<Vec<String>, VerifyError> {
            Ok(self
                .0
                .keys()
                .filter(|k| k.starts_with(prefix))
                .cloned()
                .collect())
        }
    }

    fn krec(key: &str, size: u64) -> StagedSpoolSegment {
        StagedSpoolSegment {
            key: key.into(),
            size,
            crc32: 0,
            missing: false,
            size_refused: false,
        }
    }

    #[tokio::test]
    async fn leading_run_without_part_size_is_capped_at_max_file_bytes() {
        let segs = vec![krec("a", 10), krec("b", 20), krec("c", 30), smissing()];
        let scratch = MapScratch(HashMap::from([
            ("a".to_string(), vec![1u8; 10]),
            ("b".to_string(), vec![2u8; 20]),
            ("c".to_string(), vec![3u8; 30]),
        ]));
        let caps = VerifyCaps {
            max_file_bytes: 25,
            ..VerifyCaps::default()
        };
        let loaded = load_segments(&segs, 4, None, None, &caps, &scratch)
            .await
            .expect("load")
            .expect("some");
        match loaded {
            LoadedFile::Assembled { bytes, .. } => assert_eq!(bytes.len(), 10),
            LoadedFile::Spooled { .. } => panic!("leading run assembles"),
        }
    }

    #[tokio::test]
    async fn vanished_spool_object_reads_as_zeros_and_counts() {
        let segs = vec![krec("a", 4), krec("b", 4), smissing()];
        let scratch = MapScratch(HashMap::from([("a".to_string(), vec![7u8; 4])]));
        let loaded = load_segments(&segs, 3, None, None, &VerifyCaps::default(), &scratch)
            .await
            .expect("load")
            .expect("some");
        match loaded {
            LoadedFile::Assembled { bytes, vanished } => {
                assert_eq!(bytes.len(), 12);
                assert_eq!(&bytes[..4], &[7u8; 4]);
                assert_eq!(&bytes[4..], &[0u8; 8]);
                assert_eq!(vanished, 1);
            }
            LoadedFile::Spooled { .. } => panic!("small file assembles"),
        }
    }

    #[tokio::test]
    async fn lying_par2_length_is_capped_by_geometry_and_the_nzb_bound() {
        let segs = vec![krec("a", 4), smissing(), smissing()];
        let scratch = MapScratch(HashMap::from([("a".to_string(), vec![7u8; 4])]));
        let caps = VerifyCaps {
            max_file_bytes: 2,
            ..VerifyCaps::default()
        };
        let loaded = load_segments(&segs, 3, Some(1 << 40), Some(100), &caps, &scratch)
            .await
            .expect("load")
            .expect("some");
        match loaded {
            LoadedFile::Spooled { logical_len } => assert_eq!(logical_len, 12),
            LoadedFile::Assembled { .. } => panic!("over the in-memory cap spools"),
        }
    }

    #[tokio::test]
    async fn stream_logical_resumes_at_a_segment_boundary() {
        let segs = vec![krec("a", 4), krec("b", 4), krec("c", 4)];
        let logical: Vec<u8> = (0u8..12).collect();
        let wants = [crc32fast::hash(&logical)];
        let scratch = MapScratch(HashMap::from([
            ("a".to_string(), logical[0..4].to_vec()),
            ("b".to_string(), logical[4..8].to_vec()),
            ("c".to_string(), logical[8..12].to_vec()),
        ]));
        let polls = std::cell::Cell::new(0u32);
        let deadline = || {
            polls.set(polls.get() + 1);
            polls.get() > 1
        };
        let mut first = BlockCounter::new(&wants, 12, "fp".into());
        let stopped = stream_logical(&segs, 3, 12, 0, 0, &scratch, &deadline, &mut first)
            .await
            .expect("stream");
        assert!(matches!(stopped, Streamed::Stopped));
        let cursor = first.boundary.expect("boundary snapshot");
        assert_eq!((cursor.segment, cursor.pos), (1, 4));

        let scratch = MapScratch(HashMap::from([
            ("b".to_string(), logical[4..8].to_vec()),
            ("c".to_string(), logical[8..12].to_vec()),
        ]));
        let mut resumed = BlockCounter::resume(&wants, 12, &cursor);
        let done = stream_logical(
            &segs,
            3,
            12,
            cursor.segment,
            cursor.pos,
            &scratch,
            &|| false,
            &mut resumed,
        )
        .await
        .expect("stream");
        assert!(matches!(done, Streamed::Done));
        assert_eq!(resumed.finish(), 0);
    }

    #[test]
    fn progress_roundtrips_with_legacy_defaults() {
        let legacy = serde_json::json!({"round": 1, "staged": {}});
        let progress: VerifyProgress = serde_json::from_value(legacy).unwrap();
        assert_eq!(progress.round, 1);
        assert!(progress.par2_set_id.is_none());
        assert_eq!(progress.missing_blocks, 0);
        assert!(progress.spool.is_empty());
    }

    #[test]
    fn progress_roundtrips_the_spool_cursor() {
        let mut progress = VerifyProgress::new(0);
        progress.spool.insert(
            1,
            vec![StagedSpoolSegment {
                key: "k/0".into(),
                size: 12,
                crc32: 9,
                missing: false,
                size_refused: false,
            }],
        );
        progress.judging.insert(
            1,
            JudgeCursor {
                segment: 2,
                pos: 24,
                block_index: 1,
                in_block: 8,
                crc32: 5,
                bad: 1,
                fingerprint: "fp".into(),
            },
        );
        let json = serde_json::to_string(&progress).unwrap();
        let back: VerifyProgress = serde_json::from_str(&json).unwrap();
        assert_eq!(back, progress);
    }

    fn header_with_len(len: u64) -> Vec<u8> {
        let mut out = Vec::with_capacity(16);
        out.extend_from_slice(b"PAR2\0PKT");
        out.extend_from_slice(&len.to_le_bytes());
        out
    }

    fn valid_64b_packet() -> Vec<u8> {
        let mut out = vec![0u8; 64];
        out[..8].copy_from_slice(b"PAR2\0PKT");
        out[8..16].copy_from_slice(&64u64.to_le_bytes());
        out
    }

    #[test]
    fn packet_walk_stops_on_max_declared_len() {
        let bytes = header_with_len(u64::MAX);
        assert_eq!(bytes.len(), 16);
        assert_eq!(complete_packet_prefix(&bytes), 0);
        assert!(!packets_within_bound(&bytes, u64::MAX));
    }

    #[test]
    fn packet_walk_overflow_needs_checked_add() {
        const ALIGNED_MAX: u64 = u64::MAX - 3;
        assert_eq!(ALIGNED_MAX % 4, 0);
        let mut bytes = valid_64b_packet();
        bytes.extend_from_slice(&header_with_len(ALIGNED_MAX));
        assert_eq!(bytes.len(), 80);
        assert_eq!(complete_packet_prefix(&bytes), 64);
        assert_eq!(64usize.wrapping_add(ALIGNED_MAX as usize), 60);
        assert!(!packets_within_bound(&bytes, u64::MAX));

        const WRAPPING_LEN: u64 = u64::MAX - 55;
        assert_eq!(WRAPPING_LEN % 4, 0);
        let mut first = valid_64b_packet();
        first[16..24].copy_from_slice(&72u64.to_le_bytes());
        let mut bound_bytes = first;
        bound_bytes.extend_from_slice(&header_with_len(WRAPPING_LEN));
        assert_eq!(bound_bytes.len(), 80);
        assert_eq!(64usize.wrapping_add(WRAPPING_LEN as usize), 8);
        assert!(!packets_within_bound(&bound_bytes, u64::MAX));
    }

    #[test]
    fn implied_len_overflow_is_none_for_present_missing_two_pow_63() {
        const TWO_POW_63: u64 = 1 << 63;
        let segs = vec![srec(TWO_POW_63), smissing()];
        assert_eq!(uniform_part_size(&segs, 2), Some(TWO_POW_63));
        assert_eq!(implied_len(&segs, 2), None);
        assert_eq!(TWO_POW_63.wrapping_add(TWO_POW_63), 0);
    }

    #[test]
    fn implied_len_all_present_sum_overflow_is_none() {
        const TWO_POW_63: u64 = 1 << 63;
        let segs = vec![srec(TWO_POW_63), srec(TWO_POW_63), srec(1)];
        assert_eq!(implied_len(&segs, 3), None);
        assert_eq!(TWO_POW_63.wrapping_add(TWO_POW_63).wrapping_add(1), 1);
    }

    #[test]
    fn size_refused_event_line_pins_job_facts_for_both_reasons() {
        assert_eq!(
            format_size_refused_event("job_0123456789abcdef", 0, 0, 1, "fetch_too_large"),
            "article_size_refused job=job_0123456789abcdef round=0 file=0 segment=1 reason=fetch_too_large"
        );
        assert_eq!(
            format_size_refused_event("job_0123456789abcdef", 2, 3, 7, "over_article_cap"),
            "article_size_refused job=job_0123456789abcdef round=2 file=3 segment=7 reason=over_article_cap"
        );
    }

    #[test]
    fn size_refused_emission_calls_the_shared_formatter() {
        // Read the source rather than the log because `console_log!`
        // expands to a `web_sys` call that aborts host tests.
        let src = include_str!("verify.rs")
            .split_once("#[cfg(test)]")
            .expect("test module must exist")
            .0;
        let marker = "fn format_size_refused_event(";
        let def = src.find(marker).expect("helper must exist");
        let call = "format_size_refused_event(job_id, round, file_index, segment, reason)";
        let rel = src[def + marker.len()..]
            .find(call)
            .expect("the refusal site must render through the shared helper");
        let call_abs = def + marker.len() + rel;
        let window = &src[call_abs..(call_abs + call.len() + 400).min(src.len())];
        assert!(
            window.contains("worker::console_log!"),
            "the shared helper's line must be emitted via worker::console_log! at the refusal site"
        );
    }

    #[test]
    fn size_refused_total_excludes_par2_files() {
        let a = set(0x0a, 2);
        let a_hex = hex::encode(a.set_id);
        let files = vec![parsed("a.flac", false), parsed("a.par2", true)];
        let mut progress = VerifyProgress::new(0);
        progress
            .staged
            .insert(0, staged("sha", 1, Some(a_hex.clone())));
        let mut par2_staged = staged("par2sha", 1, Some(a_hex.clone()));
        par2_staged.size_refused_blocks = 1;
        progress.staged.insert(1, par2_staged);
        let outcome = finalize(&files, &[a], &mut progress);
        assert_eq!(
            outcome,
            VerifyOutcome::RepairNeeded {
                par2_set_id: a_hex,
                missing_blocks: 1,
            }
        );
        assert_eq!(
            progress.size_refused_blocks, 0,
            "par2 refusals must not enter the data refusal total"
        );
    }
}
