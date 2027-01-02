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
/// How long the lines of a closed start stay in what is kept. A late answer or a second close
/// within this time needs no read of the whole record.
const KEEP_SECS: i64 = 3_600;
/// How many lines may follow what is kept before it is made again.
pub const KEEP_EVERY: usize = 128;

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

impl Line {
    fn at(&self) -> i64 {
        match self {
            Self::Sent { at, .. }
            | Self::Restored { at, .. }
            | Self::Begins { at, .. }
            | Self::Answered { at, .. } => *at,
        }
    }
}

/// Append-only storage that a restore of the app's database leaves alone.
#[allow(
    async_fn_in_trait,
    reason = "single-threaded Workers runtime needs no Send bound"
)]
pub trait Record {
    fn now(&self) -> i64;
    async fn standing(&self) -> Result<Standing, MusicSourceError>;
    /// Adds the line that `next` makes of the record so far, with none added in between, and
    /// returns what the record says with it.
    async fn append(
        &self,
        next: impl FnOnce(&Standing) -> Result<Line, MusicSourceError>,
    ) -> Result<Standing, MusicSourceError>;
    /// Whether every line ever added is still there, also those that `standing` did not read.
    async fn is_whole(&self) -> Result<bool, MusicSourceError>;
    /// Whether the record has the opening of each of `starts`, however old.
    async fn has_opened(&self, starts: &[StartId]) -> Result<bool, MusicSourceError>;
}

impl<R: Record> Record for std::rc::Rc<R> {
    fn now(&self) -> i64 {
        (**self).now()
    }
    async fn standing(&self) -> Result<Standing, MusicSourceError> {
        (**self).standing().await
    }
    async fn append(
        &self,
        next: impl FnOnce(&Standing) -> Result<Line, MusicSourceError>,
    ) -> Result<Standing, MusicSourceError> {
        (**self).append(next).await
    }
    async fn is_whole(&self) -> Result<bool, MusicSourceError> {
        (**self).is_whole().await
    }
    async fn has_opened(&self, starts: &[StartId]) -> Result<bool, MusicSourceError> {
        (**self).has_opened(starts).await
    }
}

/// `None` is a record that nobody configured or reached, so no start.
impl<R: Record> Record for Option<R> {
    fn now(&self) -> i64 {
        self.as_ref().map_or(0, R::now)
    }
    async fn standing(&self) -> Result<Standing, MusicSourceError> {
        self.as_ref().ok_or(UNRECORDED)?.standing().await
    }
    async fn append(
        &self,
        next: impl FnOnce(&Standing) -> Result<Line, MusicSourceError>,
    ) -> Result<Standing, MusicSourceError> {
        self.as_ref().ok_or(UNRECORDED)?.append(next).await
    }
    async fn is_whole(&self) -> Result<bool, MusicSourceError> {
        self.as_ref().ok_or(UNRECORDED)?.is_whole().await
    }
    async fn has_opened(&self, starts: &[StartId]) -> Result<bool, MusicSourceError> {
        self.as_ref().ok_or(UNRECORDED)?.has_opened(starts).await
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
    async fn standing(&self) -> Result<Standing, MusicSourceError> {
        Err(UNRECORDED)
    }
    async fn append(
        &self,
        _: impl FnOnce(&Standing) -> Result<Line, MusicSourceError>,
    ) -> Result<Standing, MusicSourceError> {
        Err(UNRECORDED)
    }
    async fn is_whole(&self) -> Result<bool, MusicSourceError> {
        Err(UNRECORDED)
    }
    async fn has_opened(&self, _: &[StartId]) -> Result<bool, MusicSourceError> {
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
    async fn standing(&self) -> Result<Standing, MusicSourceError> {
        Ok(standing(&self.lines.borrow()))
    }
    async fn append(
        &self,
        next: impl FnOnce(&Standing) -> Result<Line, MusicSourceError>,
    ) -> Result<Standing, MusicSourceError> {
        let line = next(&standing(&self.lines.borrow()))?;
        self.lines.borrow_mut().push(line);
        self.standing().await
    }
    /// `standing` reads every line here, so it finds what is missing by itself.
    async fn is_whole(&self) -> Result<bool, MusicSourceError> {
        Ok(true)
    }
    async fn has_opened(&self, starts: &[StartId]) -> Result<bool, MusicSourceError> {
        let now = standing(&self.lines.borrow());
        Ok(starts.iter().all(|start| now.knows(start)))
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
    /// Whether the lines read have the opening of `start`. They can leave out one that closed
    /// over an hour ago. [`Record::has_opened`] finds that one too.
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

/// The lines up to a point that can still matter after it: the first line, restores, open starts,
/// and what was asked in the last hour. All of them were there when this was made.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Kept {
    next: u64,
    lines: Vec<Line>,
}

impl Default for Kept {
    fn default() -> Self {
        let (next, lines) = (1, Vec::new());
        Self { next, lines }
    }
}

/// What is kept of the older lines, and every line after them. With nothing kept, `later` is the
/// whole record.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Reading {
    pub kept: Kept,
    pub later: Vec<Line>,
}

impl Reading {
    /// What the whole record says. `None` if a later line needs an older one that was not kept:
    /// a restore can undo any `closed`, and a late line can be about a start that was over.
    pub fn standing(&self) -> Option<Standing> {
        let judged = judge(&self.kept, &self.later);
        (!judged.needs_all).then_some(judged.standing)
    }

    /// What to keep of all lines here. `None` if a line is missing, because then the whole record
    /// has to go on saying so.
    pub fn keep(&self) -> Option<Kept> {
        let judged = judge(&self.kept, &self.later);
        if judged.needs_all || !judged.standing.starts_known {
            return None;
        }
        let lines: Vec<_> = self.kept.lines.iter().chain(&self.later).collect();
        let newest = lines.iter().map(|line| line.at()).max()?;
        let recent = |i: usize| newest - lines[i].at() < KEEP_SECS;
        let mut keep = BTreeSet::new();
        let mut starts = BTreeSet::new();
        for (i, line) in lines.iter().enumerate() {
            let kept = match line {
                Line::Begins { .. } | Line::Restored { .. } => true,
                Line::Sent { n, send, .. } => match route(send) {
                    Route::Plain => true,
                    Route::Use(id) | Route::Close(id) if recent(i) => {
                        starts.insert(id);
                        !judged.answered.contains(n)
                    }
                    _ => recent(i) && !judged.answered.contains(n),
                },
                Line::Answered { .. } => false,
            };
            if kept {
                keep.insert(i);
            }
        }
        let closes = || judged.closed.iter().chain(&judged.asked);
        starts.extend(judged.standing.open.iter().map(|start| start.id.as_str()));
        starts.extend(closes().filter(|(_, (_, i))| recent(*i)).map(|(id, _)| *id));
        let opened = || judged.opened.iter().map(|(id, pair)| (id.as_str(), pair));
        starts.extend(opened().filter(|(_, (_, i))| recent(*i)).map(|(id, _)| id));
        for (id, (asked_in, i)) in opened().chain(closes().map(|(id, pair)| (*id, pair))) {
            if starts.contains(&id) {
                keep.extend([*asked_in, *i]);
            }
        }
        let kept = keep.into_iter().map(|i| match lines[i].clone() {
            Line::Sent {
                n, at, send, label, ..
            } => Line::Sent {
                n,
                at,
                send,
                label,
                body: None,
            },
            line => line,
        });
        Some(Kept {
            next: judged.standing.next,
            lines: kept.collect(),
        })
    }
}

/// What the whole record says.
pub fn standing(lines: &[Line]) -> Standing {
    judge(&Kept::default(), lines).standing
}

/// Where a request and its answer are.
type Pair = (usize, usize);

struct Judged<'a> {
    standing: Standing,
    /// A line needs an older one that was not kept, so `standing` cannot be trusted.
    needs_all: bool,
    opened: Vec<(StartId, Pair)>,
    /// An answer for each start that proves it closed.
    closed: BTreeMap<&'a str, Pair>,
    /// The last answer to each start's close.
    asked: BTreeMap<&'a str, Pair>,
    answered: BTreeSet<u64>,
}

fn judge<'a>(kept: &'a Kept, later: &'a [Line]) -> Judged<'a> {
    let older = kept.lines.len();
    let lines: Vec<_> = kept.lines.iter().chain(later).collect();
    let mut needs_all =
        older > 0 && (later.iter()).any(|line| matches!(line, Line::Restored { .. }));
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
    let (mut sent, mut next) = (BTreeMap::new(), kept.next);
    let (mut opened, mut answered) = (Vec::new(), BTreeSet::new());
    let (mut closed, mut last_asked) = (BTreeMap::new(), BTreeMap::new());
    let mut open = Vec::<OpenStart>::new();
    // Where each start is in `open`.
    let mut known = BTreeMap::<String, usize>::new();
    for (i, line) in lines.iter().copied().enumerate() {
        match line {
            Line::Begins { .. } => starts_known &= i == 0,
            Line::Restored { .. } => {}
            Line::Sent { n, send, label, .. } => {
                starts_known &= !label.is_empty();
                if i >= older {
                    starts_known &= *n == next;
                    next = n + 1;
                }
                match route(send) {
                    Route::Open => {}
                    Route::Use(id) | Route::Close(id) if !known.contains_key(id) => {
                        needs_all |= older > 0;
                        starts_known = false;
                    }
                    Route::Use(_) | Route::Close(_) => {}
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
                    needs_all |= *n < kept.next;
                    starts_known = false;
                    continue;
                };
                answered.insert(*n);
                match (route(send), said.start.as_deref().map(StartId::parse)) {
                    (Route::Open, Some(Ok(id))) if *status == 201 => {
                        known.entry(id.to_string()).or_insert(open.len());
                        opened.push((id.clone(), (*asked_in, i)));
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
                            closed.insert(id, (*asked_in, i));
                        }
                        let last = restores.last().is_none_or(|(r, _)| r < asked_in);
                        if let Some(place) = known.get(id).filter(|_| last) {
                            open[*place].asked = Some((*at, *status));
                            last_asked.insert(id, (*asked_in, i));
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    open.retain(|start| !closed.contains_key(start.id.as_str()));
    let standing = Standing {
        open,
        complete: plain_known && starts_known,
        starts_known,
        quiet_from,
        next,
        known: known.into_keys().collect(),
    };
    Judged {
        standing,
        needs_all,
        opened,
        closed,
        asked: last_asked,
        answered,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Dice(u64);

    impl Dice {
        fn below(&mut self, n: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 % n as u64) as usize
        }
    }

    /// A made-up record: starts that open, are used and close, with late, lost and refused
    /// answers, closes that are asked again, and restores of the source.
    fn history(dice: &mut Dice, events: usize, restores: bool) -> Vec<Line> {
        let begins = [FROM_THE_FIRST, BEFORE_THE_STARTS][dice.below(2)].to_owned();
        let (mut at, mut n, mut opened) = (1_000_000, 0, 0);
        let mut lines = vec![Line::Begins { at, begins }];
        let (mut waiting, mut starts) = (Vec::<(u64, String)>::new(), Vec::<String>::new());
        for _ in 0..events {
            at += [0, 1, 30, 300, 2_000][dice.below(5)];
            let one = starts.len().checked_sub(1 + dice.below(6));
            let one = one.map(|i| starts[i].clone());
            let send = match (dice.below(9), one) {
                (0, _) => "POST /v1/starts".to_owned(),
                (1, Some(id)) => format!("POST /v1/starts/{id}"),
                (2 | 3, Some(id)) => format!("DELETE /v1/starts/{id}"),
                (4, _) if restores && dice.below(8) == 0 => {
                    let cutoff = at - [0, 600, 20_000][dice.below(3)];
                    let restore = cutoff;
                    lines.push(Line::Restored {
                        at,
                        restore,
                        cutoff,
                    });
                    continue;
                }
                _ if !waiting.is_empty() => {
                    let last = waiting.len() - 1;
                    let late = last - dice.below(3).min(last);
                    let (n, send) = waiting.remove(late);
                    let (mut status, mut said) = (503, Said::default());
                    match (route(&send), dice.below(4)) {
                        (Route::Open, 1..) => {
                            opened += 1;
                            starts.push(format!("s{opened}"));
                            (status, said.start) = (201, starts.last().cloned());
                        }
                        (Route::Use(_), 1..) => (status, said.job) = (202, Some("j".into())),
                        (Route::Close(_), 1) => {
                            (status, said.state) = (200, Some("running".into()));
                        }
                        (Route::Close(_), 2..) => {
                            (status, said.state) = (200, Some("closed".into()));
                        }
                        _ => {}
                    }
                    lines.push(Line::Answered {
                        n,
                        at,
                        status,
                        said,
                    });
                    continue;
                }
                _ => continue,
            };
            n += 1;
            let label = "nntune".to_owned();
            waiting.push((n, send.clone()));
            lines.push(Line::Sent {
                n,
                at,
                send,
                label,
                body: Some(Value::Null),
            });
        }
        lines
    }

    /// `known` can leave out a start that is over.
    fn without_known(standing: Standing) -> Standing {
        let known = BTreeSet::new();
        Standing { known, ..standing }
    }

    #[test]
    fn what_is_kept_and_the_later_lines_say_what_the_whole_record_says() {
        let mut dice = Dice(0x9e37_79b9_7f4a_7c15);
        let (mut short, mut all, mut open, mut lost) = (0, 0, 0, 0);
        for round in 0..300 {
            let mut lines = history(&mut dice, 160, round % 3 == 0);
            let mut reading = Reading::default();
            let loses = (round % 5 == 0).then(|| dice.below(lines.len()));
            if let Some(at) = loses {
                lines.remove(at);
                lost += 1;
            }
            let mut kept_at = 0;
            for at in 0..lines.len() {
                let whole = standing(&lines[..=at]);
                reading.later.push(lines[at].clone());
                match reading.standing() {
                    Some(now) => {
                        short += usize::from(kept_at > 0);
                        open += now.open.len();
                        for start in &now.open {
                            assert!(now.knows(&start.id));
                        }
                        assert!(now.known.is_subset(&whole.known));
                        assert_eq!(without_known(now), without_known(whole), "{round}, {at}");
                    }
                    None => {
                        all += 1;
                        reading = Reading {
                            kept: Kept::default(),
                            later: lines[..=at].to_vec(),
                        };
                    }
                }
                if dice.below(12) == 0 {
                    if let Some(kept) = reading.keep() {
                        let saved = serde_json::to_string(&kept).unwrap();
                        let kept = serde_json::from_str(&saved).unwrap();
                        reading = Reading {
                            kept,
                            later: vec![],
                        };
                        kept_at = at;
                    }
                }
            }
        }
        assert!(
            open > 10_000 && lost == 60 && all > 10,
            "{open} {lost} {all}"
        );
        assert!(short > 20 * all, "{short} short readings, {all} whole ones");
    }

    #[test]
    fn what_is_kept_does_not_grow_with_the_starts_that_are_over() {
        let kept = |starts: u64| {
            let begins = BEFORE_THE_STARTS.to_owned();
            let mut lines = vec![Line::Begins { at: 0, begins }];
            for s in 0..starts {
                let (id, at) = (format!("s{s}"), 60 * s as i64);
                let steps = [
                    ("POST /v1/starts".to_owned(), 201),
                    (format!("POST /v1/starts/{id}"), 202),
                    (format!("DELETE /v1/starts/{id}"), 200),
                ];
                for (n, (send, status)) in (3 * s + 1..).zip(steps) {
                    let label = "nntune".to_owned();
                    let said = Said {
                        start: (status == 201).then(|| id.clone()),
                        state: (status == 200).then(|| "closed".to_owned()),
                        ..Said::default()
                    };
                    lines.push(Line::Sent {
                        n,
                        at,
                        send,
                        label,
                        body: None,
                    });
                    lines.push(Line::Answered {
                        n,
                        at,
                        status,
                        said,
                    });
                }
            }
            let later = lines;
            let reading = Reading {
                later,
                ..Reading::default()
            };
            reading.keep().unwrap().lines.len()
        };
        assert_eq!(kept(100), kept(5_000));
        assert_eq!(kept(100), 1 + 60 * 4, "the first line and the last hour");
    }
}
