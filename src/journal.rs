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
    pub auto: bool,
    pub min_slots: u8,
    pub max_slots: u8,
    pub rpm_per_slot: u64,
    pub standby_interval: u64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            url: String::new(),
            enabled: false,
            interval: 180,
            target: 2,
            autostart: false,
            auto: false,
            min_slots: 2,
            max_slots: 8,
            rpm_per_slot: 10,
            standby_interval: 1800,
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
        let mut db = Connection::open(path)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let legacy: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM pragma_table_info('settings'))
                 AND NOT EXISTS (SELECT 1 FROM pragma_table_info('settings') WHERE name = 'auto')",
            [],
            |row| row.get(0),
        )?;
        if legacy {
            tx.execute_batch("ALTER TABLE settings RENAME TO legacy_settings;")?;
        }
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS settings (
                singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
                url TEXT NOT NULL, enabled INTEGER NOT NULL,
                interval INTEGER NOT NULL CHECK (interval BETWEEN 15 AND 3600),
                target INTEGER NOT NULL CHECK (target BETWEEN 2 AND 8), autostart INTEGER NOT NULL,
                boosted_id TEXT,
                auto INTEGER NOT NULL, min_slots INTEGER NOT NULL CHECK (min_slots BETWEEN 2 AND 8),
                max_slots INTEGER NOT NULL CHECK (max_slots BETWEEN min_slots AND 8),
                rpm_per_slot INTEGER NOT NULL CHECK (rpm_per_slot BETWEEN 1 AND 1000),
                standby_interval INTEGER NOT NULL CHECK (standby_interval BETWEEN 60 AND 86400)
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
        if legacy {
            tx.execute(
                "INSERT INTO settings
                 SELECT singleton, url, enabled, CASE WHEN interval = 60 THEN ?1 ELSE interval END,
                        target, autostart, boosted_id, ?2, ?3, ?4, ?5, ?6
                 FROM legacy_settings",
                params![
                    defaults.interval,
                    defaults.auto,
                    defaults.min_slots,
                    defaults.max_slots,
                    defaults.rpm_per_slot,
                    defaults.standby_interval
                ],
            )?;
            tx.execute_batch("DROP TABLE legacy_settings;")?;
        }
        tx.execute(
            "INSERT INTO settings VALUES (1, ?1, ?2, ?3, ?4, ?5, NULL, ?6, ?7, ?8, ?9, ?10)
             ON CONFLICT(singleton) DO NOTHING",
            params![
                defaults.url,
                defaults.enabled,
                defaults.interval,
                defaults.target,
                defaults.autostart,
                defaults.auto,
                defaults.min_slots,
                defaults.max_slots,
                defaults.rpm_per_slot,
                defaults.standby_interval
            ],
        )?;
        tx.commit()?;
        Ok(Self(db))
    }

    pub fn config(&self) -> Result<Config> {
        self.0.query_row(
            "SELECT url, enabled, interval, target, autostart, auto, min_slots, max_slots,
                    rpm_per_slot, standby_interval FROM settings WHERE singleton = 1",
            [],
            |row| {
                Ok(Config {
                    url: row.get(0)?,
                    enabled: row.get(1)?,
                    interval: row.get(2)?,
                    target: row.get(3)?,
                    autostart: row.get(4)?,
                    auto: row.get(5)?,
                    min_slots: row.get(6)?,
                    max_slots: row.get(7)?,
                    rpm_per_slot: row.get(8)?,
                    standby_interval: row.get(9)?,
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
             autostart = ?5, boosted_id = CASE WHEN ?6 THEN NULL ELSE boosted_id END,
             auto = ?7, min_slots = ?8, max_slots = ?9, rpm_per_slot = ?10, standby_interval = ?11
             WHERE singleton = 1",
            params![
                config.url,
                config.enabled && !changed,
                config.interval,
                config.target,
                config.autostart,
                changed,
                config.auto,
                config.min_slots,
                config.max_slots,
                config.rpm_per_slot,
                config.standby_interval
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
