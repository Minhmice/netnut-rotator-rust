use std::collections::HashMap;

use rusqlite::{Error, Result, params};

use super::Journal;

pub(super) const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS account_priority (
    url TEXT NOT NULL,
    id TEXT NOT NULL,
    rank INTEGER NOT NULL CHECK (rank IN (-1, 1)),
    PRIMARY KEY (url, id)
);";

impl Journal {
    pub(crate) fn priorities(&self, url: &str) -> Result<HashMap<String, i8>> {
        let mut stmt = self
            .0
            .prepare("SELECT id, rank FROM account_priority WHERE url = ?1")?;
        stmt.query_map([url], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect()
    }

    pub(crate) fn set_priority(&self, url: &str, id: &str, rank: i8) -> Result<()> {
        if url.trim().is_empty() || id.trim().is_empty() || !(-1..=1).contains(&rank) {
            return Err(Error::InvalidParameterName(
                "Priority requires a router URL, an account ID, and rank -1, 0, or 1".into(),
            ));
        }
        if rank == 0 {
            self.0.execute(
                "DELETE FROM account_priority WHERE url = ?1 AND id = ?2",
                params![url, id],
            )?;
        } else {
            self.0.execute(
                "INSERT INTO account_priority (url, id, rank) VALUES (?1, ?2, ?3)
                 ON CONFLICT (url, id) DO UPDATE SET rank = excluded.rank",
                params![url, id, rank],
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn priorities_survive_reopen_and_normal_clears_only_its_router() -> Result<()> {
        let dir = tempfile::tempdir().expect("create temporary journal directory");
        let path = dir.path().join("journal.sqlite");
        let first = "http://router-a";
        let second = "http://router-b";
        {
            let journal = Journal::open(&path)?;
            journal.set_priority(first, "account", -1)?;
            journal.set_priority(first, "account", 1)?;
            journal.set_priority(second, "account", -1)?;
            assert!(journal.set_priority(first, "account", 2).is_err());
        }
        let journal = Journal::open(&path)?;
        assert_eq!(
            journal.priorities(first)?,
            HashMap::from([("account".into(), 1)])
        );
        journal.set_priority(first, "account", 0)?;
        assert!(journal.priorities(first)?.is_empty());
        assert_eq!(
            journal.priorities(second)?,
            HashMap::from([("account".into(), -1)])
        );
        Ok(())
    }
}
