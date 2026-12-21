use std::path::Path;

use rusqlite::{
    Connection, Error, OptionalExtension, Result, Transaction, TransactionBehavior, params,
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Config {
    pub url: String,
    pub enabled: bool,
    pub interval: u64,
    pub target: u8,
    pub autostart: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            url: String::new(),
            enabled: false,
            interval: 60,
            target: 2,
            autostart: false,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Intent {
    pub old: Option<String>,
    pub new: Option<String>,
    pub threshold: Option<u8>,
    pub confirmed: bool,
    pub boosted: bool,
}

pub struct Journal(Connection);

impl Journal {
    pub fn open(path: &Path) -> Result<Self> {
        let db = Connection::open(path)?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS settings (
                singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
                url TEXT NOT NULL, enabled INTEGER NOT NULL, interval INTEGER NOT NULL,
                target INTEGER NOT NULL CHECK (target IN (2, 3)), autostart INTEGER NOT NULL,
                boosted_id TEXT
            );
            CREATE TABLE IF NOT EXISTS handoff (
                singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
                old_id TEXT, new_id TEXT, threshold INTEGER CHECK (threshold BETWEEN 5 AND 10),
                confirmed INTEGER NOT NULL, boosted INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS thresholds (
                id TEXT PRIMARY KEY NOT NULL, threshold INTEGER NOT NULL CHECK (threshold BETWEEN 5 AND 10)
            );",
        )?;
        let defaults = Config::default();
        db.execute(
            "INSERT INTO settings VALUES (1, ?1, ?2, ?3, ?4, ?5, NULL)
             ON CONFLICT(singleton) DO NOTHING",
            params![
                defaults.url,
                defaults.enabled,
                defaults.interval,
                defaults.target,
                defaults.autostart
            ],
        )?;
        Ok(Self(db))
    }

    pub fn config(&self) -> Result<Config> {
        self.0.query_row(
            "SELECT url, enabled, interval, target, autostart FROM settings WHERE singleton = 1",
            [],
            |row| {
                Ok(Config {
                    url: row.get(0)?,
                    enabled: row.get(1)?,
                    interval: row.get(2)?,
                    target: row.get(3)?,
                    autostart: row.get(4)?,
                })
            },
        )
    }

    pub fn save_config(&self, config: &Config) -> Result<()> {
        let tx = Transaction::new_unchecked(&self.0, TransactionBehavior::Immediate)?;
        let changed: bool = tx.query_row(
            "SELECT url <> ?1 FROM settings WHERE singleton = 1",
            [&config.url],
            |row| row.get(0),
        )?;
        if changed {
            let pending: bool =
                tx.query_row("SELECT EXISTS (SELECT 1 FROM handoff)", [], |row| {
                    row.get(0)
                })?;
            if pending {
                return Err(Error::InvalidParameterName(
                    "cannot change router with a pending handoff".into(),
                ));
            }
            tx.execute("DELETE FROM thresholds", [])?;
        }
        tx.execute(
            "UPDATE settings SET url = ?1, enabled = ?2, interval = ?3, target = ?4,
             autostart = ?5, boosted_id = CASE WHEN ?6 THEN NULL ELSE boosted_id END
             WHERE singleton = 1",
            params![
                config.url,
                config.enabled && !changed,
                config.interval,
                config.target,
                config.autostart,
                changed
            ],
        )?;
        tx.commit()
    }

    pub fn intent(&self) -> Result<Option<Intent>> {
        self.0.query_row(
            "SELECT old_id, new_id, threshold, confirmed, boosted FROM handoff WHERE singleton = 1",
            [],
            |row| {
                Ok(Intent {
                    old: row.get(0)?,
                    new: row.get(1)?,
                    threshold: row.get(2)?,
                    confirmed: row.get(3)?,
                    boosted: row.get(4)?,
                })
            },
        ).optional()
    }

    pub fn begin(&self, intent: &Intent) -> Result<()> {
        self.0.execute(
            "INSERT INTO handoff VALUES (1, ?1, ?2, ?3, ?4, ?5)",
            params![
                intent.old,
                intent.new,
                intent.threshold,
                intent.confirmed,
                intent.boosted
            ],
        )?;
        Ok(())
    }

    pub fn set_confirmed(&self) -> Result<()> {
        if self
            .0
            .execute("UPDATE handoff SET confirmed = 1 WHERE singleton = 1", [])?
            == 0
        {
            return Err(Error::QueryReturnedNoRows);
        }
        Ok(())
    }

    pub fn finish(&self) -> Result<()> {
        self.0
            .execute("DELETE FROM handoff WHERE singleton = 1", [])?;
        Ok(())
    }

    pub fn threshold(&self, id: &str) -> Result<Option<u8>> {
        self.0
            .query_row(
                "SELECT threshold FROM thresholds WHERE id = ?1",
                [id],
                |row| row.get(0),
            )
            .optional()
    }

    pub fn save_threshold(&self, id: &str, threshold: u8) -> Result<()> {
        self.0.execute(
            "INSERT INTO thresholds VALUES (?1, ?2)
             ON CONFLICT(id) DO UPDATE SET threshold = excluded.threshold",
            params![id, threshold],
        )?;
        Ok(())
    }

    pub fn clear_threshold(&self, id: &str) -> Result<()> {
        self.0
            .execute("DELETE FROM thresholds WHERE id = ?1", [id])?;
        Ok(())
    }

    pub fn boosted_id(&self) -> Result<Option<String>> {
        self.0.query_row(
            "SELECT boosted_id FROM settings WHERE singleton = 1",
            [],
            |row| row.get(0),
        )
    }

    pub fn set_boosted_id(&self, id: Option<&str>) -> Result<()> {
        self.0.execute(
            "UPDATE settings SET boosted_id = ?1 WHERE singleton = 1",
            [id],
        )?;
        Ok(())
    }
}
