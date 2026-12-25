//! The record of every request that opens, uses or closes a start, and what it proves.
//! Only the source's own `closed` ends a start. A 404, an empty count or time does not.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{MusicSourceError, StartId};

/// How a record that can be complete begins.
pub const FROM_THE_FIRST: &str = "before the first job request";
/// How a record begins when earlier jobs without a start are unknown. It never counts as complete.
pub const BEFORE_THE_STARTS: &str = "before the first start";
/// Added when entries turn out to be missing. The record never counts as complete again.
pub const AFTER_A_LOSS: &str = "after lost entries";
/// How long an opened start may wait for its job request before it is closed.
pub const START_GUARD_SECS: i64 = 600;
const REASK_UNKNOWN_SECS: i64 = 3_600;
/// A run closes starts first and again in its tick, and asks about each one once.
const REASK_SECS: i64 = 60;
/// The source's longest lease. A restored ledger can have forgotten a download that runs this long.
const RESTORE_WAIT_SECS: i64 = 1_200;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Line {
    Sent {
        n: u64,
        at: i64,
        send: String,
        label: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        body: Option<Value>,
    },
    /// The source's ledger went back to `restore`. An answer from `cutoff` or later may be undone.
    Restored {
        at: i64,
        restore: i64,
        cutoff: i64,
    },
    Begins {
        at: i64,
        begins: String,
    },
    Answered {
        n: u64,
        at: i64,
        status: u16,
        #[serde(flatten)]
        said: Said,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Said {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub job: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
}

/// Append-only storage that a restore of the app's database leaves alone.
#[allow(
    async_fn_in_trait,
    reason = "single-threaded Workers runtime needs no Send bound"
)]
pub trait Record {
    fn now(&self) -> i64;
    async fn lines(&self) -> Result<Vec<Line>, MusicSourceError>;
    /// Adds the line that `next` makes of the lines so far, with none added in between.
    async fn append(
        &self,
        next: impl FnOnce(&[Line]) -> Result<Line, MusicSourceError>,
    ) -> Result<Vec<Line>, MusicSourceError>;
}

impl<R: Record> Record for std::rc::Rc<R> {
    fn now(&self) -> i64 {
        (**self).now()
    }
    async fn lines(&self) -> Result<Vec<Line>, MusicSourceError> {
        (**self).lines().await
    }
    async fn append(
        &self,
        next: impl FnOnce(&[Line]) -> Result<Line, MusicSourceError>,
    ) -> Result<Vec<Line>, MusicSourceError> {
        (**self).append(next).await
    }
}

/// `None` is a record that nobody configured or reached, so no start.
impl<R: Record> Record for Option<R> {
    fn now(&self) -> i64 {
        self.as_ref().map_or(0, R::now)
    }
    async fn lines(&self) -> Result<Vec<Line>, MusicSourceError> {
        self.as_ref().ok_or(UNRECORDED)?.lines().await
    }
    async fn append(
        &self,
        next: impl FnOnce(&[Line]) -> Result<Line, MusicSourceError>,
    ) -> Result<Vec<Line>, MusicSourceError> {
        self.as_ref().ok_or(UNRECORDED)?.append(next).await
    }
}

/// No record, so no start.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoRecord;

pub const UNRECORDED: MusicSourceError = MusicSourceError::NoSlot("source_record_unavailable");

impl Record for NoRecord {
    fn now(&self) -> i64 {
        0
    }
    async fn lines(&self) -> Result<Vec<Line>, MusicSourceError> {
        Err(UNRECORDED)
    }
    async fn append(
        &self,
        _: impl FnOnce(&[Line]) -> Result<Line, MusicSourceError>,
    ) -> Result<Vec<Line>, MusicSourceError> {
        Err(UNRECORDED)
    }
}

/// A record that lasts as long as its process, for tests.
#[derive(Debug, Default)]
pub struct MemoryRecord {
    pub lines: std::cell::RefCell<Vec<Line>>,
    pub now: std::cell::Cell<i64>,
}

impl MemoryRecord {
    pub fn from_the_first() -> Self {
        let begins = FROM_THE_FIRST.to_owned();
        let record = Self::default();
        record
            .lines
            .borrow_mut()
            .push(Line::Begins { at: 0, begins });
        record
    }
}

impl Record for MemoryRecord {
    fn now(&self) -> i64 {
        self.now.get()
    }
    async fn lines(&self) -> Result<Vec<Line>, MusicSourceError> {
        Ok(self.lines.borrow().clone())
    }
    async fn append(
        &self,
        next: impl FnOnce(&[Line]) -> Result<Line, MusicSourceError>,
    ) -> Result<Vec<Line>, MusicSourceError> {
        let line = next(&self.lines.borrow())?;
        self.lines.borrow_mut().push(line);
        self.lines().await
    }
}

/// A start that the source has not closed as far as the record proves. It holds one slot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenStart {
    pub id: StartId,
    /// The label its key had. Only a key of that label can close it.
    pub label: String,
    opened_at: i64,
    asked: Option<(i64, u16)>,
}

impl OpenStart {
    /// Whether to ask the source to close it now. This never frees its slot by itself.
    pub fn is_due(&self, now: i64) -> bool {
        let rested = self.asked.is_none_or(|(at, status)| match status {
            401 | 403 | 404 => now - at >= REASK_UNKNOWN_SECS,
            _ => now - at >= REASK_SECS,
        });
        now - self.opened_at >= START_GUARD_SECS && rested
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Standing {
    /// Oldest first.
    pub open: Vec<OpenStart>,
    /// Whether the record has every request since the first one, and each can be settled.
    pub complete: bool,
    /// The same for starts alone. What is missing can then only be a job without a start.
    pub starts_known: bool,
    /// Downloads that the source's last restore forgot have ended by then.
    quiet_from: i64,
    pub next: u64,
    known: BTreeSet<String>,
}

impl Standing {
    pub fn knows(&self, start: &StartId) -> bool {
        self.known.contains(start.as_str())
    }

    /// Whether another start may be opened. `unsettled` is the source's own count of jobs without a
    /// start that can still run. It has one only while it refuses new ones, also late ones. Nothing
    /// that the record says of the time before the first start replaces that count.
    pub fn room(
        &self,
        limit: u32,
        unsettled: Option<u32>,
        now: i64,
    ) -> Result<(), MusicSourceError> {
        let why = match unsettled {
            Some(_) if !self.starts_known => "source_record_incomplete",
            None => "source_record_incomplete",
            Some(1..) => "source_jobs_unsettled",
            Some(0) if now < self.quiet_from => "source_ledger_restored",
            Some(0) if self.open.len() >= limit as usize => "waiting_for_slot",
            Some(0) => return Ok(()),
        };
        Err(MusicSourceError::NoSlot(why))
    }

    /// Whether `start` got one of the slots. Two that were opened at once cannot both get the last.
    pub fn holds_slot(&self, start: &StartId, limit: u32) -> bool {
        let slots = self.open.iter().take(limit as usize);
        self.starts_known && slots.into_iter().any(|held| &held.id == start)
    }
}

enum Route<'a> {
    Open,
    Use(&'a str),
    Close(&'a str),
    /// A job or a retry without a start. Nothing in the record can settle it.
    Plain,
    Other,
}

fn route(send: &str) -> Route<'_> {
    const START: &str = "/v1/starts/";
    match send.split_once(' ') {
        Some(("POST", "/v1/starts")) => Route::Open,
        Some(("POST", path)) if path.starts_with("/v1/jobs") => Route::Plain,
        Some(("POST", path)) => path.strip_prefix(START).map_or(Route::Other, Route::Use),
        Some(("DELETE", path)) => path.strip_prefix(START).map_or(Route::Other, Route::Close),
        _ => Route::Other,
    }
}

pub fn standing(lines: &[Line]) -> Standing {
    let begins = match lines.first() {
        Some(Line::Begins { begins, .. }) => begins.as_str(),
        _ => "",
    };
    let mut plain_known = begins == FROM_THE_FIRST;
    let mut starts_known = plain_known || begins == BEFORE_THE_STARTS;
    let restores: Vec<_> = (lines.iter().enumerate())
        .filter_map(|(i, line)| match line {
            Line::Restored { cutoff, .. } => Some((i, *cutoff)),
            _ => None,
        })
        .collect();
    let restored_at = lines.iter().filter_map(|line| match line {
        Line::Restored { at, .. } => Some(at + RESTORE_WAIT_SECS),
        _ => None,
    });
    let quiet_from = restored_at.max().unwrap_or(i64::MIN);
    let (mut sent, mut next) = (BTreeMap::new(), 1);
    let (mut open, mut closed) = (Vec::<OpenStart>::new(), BTreeSet::new());
    // Where each start is in `open`.
    let mut known = BTreeMap::<String, usize>::new();
    for (i, line) in lines.iter().enumerate() {
        match line {
            Line::Begins { .. } => starts_known &= i == 0,
            Line::Restored { .. } => {}
            Line::Sent { n, send, label, .. } => {
                starts_known &= *n == next && !label.is_empty();
                next = n + 1;
                match route(send) {
                    Route::Open => {}
                    Route::Use(id) | Route::Close(id) => starts_known &= known.contains_key(id),
                    Route::Plain => plain_known = false,
                    Route::Other => starts_known = false,
                }
                sent.insert(*n, (i, send.as_str(), label));
            }
            Line::Answered {
                n,
                at,
                status,
                said,
            } => {
                let Some((asked_in, send, label)) = sent.get(n) else {
                    starts_known = false;
                    continue;
                };
                match (route(send), said.start.as_deref().map(StartId::parse)) {
                    (Route::Open, Some(Ok(id))) if *status == 201 => {
                        known.entry(id.to_string()).or_insert(open.len());
                        open.push(OpenStart {
                            id,
                            label: (*label).clone(),
                            opened_at: *at,
                            asked: None,
                        });
                    }
                    (Route::Close(id), _) => {
                        // A later restore can undo an answer that came at its cutoff or after it.
                        // One between the question and its answer can always undo it.
                        let kept = (restores.iter())
                            .all(|(r, cutoff)| r < asked_in || (i < *r && at < cutoff));
                        if kept && *status == 200 && said.state.as_deref() == Some("closed") {
                            closed.insert(id);
                        }
                        let last = restores.last().is_none_or(|(r, _)| r < asked_in);
                        if let Some(place) = known.get(id).filter(|_| last) {
                            open[*place].asked = Some((*at, *status));
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    open.retain(|start| !closed.contains(start.id.as_str()));
    Standing {
        open,
        complete: plain_known && starts_known,
        starts_known,
        quiet_from,
        next,
        known: known.into_keys().collect(),
    }
}
