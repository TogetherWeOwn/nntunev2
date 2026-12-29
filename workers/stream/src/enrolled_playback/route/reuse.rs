use std::{cell::RefCell, collections::VecDeque, io, rc::Rc, time::SystemTime};

use nntune_core::{
    digest_readback::{ReadbackBody, ReadbackPin},
    media::{chunk_offset, CIPHER_CHUNK_SIZE, HEADER_SIZE},
    s3_locator::S3Binding,
};

use super::{CatalogueMedia, PrivateSource};
use crate::{
    enrolled_playback::{S3Get, S3GetReply},
    grant::Grant,
    range::{content_range_value, ByteRange},
    s3_range_response::{validate_s3_range_metadata, S3RangeResponse},
};

struct Stored {
    key: String,
    version: String,
    start: u64,
    bytes: Vec<u8>,
}

impl Stored {
    fn is(&self, key: &str, version: &str, start: u64) -> bool {
        self.key == key && self.version == version && self.start == start
    }

    fn end(&self) -> u64 {
        self.start + self.bytes.len() as u64
    }
}

/// The storage bytes a play's next piece starts with: the sealed chunk the last
/// piece ended in and its digest page. The reader authenticates them on every use.
#[derive(Clone, Default)]
pub struct Tail {
    chunk: Option<Rc<Stored>>,
    page: Option<Rc<Stored>>,
}

#[derive(Default)]
pub struct Tails(VecDeque<(String, Tail)>);

impl Tails {
    pub const MAX: usize = 64;

    pub fn get(&self, play_id: &str) -> Tail {
        let held = self.0.iter().find(|(id, _)| id == play_id);
        held.map(|(_, tail)| tail.clone()).unwrap_or_default()
    }

    pub fn put(&mut self, play_id: String, tail: Tail) {
        self.0.retain(|(id, _)| *id != play_id);
        self.0.push_back((play_id, tail));
        if self.0.len() > Self::MAX {
            self.0.pop_front();
        }
    }
}

pub struct Reusing<'a, S> {
    source: &'a S,
    held: Tail,
    page: RefCell<Option<Rc<Stored>>>,
    chunk: Rc<RefCell<Option<Stored>>>,
}

impl<'a, S> Reusing<'a, S> {
    pub fn new(source: &'a S, held: Tail) -> Self {
        Self {
            source,
            held,
            page: RefCell::default(),
            chunk: Rc::default(),
        }
    }

    /// Keep the result only after the whole piece was served: until then its
    /// bytes may be damaged, and every retry would fail on them.
    pub fn into_tail(self) -> Tail {
        Tail {
            chunk: self.chunk.take().map(Rc::new),
            page: self.page.take(),
        }
    }
}

impl<S: PrivateSource> PrivateSource for Reusing<'_, S> {
    type Body = ReusedBody<S::Body>;

    async fn resolve(&self, grant: &Grant) -> Option<CatalogueMedia<'_>> {
        self.source.resolve(grant).await
    }

    async fn lease_live(&self, grant: &Grant) -> bool {
        self.source.lease_live(grant).await
    }

    async fn lease_state(&self, grant: &Grant) -> Option<bool> {
        self.source.lease_state(grant).await
    }

    fn pipelined(&self) -> bool {
        self.source.pipelined()
    }

    async fn media(&self, get: S3Get<'_>) -> io::Result<S3GetReply<Self::Body>> {
        let refused = || io::Error::other("storage read refused");
        let (range, sealed_len, locator) = (get.range.clone(), get.sealed_len, get.locator);
        let version = locator.binding().storage_pin().ok_or_else(refused)?;
        let held = self.held.chunk.clone().filter(|chunk| {
            chunk.is(locator.key(), version, range.start) && chunk.end() <= range.end
        });
        let missing = held.as_ref().map_or(range.start, |chunk| chunk.end())..range.end;
        let rest = if missing.is_empty() {
            None
        } else {
            let reply = self
                .source
                .media(S3Get {
                    range: missing.clone(),
                    ..get
                })
                .await?;
            let binding = reply
                .version
                .map(|pin| S3Binding::from_pin(locator.bucket(), pin));
            let response = S3RangeResponse {
                status: reply.status,
                content_range: reply.content_range.as_deref(),
                content_length: reply.content_length,
                binding: binding.as_ref(),
            };
            if reply.has_content_encoding
                || validate_s3_range_metadata(sealed_len, missing, locator.binding(), response)
                    .is_err()
            {
                return Err(refused());
            }
            Some(reply.body)
        };
        let last = (range.end - 1).saturating_sub(HEADER_SIZE) / CIPHER_CHUNK_SIZE;
        *self.chunk.borrow_mut() = Some(Stored {
            key: locator.key().into(),
            version: version.into(),
            start: match last {
                0 => 0,
                _ => chunk_offset(last).ok_or_else(refused)?,
            },
            bytes: Vec::new(),
        });
        let whole = ByteRange {
            start: range.start,
            end: range.end - 1,
        };
        Ok(S3GetReply {
            status: 206,
            version: Some(version.into()),
            content_range: Some(content_range_value(whole, sealed_len)),
            content_length: Some(whole.len()),
            has_content_encoding: false,
            body: ReusedBody {
                held,
                rest,
                at: range.start,
                tail: self.chunk.clone(),
            },
        })
    }

    async fn page(
        &self,
        bucket: &str,
        pin: ReadbackPin<'_>,
        length: u32,
        until: SystemTime,
    ) -> io::Result<(String, Vec<u8>)> {
        let held = self
            .held
            .page
            .clone()
            .filter(|page| page.is(pin.object_key, pin.version.unwrap_or_default(), 0));
        let page = match held {
            Some(page) => page,
            None => {
                let (version, bytes) = self.source.page(bucket, pin, length, until).await?;
                Rc::new(Stored {
                    key: pin.object_key.into(),
                    version,
                    start: 0,
                    bytes,
                })
            }
        };
        *self.page.borrow_mut() = Some(page.clone());
        Ok((page.version.clone(), page.bytes.clone()))
    }
}

pub struct ReusedBody<B> {
    held: Option<Rc<Stored>>,
    rest: Option<B>,
    at: u64,
    tail: Rc<RefCell<Option<Stored>>>,
}

impl<B: ReadbackBody> ReadbackBody for ReusedBody<B> {
    async fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
        let held = self.held.as_ref().filter(|chunk| self.at < chunk.end());
        let count = match (held, self.rest.as_mut()) {
            (Some(chunk), _) => {
                let mut left = &chunk.bytes[(self.at - chunk.start) as usize..];
                io::Read::read(&mut left, dst)?
            }
            (None, Some(rest)) => rest.read(dst).await?,
            (None, None) => 0,
        };
        if let Some(tail) = self.tail.borrow_mut().as_mut() {
            let skip = tail.start.saturating_sub(self.at).min(count as u64) as usize;
            tail.bytes.extend_from_slice(&dst[skip..count]);
        }
        self.at += count as u64;
        Ok(count)
    }
}

#[cfg(test)]
mod tests {
    use std::{
        cell::Cell,
        ops::Range,
        task::{Context, Poll},
        time::{Duration, UNIX_EPOCH},
    };

    use nntune_core::{
        digest_enrollment::{DigestEnrollment, OriginManifest, PlaybackManifest},
        digest_read_snapshot::DigestReadSnapshot,
        media_envelope::{wrap_scheme2, EnvelopeContext},
        original_source::SourceError,
        s3_locator::{S3Locator, S3MediaMetadata},
    };

    use super::*;
    use crate::{
        api_error::ApiError,
        enrolled_playback::{route::serve_verified, EnrolledMedia},
        original_play::OriginalWriter,
        play_route::PlayRouteRequest,
    };

    const ROOT: [u8; 32] = [7; 32];
    const LEN: usize = 5 * 65_536 + 1_000;

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Fault {
        Unavailable,
        CutShort,
        FirstByteWrong,
        LastByteWrong,
        WrongStatus,
        WrongRange,
        WrongVersion,
    }

    struct Storage {
        plain: Vec<u8>,
        sealed: Vec<u8>,
        page: Vec<u8>,
        context: EnvelopeContext,
        record: [u8; 230],
        manifest: OriginManifest,
        media: S3MediaMetadata,
        page_versions: [String; 1],
        fault: Cell<Option<Fault>>,
        lease: Cell<bool>,
        media_reads: RefCell<Vec<Range<u64>>>,
        page_reads: Cell<usize>,
    }

    struct CollectingWriter(Rc<RefCell<Vec<u8>>>);

    impl OriginalWriter for CollectingWriter {
        fn poll_cancel(&mut self, _: &mut Context<'_>) -> Poll<SourceError> {
            Poll::Pending
        }

        fn poll_write(
            &mut self,
            _: &mut Context<'_>,
            bytes: &[u8],
        ) -> Poll<Result<usize, SourceError>> {
            self.0.borrow_mut().extend_from_slice(bytes);
            Poll::Ready(Ok(bytes.len()))
        }

        fn poll_close(&mut self, _: &mut Context<'_>) -> Poll<Result<(), SourceError>> {
            Poll::Ready(Ok(()))
        }

        fn abort(&mut self) {}
    }

    struct Bytes(io::Cursor<Vec<u8>>);

    impl ReadbackBody for Bytes {
        async fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
            io::Read::read(&mut self.0, dst)
        }
    }

    fn id(n: u8) -> [u8; 16] {
        [0, 0, 0, 0, 0, 0, 0x40, 0, 0x80, 0, 0, 0, 0, 0, 0, n]
    }

    fn now() -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(10)
    }

    impl Storage {
        fn new() -> Self {
            Self::with_versions("media-v1", "page-v1")
        }

        fn with_versions(media_version: &str, page_version: &str) -> Self {
            let plain: Vec<u8> = (0..LEN).map(|i| (i * 31 % 251) as u8).collect();
            let owned = [id(1), id(2), id(3), id(4), id(5)];
            let mut seal = DigestEnrollment::new(LEN as u64, owned, id(6)).unwrap();
            let context = EnvelopeContext {
                identities: [id(7), id(1), id(2), id(3), id(4), id(5)],
                plaintext_len: LEN as u64,
                header: seal.header().to_bytes(),
            };
            let record = wrap_scheme2(&ROOT, &context, seal.key().expose_secret()).unwrap();
            let (mut sealed, mut page) = (context.header.to_vec(), None);
            for chunk in plain.chunks(65_536) {
                let part = seal.seal_chunk(chunk).unwrap();
                sealed.extend_from_slice(&part.bytes);
                page = part.page;
            }
            let key = |n| format!("{:032x}", u128::from_be_bytes(id(n)));
            let locator = S3Locator::new(
                "fixture-media".into(),
                format!("media/{}/{}", key(3), key(4)),
                S3Binding::VersionId(media_version.into()),
            )
            .unwrap();
            Self {
                plain,
                sealed,
                page: page.unwrap(),
                media: S3MediaMetadata::from_trusted_context(locator, &context).unwrap(),
                context,
                record,
                manifest: seal.finish().unwrap(),
                page_versions: [page_version.into()],
                fault: Cell::new(None),
                lease: Cell::new(true),
                media_reads: RefCell::default(),
                page_reads: Cell::new(0),
            }
        }

        async fn piece(&self, held: &Tail, range: Range<usize>) -> Result<(Vec<u8>, Tail), u16> {
            let request = PlayRouteRequest {
                track_id: "track".into(),
                token: None,
                range: None,
                trace_id: None,
            };
            let grant = Grant {
                user_id: "member".into(),
                track_id: "track".into(),
                play_id: Some("play".into()),
                lease_epoch: Some(42),
                exp_unix: 20,
            };
            let digest = self.manifest.plaintext_sha256();
            let digest = digest.iter().map(|byte| format!("{byte:02x}")).collect();
            let reusing = Reusing::new(self, held.clone());
            let out = Rc::new(RefCell::new(Vec::new()));
            serve_verified(
                &request,
                (grant, digest),
                Some(&reusing),
                now,
                async |_, _| Ok(Some(format!("bytes={}-{}", range.start, range.end - 1))),
                |_| Ok(Some(CollectingWriter(out.clone()))),
                |_| {},
            )
            .await
            .map_err(|error: ApiError| error.status)?;
            Ok((out.take(), reusing.into_tail()))
        }
    }

    impl PrivateSource for Storage {
        type Body = Bytes;

        async fn resolve(&self, _: &Grant) -> Option<CatalogueMedia<'_>> {
            Some(CatalogueMedia {
                reference: id(9),
                pins: DigestReadSnapshot {
                    environment_id: id(1),
                    library_id: id(2),
                    reference_id: id(9),
                    object_id: id(3),
                    generation_id: id(4),
                    provider_configuration: id(5),
                    root_version_id: id(7),
                    plaintext_len: LEN as u64,
                    plaintext_sha256: *self.manifest.plaintext_sha256(),
                    map_id: id(6),
                    media_version: self.media.locator().binding().storage_pin().unwrap(),
                    page_versions: &self.page_versions,
                    usable_until: now() + Duration::from_secs(5),
                },
                media: EnrolledMedia {
                    media: &self.media,
                    manifest: PlaybackManifest::Sealed(&self.manifest),
                    context: &self.context,
                    root: &ROOT,
                    expected_record: &self.record,
                    retained_record: &self.record,
                },
            })
        }

        async fn lease_live(&self, _: &Grant) -> bool {
            self.lease.get()
        }

        async fn media(&self, get: S3Get<'_>) -> io::Result<S3GetReply<Bytes>> {
            let fault = self.fault.take();
            self.media_reads.borrow_mut().push(get.range.clone());
            let (start, end) = (get.range.start, get.range.end);
            let mut bytes = self.sealed[start as usize..end as usize].to_vec();
            match fault {
                Some(Fault::Unavailable) => return Err(io::Error::other("down")),
                Some(Fault::CutShort) => bytes.truncate(bytes.len() / 2),
                Some(Fault::FirstByteWrong) => bytes[0] ^= 1,
                Some(Fault::LastByteWrong) => *bytes.last_mut().unwrap() ^= 1,
                _ => {}
            }
            let pin = get.locator.binding().storage_pin().unwrap();
            let shift = u64::from(fault == Some(Fault::WrongRange));
            Ok(S3GetReply {
                status: if fault == Some(Fault::WrongStatus) {
                    200
                } else {
                    206
                },
                version: Some(match fault {
                    Some(Fault::WrongVersion) => "other".into(),
                    _ => pin.into(),
                }),
                content_range: Some(format!(
                    "bytes {}-{}/{}",
                    start + shift,
                    end - 1 + shift,
                    self.sealed.len()
                )),
                content_length: Some(end - start),
                has_content_encoding: false,
                body: Bytes(io::Cursor::new(bytes)),
            })
        }

        async fn page(
            &self,
            _: &str,
            pin: ReadbackPin<'_>,
            _: u32,
            _: SystemTime,
        ) -> io::Result<(String, Vec<u8>)> {
            self.page_reads.set(self.page_reads.get() + 1);
            Ok((pin.version.unwrap().into(), self.page.clone()))
        }
    }

    fn pieces(size: usize) -> impl Iterator<Item = Range<usize>> {
        (0..LEN)
            .step_by(size)
            .map(move |start| start..(start + size).min(LEN))
    }

    #[tokio::test]
    async fn a_whole_play_reads_every_sealed_byte_and_the_page_once() {
        for size in [20_000, 65_536, 100_000, 3 * 65_536, 300_000] {
            let storage = Storage::new();
            let (mut heard, mut tail) = (Vec::new(), Tail::default());
            for range in pieces(size) {
                let (bytes, next) = storage.piece(&tail, range).await.unwrap();
                heard.extend(bytes);
                tail = next;
            }
            assert!(heard == storage.plain, "{size}");
            let reads = storage.media_reads.borrow();
            let covered = reads
                .iter()
                .try_fold(0, |at, read| (read.start == at).then_some(read.end));
            assert_eq!(
                covered,
                Some(storage.sealed.len() as u64),
                "{size}: {reads:?}"
            );
            assert_eq!(storage.page_reads.get(), 1, "{size}");
        }
    }

    #[tokio::test]
    async fn a_failed_piece_repeats_only_its_own_reads_and_its_retry_is_exact() {
        use Fault::*;
        let faults = [
            Unavailable,
            CutShort,
            FirstByteWrong,
            LastByteWrong,
            WrongStatus,
            WrongRange,
            WrongVersion,
        ];
        for fault in faults {
            let storage = Storage::new();
            let (_, tail) = storage.piece(&Tail::default(), 0..100_000).await.unwrap();
            storage.fault.set(Some(fault));
            let failed = storage.piece(&tail, 100_000..200_000).await;
            assert_eq!(failed.err(), Some(502), "{fault:?}");
            let (bytes, tail) = storage.piece(&tail, 100_000..200_000).await.unwrap();
            assert!(bytes == storage.plain[100_000..200_000], "{fault:?}");
            let (bytes, _) = storage.piece(&tail, 200_000..LEN).await.unwrap();
            assert!(bytes == storage.plain[200_000..], "{fault:?}");
            let chunk = |n: u64| 48 + n * 65_552;
            assert_eq!(
                *storage.media_reads.borrow(),
                [
                    0..chunk(2),
                    chunk(2)..chunk(4),
                    chunk(2)..chunk(4),
                    chunk(4)..storage.sealed.len() as u64
                ],
                "{fault:?}"
            );
            assert_eq!(storage.page_reads.get(), 1, "{fault:?}");
        }
    }

    #[tokio::test]
    async fn a_tail_from_another_version_or_place_is_not_used() {
        let first = Storage::new();
        let (_, tail) = first.piece(&Tail::default(), 0..100_000).await.unwrap();
        let replaced = Storage::with_versions("media-v2", "page-v2");
        for (storage, range) in [(&replaced, 100_000..200_000), (&first, 200_000..300_000)] {
            storage.media_reads.borrow_mut().clear();
            let (bytes, _) = storage.piece(&tail, range.clone()).await.unwrap();
            assert!(bytes == storage.plain[range.clone()], "{range:?}");
            let start = 48 + (range.start as u64 / 65_536) * 65_552;
            assert_eq!(storage.media_reads.borrow()[0].start, start, "{range:?}");
        }
        assert_eq!(replaced.page_reads.get(), 1);
    }

    #[tokio::test]
    async fn a_play_without_a_lease_gets_nothing_from_memory() {
        let storage = Storage::new();
        let (_, tail) = storage.piece(&Tail::default(), 0..20_000).await.unwrap();
        storage.lease.set(false);
        let refused = storage.piece(&tail, 20_000..40_000).await;
        assert_eq!(refused.err(), Some(404));
    }

    #[test]
    fn the_plays_served_last_keep_their_tails() {
        let tail = |start| Tail {
            chunk: Some(Rc::new(Stored {
                key: String::new(),
                version: String::new(),
                start,
                bytes: Vec::new(),
            })),
            page: None,
        };
        let start = |tails: &Tails, play: &str| tails.get(play).chunk.map(|chunk| chunk.start);
        let mut tails = Tails::default();
        for n in 0..Tails::MAX {
            tails.put(n.to_string(), tail(1_000));
            tails.put(n.to_string(), tail(n as u64));
            assert_eq!(start(&tails, &n.to_string()), Some(n as u64));
        }
        tails.put("0".into(), tail(500));
        assert_eq!(start(&tails, "1"), Some(1));
        tails.put("newest".into(), tail(501));
        assert_eq!(start(&tails, "1"), None);
        assert_eq!(start(&tails, "0"), Some(500));
        assert_eq!(start(&tails, "newest"), Some(501));
    }
}
