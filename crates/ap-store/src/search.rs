//! Looking for entries in the log, page by page and with a bound on the work.

use ap_core::ledger::BookId;
use rusqlite::params;

use crate::error::StoreError;
use crate::log::{EventStore, SELECT_EVENT, StoredEvent, decode_event, to_sql_int};

/// The most bytes that the entries of one page have in the log, unless a single entry
/// has more.
pub const PAGE_BYTES: usize = 256 * 1024;

/// Which entries [`EventStore::search`] looks for. The default is all of them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EventFilter {
    /// The first `seq` to look at. 0 means the same as 1.
    pub from_seq: u64,
    /// The last `seq` to look at, or `None` for the end of the log.
    pub to_seq: Option<u64>,
    /// Only this kind, as `LedgerEvent::kind` spells it.
    pub kind: Option<String>,
    /// Only entries of this kind of actor, as `Actor::kind` spells it: `BOT` finds
    /// those of every bot.
    pub actor: Option<String>,
    /// Only entries that this client wrote.
    pub caller_client: Option<String>,
    /// Only entries that name this book, as `LedgerEvent::book` says it.
    pub book: Option<BookId>,
}

/// What one [`EventStore::search`] found.
#[derive(Debug, Clone, PartialEq)]
pub struct EventPage {
    /// The entries, in ascending `seq` order.
    pub events: Vec<StoredEvent>,
    /// Where to go on, or `None` when nothing is left to look at. There can be more
    /// to look at although nothing was found.
    pub next_seq: Option<u64>,
    /// The `seq` of the newest entry of the log, or 0 when it is empty.
    pub head_seq: u64,
}

/// Where [`SELECT_EVENT`] has the payload.
const PAYLOAD: usize = 1;

const WHERE: &str = "WHERE seq BETWEEN ?1 AND ?2 \
    AND (?3 IS NULL OR kind = ?3) \
    AND (?4 IS NULL OR actor = ?4 OR substr(actor, 1, length(?4) + 1) = ?4 || ':') \
    AND (?5 IS NULL OR caller_client = ?5) \
    ORDER BY seq";

impl EventStore {
    /// The next entries that fit `filter`, oldest first.
    ///
    /// It ends after `rows` entries, before one that would make the page larger than
    /// [`PAGE_BYTES`], or after it looked at `span` entries of the log. Entries are
    /// only ever added at the end, so pages that begin where the one before ended have
    /// no gap and nothing twice.
    ///
    /// # Errors
    ///
    /// [`StoreError::Corrupt`] when a row cannot be decoded, or
    /// [`StoreError::Sqlite`].
    pub fn search(
        &self,
        filter: &EventFilter,
        rows: usize,
        span: u64,
    ) -> Result<EventPage, StoreError> {
        let head_seq = self.head()?.seq;
        let last = filter.to_seq.map_or(head_seq, |to| to.min(head_seq));
        let mut next = filter.from_seq.max(1);
        let mut events: Vec<StoredEvent> = Vec::new();
        let mut bytes = 0;
        if next <= last {
            let end = last.min(next.saturating_add(span.max(1) - 1));
            let mut stmt = self
                .connection()
                .prepare(&format!("{SELECT_EVENT} {WHERE}"))?;
            let mut found = stmt.query(params![
                to_sql_int("seq", next)?,
                to_sql_int("seq", end)?,
                filter.kind,
                filter.actor,
                filter.caller_client,
            ])?;
            while events.len() < rows {
                let Some(row) = found.next()? else {
                    next = end + 1;
                    break;
                };
                let event = decode_event(row)?;
                if filter.book.is_some() && event.entry.event.book() != filter.book {
                    continue;
                }
                bytes += row.get_ref(PAYLOAD)?.as_bytes().map_or(0, <[u8]>::len);
                if bytes > PAGE_BYTES && !events.is_empty() {
                    break;
                }
                next = event.seq + 1;
                events.push(event);
            }
        }
        Ok(EventPage {
            events,
            next_seq: (next <= last).then_some(next),
            head_seq,
        })
    }
}
