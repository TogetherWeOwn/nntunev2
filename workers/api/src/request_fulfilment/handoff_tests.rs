use std::cell::{Cell, RefCell};

use futures_util::stream::{self, LocalBoxStream, Stream, StreamExt};
use nntune_core::flac_import::FlacImporter;
use nntune_music_source::transport::HttpRequest;
use sha2::{Digest, Sha256};

use super::fixtures::{block_on, decoded_flac, proof};
use super::placement::{place, Delivered, Placement, Slot};
use super::pull::hex;
use super::pull_tests::{code, config, link, NOW};
use super::stored_import::{decoded, Imported};
use super::{
    ticket_for, Checked, Download, FileProgress, FileStatus, HandoffError, IngestHandoff,
    IngestSink, IngestStatus, PulledFile, Regrant, SinkFile, SourceHandoff, VerifiedFile,
    MAX_FILE_BYTES,
};
use nntune_music_source::SignedLink;

// CC0 synthetic tones with the same length and different samples.
const RELEASE: &str = "00000000-0000-4000-8000-0000000000a1";
const TONE_A: &[u8] =
    include_bytes!("../../../../fixtures/synthetic-flac/private-staging/tone-a.flac");
const TONE_B: &[u8] =
    include_bytes!("../../../../fixtures/synthetic-flac/private-staging/tone-b.flac");

thread_local! {
    static CLOCK: Cell<u64> = const { Cell::new(NOW) };
}
fn clock() -> u64 {
    CLOCK.with(Cell::get)
}

fn chunks(bytes: Vec<u8>) -> LocalBoxStream<'static, Result<Vec<u8>, ()>> {
    let parts: Vec<_> = bytes.chunks(4093).map(|c| Ok(c.to_vec())).collect();
    stream::iter(parts).boxed_local()
}

/// What each download serves, in turn; tone A once these run out.
#[derive(Default)]
struct FakeDownload {
    opened: RefCell<Vec<HttpRequest>>,
    bodies: RefCell<Vec<Vec<u8>>>,
}

impl Download for FakeDownload {
    type Body = LocalBoxStream<'static, Result<Vec<u8>, ()>>;
    async fn open(&self, request: HttpRequest) -> Result<Self::Body, HandoffError> {
        self.opened.borrow_mut().push(request);
        CLOCK.with(|c| c.set(c.get() + 65));
        let mut bodies = self.bodies.borrow_mut();
        let next = (!bodies.is_empty()).then(|| bodies.remove(0));
        Ok(chunks(next.unwrap_or_else(|| TONE_A.to_vec())))
    }
}

#[derive(Default)]
struct FakeRegrant {
    asked: RefCell<Vec<String>>,
    stale: Cell<bool>,
}

impl Regrant for FakeRegrant {
    async fn regrant(
        &self,
        file: &PulledFile,
        now_unix: &dyn Fn() -> u64,
    ) -> Result<SignedLink, HandoffError> {
        let now = now_unix();
        self.asked.borrow_mut().push(file.request_id.clone());
        let mut fresh = link("https://src.example/f/2");
        fresh.expires_at_unix = if self.stale.get() { now } else { now + 60 };
        Ok(fresh)
    }
}

/// Each accepted ticket with what the sink was given: the heard file, the
/// stored digest and, when it uploaded, the stored FLAC it streamed.
type Accepted = (String, VerifiedFile, [u8; 32], Option<Vec<u8>>);

#[derive(Default)]
struct FakeSink {
    accepted: RefCell<Vec<Accepted>>,
    playing: RefCell<Option<String>>,
    /// The exact audio is already stored, so nothing is uploaded.
    stored: Cell<bool>,
}

impl IngestSink for FakeSink {
    async fn ingest<B, O>(
        &self,
        ticket: &str,
        _file: SinkFile<'_>,
        imported: &Imported,
        open: O,
    ) -> Result<Option<super::Staged>, HandoffError>
    where
        B: Stream<Item = Result<Vec<u8>, ()>>,
        O: AsyncFn() -> Result<B, HandoffError>,
    {
        let uploaded = match self.stored.get() {
            true => None,
            false => {
                let plan = &imported.import.storage;
                let body = super::stored_import::stored_flac(open().await?, plan, imported.stored);
                let read: Vec<_> = body.collect().await;
                let bytes = read.into_iter().collect::<Result<Vec<_>, _>>();
                Some(bytes.map_err(|()| HandoffError {
                    retryable: true,
                    code: "body_differs",
                })?)
            }
        };
        let entry = (
            ticket.to_owned(),
            imported.received.clone(),
            imported.stored.sha256,
            uploaded.map(|parts| parts.concat()),
        );
        self.accepted.borrow_mut().push(entry);
        Ok(None)
    }
    async fn status(&self, ticket: &str) -> Result<Option<IngestStatus>, HandoffError> {
        let known = self.accepted.borrow().iter().any(|(t, ..)| t == ticket);
        Ok(known.then_some(IngestStatus::Pending))
    }
    async fn serving(&self, _file: SinkFile<'_>) -> Result<Option<String>, HandoffError> {
        Ok(self.playing.borrow().clone())
    }
    async fn release(&self, _: &str, _: &[super::Entry]) -> Result<(), HandoffError> {
        Ok(())
    }
}

type Handoff = SourceHandoff<FakeDownload, FakeRegrant, FakeSink, fn() -> u64>;

fn handoff() -> Handoff {
    let (download, regrant, sink) = Default::default();
    SourceHandoff {
        config: config("https://src.example/api"),
        download,
        regrant,
        sink,
        now_unix: clock,
    }
}

fn pulled(request: &str, file: &str, bytes: Option<u64>, sha256: Option<&str>) -> PulledFile {
    let (file_id, sha256) = (file.into(), sha256.map(Into::into));
    let (isrc, recording_mbid, ticket) = Default::default();
    let status = FileStatus::Pending;
    let mut first = link("https://src.example/f/1");
    first.expires_at_unix = clock() + 60;
    PulledFile {
        request_id: request.into(),
        source_job_id: "sj-1".into(),
        link: first,
        file: FileProgress {
            file_id,
            isrc,
            disc_number: Some(1),
            track_number: Some(1),
            bytes,
            sha256,
            recording_mbid,
            ticket,
            status,
            checked: false,
            proof: Some(proof(RELEASE, (1, 1), decoded_flac(TONE_A))),
            staged: None,
        },
        release_mbid: Some(RELEASE.into()),
    }
}

/// Tone A's stored FLAC built independently: the plan's preamble, then every
/// received byte of its audio frames.
fn tone_a_stored() -> Vec<u8> {
    let mut importer = FlacImporter::new();
    importer.push(TONE_A).unwrap();
    let plan = importer.finish().unwrap().storage;
    let audio = plan.source_audio();
    [
        plan.preamble(),
        &TONE_A[audio.start as usize..audio.end as usize],
    ]
    .concat()
}

#[test]
fn submit_decodes_digests_then_uploads_the_stored_flac_once_per_request_file() {
    let h = handoff();
    let opened = || h.download.opened.borrow().len();
    let sha = hex(&Sha256::digest(TONE_A));
    let size = Some(TONE_A.len() as u64);
    let file = pulled("r-1", "f-1", size, Some(&sha.to_ascii_uppercase()));
    let (ticket, _) = block_on(h.submit(&file)).unwrap();
    // Verify, decode and digest, then the upload pass.
    assert_eq!((ticket.as_str(), opened()), (ticket_for(&file).as_str(), 4));
    let urls: Vec<_> = (h.download.opened.borrow().iter())
        .map(|r| r.url.clone())
        .collect();
    assert_eq!(urls[0], "https://src.example/f/1");
    assert!(urls[1..].iter().all(|u| u == "https://src.example/f/2"));
    assert_eq!(
        h.regrant.asked.borrow().len(),
        3,
        "each later pass outlives the first grant"
    );
    let stored = tone_a_stored();
    let heard = VerifiedFile {
        bytes: TONE_A.len() as u64,
        sha256: sha.clone(),
    };
    let accepted = h.sink.accepted.borrow().clone();
    assert_eq!(
        accepted,
        [(
            ticket.clone(),
            heard,
            Sha256::digest(&stored).into(),
            Some(stored.clone())
        )]
    );
    assert!(stored.starts_with(b"fLaC"));
    assert_eq!(block_on(h.submit(&file)), Ok((ticket.clone(), None)));
    assert_eq!(opened(), 4, "a known ticket pulls nothing");
    assert_eq!(block_on(h.poll(&ticket)), Ok(IngestStatus::Pending));
    assert_eq!(code(block_on(h.poll("rf-x"))), ("unknown_ticket", false));

    h.sink.stored.set(true);
    let mut sibling = pulled("r-2", "f-1", size, Some(&sha));
    sibling.file.checked = true;
    let (adopted, _) = block_on(h.submit(&sibling)).unwrap();
    assert_eq!(
        (adopted == ticket_for(&sibling), opened()),
        (true, 6),
        "heard bytes whose audio is stored are decoded and digested, never uploaded"
    );
    h.sink.playing.replace(Some("rf-serving".into()));
    let other_master = pulled("r-3", "f-9", size, None);
    assert_eq!(
        block_on(h.submit(&other_master)),
        Ok(("rf-serving".into(), None))
    );
    assert_eq!(
        opened(),
        6,
        "a track that already plays is never downloaded"
    );
}

#[test]
fn submit_refuses_bad_sizes_digests_and_any_later_pass_that_is_not_the_heard_file() {
    let h = handoff();
    let opened = || h.download.opened.borrow().len();
    for (bytes, want) in [(None, "file_size_unknown"), (Some(0), "file_size_refused")] {
        let r = block_on(h.submit(&pulled("r-9", "f-9", bytes, None)));
        assert_eq!((code(r), opened()), ((want, false), 0));
    }
    let r = block_on(h.submit(&pulled("r-9", "f-9", Some(MAX_FILE_BYTES + 1), None)));
    assert_eq!(
        (code(r), opened()),
        (("file_size_refused", false), 0),
        "before any GET"
    );
    let size = Some(TONE_A.len() as u64);
    let wrong = "00".repeat(32);
    let r = block_on(h.submit(&pulled("r-9", "f-9", size, Some(&wrong))));
    assert_eq!((code(r), opened()), (("file_digest_mismatch", false), 1));

    // One flipped bit in the last audio frame, tone B, or a short or long file.
    let mut flipped = TONE_A.to_vec();
    *flipped.last_mut().unwrap() ^= 1;
    let substitutes = [
        flipped,
        TONE_B.to_vec(),
        TONE_A[..1000].to_vec(),
        [TONE_A, b"x"].concat(),
    ];
    for pass in 1..=3 {
        for substitute in &substitutes {
            let mut bodies = vec![TONE_A.to_vec(); pass];
            bodies.push(substitute.clone());
            *h.download.bodies.borrow_mut() = bodies;
            let r = block_on(h.submit(&pulled("r-9", "f-9", size, None)));
            let want = match pass {
                3 => ("body_differs", true),
                _ => ("fulfilment_download_changed", true),
            };
            assert_eq!(code(r), want, "pass {pass}");
        }
    }
    h.download.bodies.borrow_mut().clear();
    assert!(h.sink.accepted.borrow().is_empty());

    // A placement proof for other audio at this position publishes nothing.
    let mut importer = FlacImporter::new();
    importer.push(TONE_B).unwrap();
    let tone_b = decoded(&importer.finish().unwrap().audio);
    let release = RELEASE;
    let slot = Slot {
        at: (1, 1),
        recording: "00000000-0000-4000-8000-0000000000b1".into(),
        title: "Tone".into(),
        printed: None,
        length_ms: None,
        approved: Some(tone_b),
    };
    let delivered = Delivered {
        audio: Some(tone_b),
        ..Delivered::default()
    };
    let Placement::Place(proof) = place(release, &[slot], &[], (1, 1), &delivered) else {
        panic!("tone B is the audio approved here");
    };
    let mut placed = pulled("r-8", "f-8", size, None);
    placed.file.proof = Some(proof);
    let r = block_on(h.submit(&placed));
    assert_eq!(code(r), ("fulfilment_proof_changed", false));
    assert!(h.sink.accepted.borrow().is_empty());

    h.regrant.stale.set(true);
    let r = block_on(h.submit(&pulled("r-9", "f-9", size, None)));
    assert_eq!(
        code(r),
        ("link_expired", true),
        "a stale regrant opens nothing"
    );
}

/// Tone A with `comments` as its only comment block, or with none; its audio
/// frames unchanged.
fn retagged(comments: Option<(&[&str], u32)>) -> Vec<u8> {
    let (mut blocks, mut at) = (Vec::new(), 4);
    let frames = loop {
        let (head, len) = (TONE_A[at], &TONE_A[at + 1..at + 4]);
        let len = u32::from_be_bytes([0, len[0], len[1], len[2]]) as usize;
        if head & 127 != 4 {
            blocks.push((head & 127, TONE_A[at + 4..at + 4 + len].to_vec()));
        }
        at += 4 + len;
        if head & 128 != 0 {
            break &TONE_A[at..];
        }
    };
    if let Some((entries, count)) = comments {
        let mut body = [&6u32.to_le_bytes()[..], b"vendor", &count.to_le_bytes()].concat();
        for entry in entries {
            body.extend_from_slice(&(entry.len() as u32).to_le_bytes());
            body.extend_from_slice(entry.as_bytes());
        }
        blocks.push((4, body));
    }
    let mut out = b"fLaC".to_vec();
    for (i, (kind, body)) in blocks.iter().enumerate() {
        let last = if i + 1 == blocks.len() { 128 } else { 0 };
        out.push(kind | last);
        out.extend_from_slice(&(body.len() as u32).to_be_bytes()[1..]);
        out.extend_from_slice(body);
    }
    [&out[..], frames].concat()
}

#[test]
fn a_heard_file_shows_every_comment_in_order_and_nothing_when_they_do_not_read_whole() {
    let h = handoff();
    let shown = |bytes: Vec<u8>| {
        let size = Some(bytes.len() as u64);
        *h.download.bodies.borrow_mut() = vec![bytes];
        match block_on(h.check_heard(&pulled("r-7", "f-7", size, None))) {
            Ok(Checked::Heard(_, shown)) => shown,
            other => panic!("{other:?}"),
        }
    };
    let entries = ["DISCNUMBER=2", "TITLE=Tone", "DISCNUMBER=1", "discnumber=2"];
    let tagged = shown(retagged(Some((&entries, 4))));
    let pairs: Vec<_> = (entries.iter())
        .map(|e| e.split_once('=').unwrap())
        .map(|(n, v)| (n.to_owned(), v.to_owned()))
        .collect();
    assert_eq!(
        tagged.tags, pairs,
        "file order, names as written, repeats kept"
    );
    assert_eq!(tagged.audio, Some(decoded_flac(TONE_A)));
    let untagged = shown(retagged(None));
    assert_eq!((untagged.tags.len(), untagged.audio), (0, tagged.audio));
    // A count one short leaves a comment inside the block unread, and one long
    // reads past it: neither file shows anything, so neither can place.
    for count in [3, 5] {
        assert_eq!(
            shown(retagged(Some((&entries, count)))),
            Delivered::default()
        );
    }
}
