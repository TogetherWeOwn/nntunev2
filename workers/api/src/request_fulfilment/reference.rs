//! [`PLAN`] pins independently sourced originals by position, size and digest.
//! The API login records missing references before the fulfilment tick.
//! The writer cannot approve its own deliveries or read the reference imports.
//! Publication requires the delivery to match the original sample for sample.

use futures_util::Stream;
use nntune_music_source::{
    transport::{HttpRequest, Method},
    MbTracklist,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::import_store::{self, Fingerprint, Position, Scope};
use super::placement::{codes, place, Doubt, Placement};
use super::pull::{check_size, held_to, refuse, retry};
use super::runtime_ingest::clock;
use super::stored_import::{self, delivered, Imported};
use super::worker::slots;
use super::{Download, HandoffError, Mirror, Target, TargetKind, VerifiedFile};
use crate::ingest_session_caller::{fresh_uuid, UploadError};
use crate::postgres::{PgConnect, PgQuery};
use crate::storage_digest_read::uuid_text;

pub(crate) const PLAN: &str = "REQUEST_FULFILMENT_REFERENCES";
/// A login lacks a privilege new imports need, or what it names is not there
/// yet: new imports stay off, and nothing is refused.
pub(crate) const NOT_READY: &str = "fulfilment_imports_not_ready";
/// A publication is in flight or a catalogue change under way: the next tick tries again.
const CLAIMED: &str = "fulfilment_reference_claimed";
/// No master starts downloading this long after the intake began.
const INTAKE_SECS: u64 = 60;

/// One original, as maintainers pinned it.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Master {
    release: String,
    disc: u32,
    track: u32,
    /// The recording they established at that position.
    recording: String,
    bytes: u64,
    sha256: String,
    url: String,
    licence: Licence,
    /// How it was generated, or where its CC0 dedication is.
    source: String,
    /// The reference a catalogue change made obsolete at this position, which
    /// this master replaces once it is confirmed.
    #[serde(default)]
    withdraws: Option<Pinned>,
}

/// A recorded reference, as maintainers pinned it.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Pinned {
    recording: String,
    sha256: String,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
enum Licence {
    #[serde(rename = "CC0-1.0")]
    Cc0,
    #[serde(rename = "generated")]
    Generated,
}

/// What recording one reference was.
pub(crate) enum Recorded {
    /// It is now the reference at its position.
    New,
    /// The same exact audio already was.
    Already,
}

/// The placement gate, as a withdrawal consults and holds it.
pub(crate) trait PlacementGate {
    /// Whether no publication is in flight and no catalogue change is under
    /// way. False when that cannot be confirmed.
    async fn idle(&self) -> bool;
    /// Closes the gate to both for the reference `import` that `tx` is about
    /// to write, until [`PlacementGate::settle`] proves that write ended.
    /// False when either is in flight or the hold is unconfirmed.
    async fn hold(&self, tx: &impl PgQuery, import: &str) -> bool;
    /// Reopens the gate a hold closed once its write has provably committed
    /// or aborted, whichever attempt took it.
    async fn settle(&self, app: &mut impl PgConnect);
}

fn uuid(value: &str) -> bool {
    crate::meter_sink::is_uuid_shaped(value) && !value.bytes().any(|b| b.is_ascii_uppercase())
}

fn https(value: &str) -> bool {
    let plain = value.len() <= 2048 && value.bytes().all(|b| b.is_ascii_graphic());
    plain
        && url::Url::parse(value).is_ok_and(|u| {
            u.scheme() == "https"
                && matches!(u.host(), Some(url::Host::Domain(_)))
                && u.username().is_empty()
                && u.password().is_none()
                && u.fragment().is_none()
        })
}

fn sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// The plan, or `None` when any master is malformed or two name one position.
pub(crate) fn plan(raw: &str) -> Option<Vec<Master>> {
    let masters: Vec<Master> = serde_json::from_str(raw).ok()?;
    let valid = |m: &Master| {
        uuid(&m.release)
            && uuid(&m.recording)
            && (1..=999).contains(&m.disc)
            && (1..=999).contains(&m.track)
            && check_size(m.bytes).is_ok()
            && sha256_hex(&m.sha256)
            && https(&m.url)
            && (1..=256).contains(&m.source.len())
            && !m.source.chars().any(char::is_control)
            && m.withdraws.as_ref().is_none_or(|w| {
                uuid(&w.recording) && w.recording != m.recording && sha256_hex(&w.sha256)
            })
    };
    let at = |m: &Master| (m.release.clone(), m.disc, m.track);
    let unique =
        (masters.iter().enumerate()).all(|(i, m)| masters[..i].iter().all(|o| at(o) != at(m)));
    (masters.iter().all(valid) && unique).then_some(masters)
}

/// Records each master not yet the reference at its position, in plan order,
/// on the API login `app`, and says what became of each. A master already
/// recorded, or a position another reference holds, needs no download.
/// Nothing is fetched until `app` may look up and record originals.
pub(crate) async fn intake<M: Mirror, D: Download>(
    app: &mut impl PgConnect,
    mirror: &M,
    scope: Scope<'_>,
    masters: &[Master],
    download: &D,
    fingerprint: impl Fn(&Imported) -> Option<Fingerprint>,
    gate: &impl PlacementGate,
) -> Result<Vec<Result<Recorded, HandoffError>>, HandoffError> {
    match import_store::intake_ready(&*app).await {
        Ok(true) => {}
        Ok(false) => return Err(retry(NOT_READY)),
        Err(_) => return Err(retry("fulfilment_reference_unconfirmed")),
    }
    let until = clock() + INTAKE_SECS;
    let mut outcomes = Vec::with_capacity(masters.len());
    for master in masters {
        let pin = VerifiedFile {
            bytes: master.bytes,
            sha256: master.sha256.clone(),
        };
        let at = (master.release.as_str(), master.disc, master.track);
        let withdrawn =
            match import_store::reference_at(&*app, scope, at, &master.recording, &pin).await {
                Err(_) => Err(retry("fulfilment_reference_unconfirmed")),
                Ok(Some(true)) => {
                    outcomes.push(current(mirror, master).await.map(|_| Recorded::Already));
                    continue;
                }
                Ok(Some(false)) => withdrawable(&*app, scope, master, gate).await,
                Ok(None) => Ok(Vec::new()),
            };
        let outcome = match withdrawn {
            Err(e) => Err(e),
            Ok(_) if clock() >= until => Err(retry("fulfilment_reference_deferred")),
            Ok(withdrawn) => {
                let open = async || {
                    let request = HttpRequest {
                        method: Method::Get,
                        url: master.url.clone(),
                        headers: Vec::new(),
                        body: None,
                    };
                    Ok(held_to(download.open(request).await?, &pin))
                };
                record_reference(
                    app,
                    mirror,
                    scope,
                    master,
                    &withdrawn,
                    gate,
                    open,
                    &fingerprint,
                )
                .await
            }
        };
        outcomes.push(outcome);
    }
    Ok(outcomes)
}

/// The references a master withdraws from its occupied position: every one
/// there, each exactly as its `withdraws` names it, while no publication is
/// in flight. Anything else there keeps the position occupied.
async fn withdrawable(
    app: &impl PgQuery,
    scope: Scope<'_>,
    master: &Master,
    gate: &impl PlacementGate,
) -> Result<Vec<String>, HandoffError> {
    let occupied = || refuse("fulfilment_reference_occupied");
    let named = master.withdraws.as_ref().ok_or_else(occupied)?;
    let at = (master.release.as_str(), master.disc, master.track);
    let held = import_store::references_at(app, scope, at).await;
    let held = held.map_err(|_| retry("fulfilment_reference_unconfirmed"))?;
    let obsolete = |(_, recording, sha256): &(String, Option<String>, String)| {
        recording.as_deref() == Some(named.recording.as_str()) && *sha256 == named.sha256
    };
    if held.is_empty() || !held.iter().all(obsolete) {
        return Err(occupied());
    }
    if !gate.idle().await {
        return Err(retry(CLAIMED));
    }
    Ok(ids(&held))
}

/// The import ids of references, in order.
fn ids(held: &[(String, Option<String>, String)]) -> Vec<String> {
    let mut ids: Vec<String> = held.iter().map(|(id, ..)| id.clone()).collect();
    ids.sort_unstable();
    ids
}

/// The pin identifies a file. Only the current release listing can confirm
/// that the recording still occupies this position.
async fn current(mirror: &impl Mirror, master: &Master) -> Result<MbTracklist, HandoffError> {
    let target = Target {
        kind: TargetKind::Release,
        mbid: master.release.clone(),
    };
    let listed = mirror
        .tracklist(&target)
        .await
        .map_err(|_| retry("fulfilment_reference_unconfirmed"))?
        .ok_or(refuse("fulfilment_reference_unlisted"))?;
    let mut here = listed
        .tracks
        .iter()
        .filter(|t| (t.medium_no, t.track_no) == (master.disc, master.track));
    let track = here.next().ok_or(refuse("fulfilment_reference_unlisted"))?;
    if !listed.release_mbid.eq_ignore_ascii_case(&master.release)
        || !track.recording_mbid.eq_ignore_ascii_case(&master.recording)
        || here.next().is_some()
    {
        return Err(refuse("fulfilment_reference_edition_conflict"));
    }
    Ok(listed)
}

/// Check the pinned bytes, complete decode, comments and edition claims.
/// A position accepts only one reference, and its samples cannot already
/// serve as another recording's reference. The reference names the ones it
/// withdraws, so they stop counting only once it is recorded.
#[allow(
    clippy::too_many_arguments,
    reason = "The reference adapter takes each operation input explicitly"
)]
async fn record_reference<M, B, O>(
    app: &mut impl PgConnect,
    mirror: &M,
    scope: Scope<'_>,
    master: &Master,
    withdrawn: &[String],
    gate: &impl PlacementGate,
    open: O,
    fingerprint: impl Fn(&Imported) -> Option<Fingerprint>,
) -> Result<Recorded, HandoffError>
where
    M: Mirror,
    B: Stream<Item = Result<Vec<u8>, ()>>,
    O: AsyncFn() -> Result<B, HandoffError>,
{
    let unavailable = || retry("fulfilment_reference_unconfirmed");
    let release = &master.release;
    let listed = current(mirror, master).await?;
    let approved = import_store::references(&*app, scope, release).await;
    let slots = slots(&listed, &approved.map_err(|_| unavailable())?);
    let at = (master.disc, master.track);
    let slot =
        (slots.iter().find(|s| s.at == at)).ok_or(refuse("fulfilment_reference_unlisted"))?;
    let pin = VerifiedFile {
        bytes: master.bytes,
        sha256: master.sha256.clone(),
    };
    let import = stored_import::import(open().await?, &pin).await?;
    let delivered = delivered(&import);
    let codes = codes(release, &slots, at, &delivered);
    let misnamed = match codes.is_empty() {
        true => Vec::new(),
        false => mirror.misnamed(&codes).await.map_err(|_| unavailable())?,
    };
    match place(release, &slots, &misnamed, at, &delivered) {
        Placement::Place(_) => return current(mirror, master).await.map(|_| Recorded::Already),
        Placement::Review(Doubt::NothingApproved) => {}
        _ => return Err(refuse("fulfilment_reference_refused")),
    }
    let stored = stored_import::stored_digest(open().await?, &import.storage).await?;
    let imported = Imported {
        received: pin,
        import,
        stored,
        proof: None,
    };
    let fingerprint = fingerprint(&imported).ok_or(refuse("fulfilment_fingerprint_unavailable"))?;
    let position = Position {
        release,
        medium: i32::try_from(at.0).map_err(|_| refuse("fulfilment_reference_unlisted"))?,
        track: i32::try_from(at.1).map_err(|_| refuse("fulfilment_reference_unlisted"))?,
        recording: &slot.recording,
        title: &slot.title,
    };
    let id = fresh_uuid().map(uuid_text).map_err(|_| unavailable())?;
    let mut provenance = json!({ "licence": master.licence, "source": master.source });
    if !withdrawn.is_empty() {
        provenance["withdraws"] = json!(withdrawn);
    }
    // Reading and decoding the original can span a catalogue refresh, a
    // publication or another attempt here, so the write checks again alone.
    let tx = app.transaction().await.map_err(|_| unavailable())?;
    let alone = import_store::lock_position(&tx, scope, &position).await;
    alone.map_err(|_| unavailable())?;
    let here = (release.as_str(), at.0, at.1);
    let held = import_store::references_at(&tx, scope, here).await;
    let held = held.map_err(|_| unavailable())?;
    if ids(&held) != withdrawn {
        let this = |(_, recording, sha256): &(String, Option<String>, String)| {
            recording.as_deref() == Some(master.recording.as_str()) && *sha256 == master.sha256
        };
        return match !held.is_empty() && held.iter().all(this) {
            true => Ok(Recorded::Already),
            false => Err(refuse("fulfilment_reference_occupied")),
        };
    }
    // A withdrawal keeps publications and catalogue changes out until its
    // write has provably ended, even if this attempt is lost first.
    let withdrawing = !withdrawn.is_empty();
    let written = match !withdrawing || gate.hold(&tx, &id).await {
        false => {
            drop(tx);
            Err(retry(CLAIMED))
        }
        true => {
            async move {
                current(mirror, master).await?;
                let recorded = import_store::record_reference(
                    &tx,
                    scope,
                    &id,
                    &position,
                    &imported,
                    &provenance,
                    &fingerprint,
                );
                recorded.await.map_err(|e| match e {
                    UploadError::Refused => refuse("fulfilment_reference_refused"),
                    UploadError::Unconfirmed => unavailable(),
                })?;
                tx.commit().await.map_err(|_| unavailable())?;
                Ok(Recorded::New)
            }
            .await
        }
    };
    if withdrawing {
        gate.settle(app).await;
    }
    written
}
