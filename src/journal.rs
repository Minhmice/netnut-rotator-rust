mod priority;
pub(crate) mod quota_history;
pub use quota_history::QuotaHistory;
mod timeline;
use std::path::Path;
pub use timeline::Event;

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

#[derive(Clone, Debug, Default, Serialize)]
pub struct Activity {
    pub samples: Vec<(u64, Option<u64>)>,
    pub changes: Vec<(u64, usize, usize)>,
}

const RPM_HISTORY_SECONDS: u64 = 24 * 60 * 60;
const CHANGE_LIMIT: usize = 8;

pub struct Journal(Connection);

impl Journal {
    pub fn open(path: &Path) -> Result<Self> {
        let mut db = Connection::open(path)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute_batch(priority::SCHEMA)?;
        tx.execute_batch(timeline::SCHEMA)?;
        tx.execute_batch("CREATE TABLE IF NOT EXISTS notifications (singleton INTEGER PRIMARY KEY CHECK(singleton=1), mask INTEGER NOT NULL CHECK(mask BETWEEN 0 AND 15)); INSERT OR IGNORE INTO notifications VALUES(1,15);")?;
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
            "CREATE TABLE IF NOT EXISTS manual_off (url TEXT NOT NULL, id TEXT NOT NULL, PRIMARY KEY(url,id));
             CREATE TABLE IF NOT EXISTS settings (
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
            );
            CREATE TABLE IF NOT EXISTS activity_rpm (
                minute INTEGER PRIMARY KEY, rpm INTEGER
            );
            CREATE TABLE IF NOT EXISTS activity_changes (
                id INTEGER PRIMARY KEY, at INTEGER NOT NULL,
                before_count INTEGER NOT NULL, after_count INTEGER NOT NULL
            );",
        )?;
        tx.execute_batch(quota_history::SCHEMA)?;
        for (table, column, declaration) in [
            ("handoff", "started_at", "INTEGER"),
            ("rotation_events", "router", "TEXT"),
            ("quota_history", "session_reason", "TEXT"),
            ("quota_history", "weekly_reason", "TEXT"),
        ] {
            let exists: bool = tx.query_row(
                &format!(
                    "SELECT EXISTS (SELECT 1 FROM pragma_table_info('{table}') WHERE name=?1)"
                ),
                [column],
                |row| row.get(0),
            )?;
            if !exists {
                tx.execute_batch(&format!(
                    "ALTER TABLE {table} ADD COLUMN {column} {declaration}"
                ))?;
            }
        }
        tx.execute_batch("CREATE INDEX IF NOT EXISTS rotation_events_scope ON rotation_events(router,account,at DESC,id DESC);
            CREATE TABLE IF NOT EXISTS reserve_settings(singleton INTEGER PRIMARY KEY CHECK(singleton=1), minimum INTEGER NOT NULL CHECK(minimum BETWEEN 1 AND 8));
            INSERT OR IGNORE INTO reserve_settings(singleton,minimum) VALUES(1,1);")?;
        let defaults = Config::default();
        if legacy {
            tx.execute(
                "INSERT INTO settings (singleton,url,enabled,interval,target,autostart,boosted_id,auto,min_slots,max_slots,rpm_per_slot,standby_interval)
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
            "INSERT INTO settings (singleton,url,enabled,interval,target,autostart,boosted_id,auto,min_slots,max_slots,rpm_per_slot,standby_interval) VALUES (1, ?1, ?2, ?3, ?4, ?5, NULL, ?6, ?7, ?8, ?9, ?10)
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

    pub(crate) fn alert_mask(&self) -> Result<u8> {
        self.0.query_row(
            "SELECT mask FROM notifications WHERE singleton=1",
            [],
            |r| r.get(0),
        )
    }
    pub(crate) fn set_alert_mask(&self, mask: u8) -> Result<()> {
        self.0
            .execute("UPDATE notifications SET mask=?1 WHERE singleton=1", [mask])?;
        Ok(())
    }
    pub fn disabled(&self, url: &str) -> Result<std::collections::HashSet<String>> {
        self.0
            .prepare("SELECT id FROM manual_off WHERE url=?1")?
            .query_map([url], |row| row.get(0))?
            .collect()
    }

    pub(crate) fn block(&self, url: &str, id: &str, blocked: bool) -> Result<()> {
        self.0.execute(
            if blocked {
                "INSERT OR IGNORE INTO manual_off(url,id) VALUES(?1,?2)"
            } else {
                "DELETE FROM manual_off WHERE url=?1 AND id=?2"
            },
            [url, id],
        )?;
        Ok(())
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
            tx.execute_batch(
                "DELETE FROM thresholds; DELETE FROM activity_rpm; DELETE FROM activity_changes;",
            )?;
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

    pub fn record_rpm(&self, at: u64, rpm: Option<u64>) -> Result<()> {
        let minute = at - at % 60;
        let tx = Transaction::new_unchecked(&self.0, TransactionBehavior::Immediate)?;
        tx.execute(
            "INSERT INTO activity_rpm VALUES (?1, ?2)
             ON CONFLICT(minute) DO UPDATE SET rpm = excluded.rpm",
            params![minute, rpm],
        )?;
        tx.execute(
            "DELETE FROM activity_rpm WHERE minute <= (SELECT MAX(minute) FROM activity_rpm) - ?1",
            [RPM_HISTORY_SECONDS],
        )?;
        tx.commit()
    }

    pub fn record_change(&self, at: u64, before: usize, after: usize) -> Result<()> {
        let tx = Transaction::new_unchecked(&self.0, TransactionBehavior::Immediate)?;
        tx.execute(
            "INSERT INTO activity_changes (at, before_count, after_count) VALUES (?1, ?2, ?3)",
            params![at, before, after],
        )?;
        tx.execute(
            "DELETE FROM activity_changes WHERE id IN (
                 SELECT id FROM activity_changes ORDER BY at DESC, id DESC LIMIT -1 OFFSET ?1
             )",
            [CHANGE_LIMIT],
        )?;
        tx.commit()
    }

    pub fn activity(&self, now: u64) -> Result<Activity> {
        let mut rpm = self.0.prepare(
            "SELECT minute, rpm FROM activity_rpm WHERE minute > ?1 - ?2 AND minute <= ?1
             ORDER BY minute",
        )?;
        let samples = rpm
            .query_map(params![now, RPM_HISTORY_SECONDS], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })?
            .collect::<Result<_>>()?;
        let mut changes = self.0.prepare(
            "SELECT at, before_count, after_count FROM activity_changes ORDER BY at DESC, id DESC",
        )?;
        let changes = changes
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
            .collect::<Result<_>>()?;
        Ok(Activity { samples, changes })
    }

    pub fn intent_started_at(&self) -> Result<Option<u64>> {
        self.0
            .query_row(
                "SELECT started_at FROM handoff WHERE singleton=1",
                [],
                |row| row.get(0),
            )
            .optional()
            .map(Option::flatten)
    }

    pub fn reserve_min(&self) -> Result<u8> {
        self.0.query_row(
            "SELECT minimum FROM reserve_settings WHERE singleton=1",
            [],
            |row| row.get(0),
        )
    }

    pub fn set_reserve_min(&self, min: u8) -> Result<()> {
        self.0.execute(
            "UPDATE reserve_settings SET minimum=?1 WHERE singleton=1",
            [min],
        )?;
        Ok(())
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
            "INSERT INTO handoff (singleton,old_id,new_id,threshold,confirmed,boosted,started_at) VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                intent.old,
                intent.new,
                intent.threshold,
                intent.confirmed,
                intent.boosted,
                std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
            ],
        )?;
        Ok(())
    }

    pub(crate) fn complete(&self, intent: &Intent, at: u64, cause: &str) -> Result<()> {
        let tx = Transaction::new_unchecked(&self.0, TransactionBehavior::Immediate)?;
        if let Some(id) = intent.old.as_deref() {
            self.record_event(at, "Retired", Some(id), cause)?;
        }
        if let Some(id) = intent.new.as_deref() {
            self.record_event(at, "Activated", Some(id), cause)?;
        }
        self.finish()?;
        tx.commit()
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn activity_migrates_settings_and_clears_only_after_router_switch_commits() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("journal.sqlite");
        let journal = Journal::open(&path).unwrap();
        let mut config = journal.config().unwrap();
        config.url = "http://127.0.0.1:9998".into();
        journal.save_config(&config).unwrap();
        journal
            .0
            .execute_batch("DROP TABLE activity_rpm; DROP TABLE activity_changes;")
            .unwrap();
        drop(journal);

        let journal = Journal::open(&path).unwrap();
        assert_eq!(journal.config().unwrap().url, config.url);
        assert!(journal.activity(60).unwrap().samples.is_empty());
        journal.record_rpm(60, Some(0)).unwrap();
        journal.record_change(60, 2, 2).unwrap();
        config.enabled = true;
        journal.save_config(&config).unwrap();
        assert_eq!(journal.activity(60).unwrap().samples, vec![(60, Some(0))]);
        config.url = "http://127.0.0.1:9999".into();
        let target = config.target;
        config.target = 0;
        assert!(journal.save_config(&config).is_err());
        assert_eq!(journal.activity(60).unwrap().changes, vec![(60, 2, 2)]);
        config.target = target;
        journal.save_config(&config).unwrap();
        let activity = journal.activity(60).unwrap();
        assert!(activity.samples.is_empty());
        assert!(activity.changes.is_empty());
    }

    #[test]
    fn activity_keeps_minute_points_and_eight_latest_changes() {
        let journal = Journal::open(Path::new(":memory:")).unwrap();
        let now = 90_000;
        journal.record_rpm(now - 86_400, Some(99)).unwrap();
        journal.record_rpm(now - 86_340, Some(3)).unwrap();
        journal.record_rpm(now - 121, Some(4)).unwrap();
        journal.record_rpm(now - 120, Some(8)).unwrap();
        journal.record_rpm(now - 119, None).unwrap();
        journal.record_rpm(now, Some(0)).unwrap();
        for at in 0..10 {
            journal.record_change(at, 2, 3).unwrap();
        }
        journal.record_change(9, 3, 2).unwrap();
        let activity = journal.activity(now).unwrap();
        assert_eq!(
            activity.samples,
            vec![
                (now - 86_340, Some(3)),
                (now - 180, Some(4)),
                (now - 120, None),
                (now, Some(0))
            ]
        );
        assert_eq!(activity.changes.len(), 8);
        assert_eq!(activity.changes[..2], [(9, 3, 2), (9, 2, 3)]);
        assert_eq!(activity.changes[7], (3, 2, 3));
        assert!(journal.activity(now + 86_400).unwrap().samples.is_empty());
        assert_eq!(
            journal
                .0
                .query_row("SELECT count(*) FROM activity_rpm", [], |row| row
                    .get::<_, usize>(0))
                .unwrap(),
            4
        );
        assert_eq!(
            journal
                .0
                .query_row("SELECT count(*) FROM activity_changes", [], |row| row
                    .get::<_, usize>(0))
                .unwrap(),
            8
        );
    }
}
