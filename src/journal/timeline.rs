use rusqlite::{Result, params};

use super::Journal;

const RETENTION_SECONDS: u64 = 7 * 24 * 60 * 60;
const MARKER_RETENTION_SECONDS: u64 = 30 * 24 * 60 * 60;
const EVENT_LIMIT: usize = 100;

pub(super) const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS rotation_events (
        id INTEGER PRIMARY KEY,
        at INTEGER NOT NULL,
        kind TEXT NOT NULL,
        account TEXT,
        reason TEXT NOT NULL
    );
    CREATE INDEX IF NOT EXISTS rotation_events_recent ON rotation_events (at DESC, id DESC);
";

#[derive(Debug, Clone)]
pub struct Event {
    pub at: u64,
    pub kind: String,
    pub account: Option<String>,
    pub reason: String,
}

impl Journal {
    pub fn record_event(
        &self,
        at: u64,
        kind: &str,
        account: Option<&str>,
        reason: &str,
    ) -> Result<()> {
        self.0.execute(
            "INSERT INTO rotation_events (at, kind, account, reason, router) SELECT ?1, ?2, ?3, ?4, url FROM settings WHERE singleton=1",
            params![at, kind, account, reason],
        )?;
        Ok(())
    }

    pub fn events(&self, now: u64) -> Result<Vec<Event>> {
        self.0
            .prepare(
                "SELECT at, kind, account, reason FROM rotation_events
                 WHERE router=(SELECT url FROM settings WHERE singleton=1) AND at BETWEEN ?1 AND ?2 ORDER BY at DESC, id DESC LIMIT ?3",
            )?
            .query_map(
                params![now.saturating_sub(RETENTION_SECONDS), now, EVENT_LIMIT],
                |row| {
                    Ok(Event {
                        at: row.get(0)?,
                        kind: row.get(1)?,
                        account: row.get(2)?,
                        reason: row.get(3)?,
                    })
                },
            )?
            .collect()
    }

    pub(crate) fn prune_events(&self, now: u64) -> Result<()> {
        self.0.execute(
            "DELETE FROM rotation_events WHERE at < ?1",
            [now.saturating_sub(MARKER_RETENTION_SECONDS)],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn timeline_filters_and_prunes_expired_events() {
        let journal = Journal::open(Path::new(":memory:")).unwrap();
        let now = 700_000;
        let boundary = now - 7 * 24 * 60 * 60;
        journal
            .record_event(boundary - 1, "rotate", None, "expired")
            .unwrap();
        journal
            .record_event(boundary, "rotate", None, "retained")
            .unwrap();
        journal
            .record_event(now + 1, "rotate", None, "future")
            .unwrap();
        let events = journal.events(now).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].reason, "retained");

        journal.prune_events(now).unwrap();
        assert_eq!(journal.events(boundary - 1).unwrap()[0].reason, "expired");
        assert_eq!(journal.events(now + 1).unwrap()[0].reason, "future");
        assert_eq!(journal.events(now).unwrap().len(), 1);
    }

    #[test]
    fn timeline_persists_and_limits_newest_events_with_stable_ties() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("journal.sqlite");
        let journal = Journal::open(&path).unwrap();
        for at in 0..105 {
            journal
                .record_event(at, "rotate", None, "scheduled")
                .unwrap();
        }
        journal
            .record_event(104, "handoff", Some("internal-id"), "confirmed")
            .unwrap();
        journal
            .record_event(1, "rotate", None, "out of order")
            .unwrap();
        drop(journal);

        let journal = Journal::open(&path).unwrap();
        let events = journal.events(104).unwrap();
        assert_eq!(events.len(), 100);
        assert_eq!(events[0].at, 104);
        assert_eq!(events[0].kind, "handoff");
        assert_eq!(events[0].account.as_deref(), Some("internal-id"));
        assert_eq!(events[0].reason, "confirmed");
        assert_eq!(events[1].account, None);
        assert_eq!(events[1].at, 104);
        assert_eq!(events[99].at, 6);
    }
}
