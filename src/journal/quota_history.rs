use super::Journal;
use crate::rotation::{Quota, QuotaWindow};
use rusqlite::{Result, params};
use serde::Serialize;

const DAY: u64 = 86_400;

pub(crate) const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS quota_history (
    router TEXT NOT NULL, account TEXT NOT NULL, minute INTEGER NOT NULL,
    at INTEGER NOT NULL, session REAL, session_reset INTEGER, weekly REAL, weekly_reset INTEGER,
    PRIMARY KEY (router, account, minute)
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS quota_history_age ON quota_history(minute);";

pub(crate) struct Reading {
    pub account: String,
    pub at: u64,
    pub quota: Quota,
}

#[derive(Serialize)]
pub struct QuotaHistory {
    pub start: u64,
    pub end: u64,
    pub session: Vec<Point>,
    pub weekly: Vec<Point>,
}

#[derive(Clone, Copy, Serialize)]
pub struct Point(u64, f64, bool);

#[derive(Default)]
struct Series {
    points: Vec<Point>,
    extrema: Option<(Point, Point)>,
    bucket: u64,
    prior: Option<(u64, Option<i64>)>,
}

impl Series {
    fn flush(&mut self) {
        if let Some((mut low, mut high)) = self.extrema.take() {
            if low.0 > high.0 {
                std::mem::swap(&mut low, &mut high);
            }
            self.points.push(low);
            if low.0 != high.0 {
                self.points.push(high);
            }
        }
    }

    fn add(&mut self, at: u64, percent: Option<f64>, reset: Option<i64>, bucket: u64) {
        let gap = self
            .prior
            .is_none_or(|(last, last_reset)| at - last > 3600 || last_reset != reset);
        if gap || self.bucket != bucket || percent.is_none() {
            self.flush();
        }
        self.bucket = bucket;
        let Some(percent) = percent else {
            self.prior = None;
            return;
        };
        self.prior = Some((at, reset));
        let point = Point(at, percent, gap);
        if gap {
            // Retain discontinuities even when extrema share a time bucket.
            self.points.push(point);
        } else if let Some((low, high)) = &mut self.extrema {
            if percent < low.1 {
                *low = point;
            }
            if percent >= high.1 {
                *high = point;
            }
        } else {
            self.extrema = Some((point, point));
        }
    }

    fn finish(mut self) -> Vec<Point> {
        self.flush();
        // Frequent gaps can produce more than two extrema per bucket. Such
        // buckets are represented by isolated extrema rather than false lines.
        if self.points.len() <= 768 {
            return self.points;
        }
        let start = self.points[0].0;
        let width = (self.points.last().unwrap().0 - start + 1).div_ceil(384);
        let mut bounded = Self::default();
        for Point(at, percent, _) in self.points {
            let bucket = (at - start) / width;
            if bounded.bucket != bucket {
                bounded.flush();
            }
            bounded.bucket = bucket;
            let point = Point(at, percent, true);
            if let Some((low, high)) = &mut bounded.extrema {
                if percent < low.1 {
                    *low = point;
                }
                if percent >= high.1 {
                    *high = point;
                }
            } else {
                bounded.extrema = Some((point, point));
            }
        }
        bounded.flush();
        bounded.points
    }
}

impl Journal {
    pub(crate) fn record_quotas(
        &mut self,
        router: &str,
        readings: &[Reading],
        now: u64,
    ) -> Result<()> {
        if readings.is_empty() {
            return Ok(());
        }
        let tx = self.0.transaction()?;
        {
            let mut stmt = tx.prepare("INSERT INTO quota_history VALUES (?1,?2,?3,?4,?5,?6,?7,?8)
                ON CONFLICT(router,account,minute) DO UPDATE SET at=excluded.at,
                session=excluded.session, session_reset=excluded.session_reset,
                weekly=excluded.weekly, weekly_reset=excluded.weekly_reset WHERE excluded.at >= quota_history.at")?;
            for sample in readings {
                let session = match sample.quota {
                    Quota::Known {
                        percent, reset_at, ..
                    } => Some(QuotaWindow { percent, reset_at }),
                    _ => None,
                };
                let weekly = sample.quota.weekly();
                stmt.execute(params![
                    router,
                    sample.account,
                    sample.at / 60,
                    sample.at,
                    session.map(|w| w.percent),
                    session.and_then(|w| w.reset_at),
                    weekly.map(|w| w.percent),
                    weekly.and_then(|w| w.reset_at)
                ])?;
            }
        }
        let cutoff = now.saturating_sub(30 * DAY);
        tx.execute(
            "DELETE FROM quota_history WHERE minute < ?1 OR (minute = ?1 AND at < ?2)",
            params![cutoff / 60, cutoff],
        )?;
        tx.commit()
    }

    pub(crate) fn quota_history(
        &self,
        router: &str,
        account: &str,
        days: u8,
        end: u64,
    ) -> Result<QuotaHistory> {
        let span = u64::from(days) * DAY;
        let start = end.saturating_sub(span);
        let width = span.div_ceil(256).max(1);
        let mut stmt = self.0.prepare("SELECT at, session, session_reset, weekly, weekly_reset FROM quota_history
            WHERE router=?1 AND account=?2 AND minute BETWEEN ?3 AND ?4 AND at BETWEEN ?5 AND ?6 ORDER BY minute")?;
        let mut rows = stmt.query(params![router, account, start / 60, end / 60, start, end])?;
        let mut session = Series::default();
        let mut weekly = Series::default();
        while let Some(row) = rows.next()? {
            let at: u64 = row.get(0)?;
            let bucket = (at - start) / width;
            session.add(at, row.get(1)?, row.get(2)?, bucket);
            weekly.add(at, row.get(3)?, row.get(4)?, bucket);
        }
        Ok(QuotaHistory {
            start,
            end,
            session: session.finish(),
            weekly: weekly.finish(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quota_history_isolated_retained_and_preserves_zeros_and_gaps() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.sqlite3");
        let mut journal = Journal::open(&path).unwrap();
        let now = 40 * DAY;
        let quota = |percent, reset_at| Quota::Known {
            percent,
            reset_at: Some(reset_at),
            weekly: None,
        };
        let row = |id: &str, at, quota| Reading {
            account: id.into(),
            at,
            quota,
        };
        journal
            .record_quotas("router-b", &[row("a", now - 120, quota(100.0, 1))], now)
            .unwrap();
        journal
            .record_quotas(
                "router-a",
                &[
                    row("a", now - 30 * DAY - 1, quota(100.0, 1)),
                    row("a", now - 241, quota(50.0, 1)),
                    row("a", now - 182, quota(0.0, 1)),
                    row("a", now - 183, quota(99.0, 1)),
                    row("a", now - 120, Quota::Unknown),
                    row("a", now - 60, quota(100.0, 2)),
                    row("a", now, quota(90.0, 3)),
                    row("b", now, quota(30.0, 1)),
                ],
                now,
            )
            .unwrap();
        drop(journal);
        let journal = Journal::open(&path).unwrap();
        let history = journal.quota_history("router-a", "a", 30, now).unwrap();
        assert_eq!(
            history
                .session
                .iter()
                .map(|p| (p.1, p.2))
                .collect::<Vec<_>>(),
            [(50.0, true), (0.0, false), (100.0, true), (90.0, true)]
        );
        assert!(history.weekly.is_empty());
        assert_eq!(
            journal
                .quota_history("router-b", "a", 1, now)
                .unwrap()
                .session
                .len(),
            1
        );
        assert_eq!(
            journal
                .quota_history("router-a", "b", 7, now)
                .unwrap()
                .session[0]
                .1,
            30.0
        );
        assert_eq!(
            journal
                .0
                .query_row(
                    "SELECT count(*) FROM quota_history WHERE at < ?1",
                    [now - 30 * DAY],
                    |row| row.get::<_, i64>(0)
                )
                .unwrap(),
            0
        );
    }
}
