use std::collections::HashMap;

use crate::{engine::AccountView, rotation::Quota};

// Allow two intervals at the maximum configured active polling cadence.
const MAX_SAMPLE_AGE: u64 = 7200;

pub(crate) struct Forecast {
    histories: HashMap<String, History>,
    weekly_histories: HashMap<String, WeeklyHistory>,
    weekly_estimates: HashMap<String, (u64, &'static str)>,
    interval: u64,
}

impl Default for Forecast {
    fn default() -> Self {
        Self {
            histories: HashMap::new(),
            weekly_histories: HashMap::new(),
            weekly_estimates: HashMap::new(),
            interval: 3600,
        }
    }
}

struct WeeklyHistory {
    reset: u64,
    samples: Vec<(u64, f64)>,
}

fn weekly_eta(samples: &[(u64, f64)], reset: u64, now: u64) -> Option<u64> {
    let &(first_at, first_percent) = samples.first()?;
    let &(last_at, last_percent) = samples.last()?;
    if reset <= now || last_at > now || now - last_at >= MAX_SAMPLE_AGE {
        return None;
    }
    let mut declines = 0;
    for pair in samples.windows(2) {
        if pair[1].0 <= pair[0].0 || pair[1].1 > pair[0].1 {
            return None;
        }
        declines += usize::from(pair[1].1 < pair[0].1);
    }
    if declines < 2 || samples.iter().any(|(_, p)| !(0.0..=100.0).contains(p)) {
        return None;
    }
    let remaining = last_percent / (first_percent - last_percent) * (last_at - first_at) as f64
        - (now - last_at) as f64;
    if !remaining.is_finite() || remaining <= 0.0 || remaining.ceil() >= u64::MAX as f64 {
        return None;
    }
    let remaining = remaining.ceil() as u64;
    (remaining < reset - now).then_some(remaining)
}

fn weekly_confidence(samples: &[(u64, f64)]) -> &'static str {
    let (mut count, mut min, mut max) = (0, f64::INFINITY, 0.0_f64);
    for pair in samples.windows(2) {
        let drop = pair[0].1 - pair[1].1;
        if drop > 0.0 {
            let rate = drop / (pair[1].0 - pair[0].0) as f64;
            count += 1;
            min = min.min(rate);
            max = max.max(rate);
        }
    }
    let span = samples.last().unwrap().0 - samples[0].0;
    if min * 2.0 < max {
        "low"
    } else if count >= 9 && span >= 21600 {
        "high"
    } else if count >= 5 && span >= 3600 {
        "medium"
    } else {
        "low"
    }
}

#[derive(Clone, Copy)]
struct Sample {
    at: u64,
    percent: f64,
}

struct History {
    reset_at: Option<u64>,
    samples: [Option<Sample>; 3],
}

impl History {
    fn stale(&self, now: u64) -> bool {
        match self.samples {
            [_, Some(previous), Some(latest)] => {
                now - latest.at
                    > (latest.at - previous.at)
                        .saturating_mul(2)
                        .min(MAX_SAMPLE_AGE)
            }
            _ => false,
        }
    }

    fn remaining(&self, now: u64) -> Option<u64> {
        let [Some(first), Some(previous), Some(latest)] = self.samples else {
            return None;
        };
        if first.percent <= previous.percent || previous.percent <= latest.percent {
            return None;
        }
        let elapsed = (now - latest.at) as f64;
        let remaining = latest.percent / (first.percent - latest.percent)
            * (latest.at - first.at) as f64
            - elapsed;
        if !remaining.is_finite() || remaining <= 0.0 || remaining.ceil() >= u64::MAX as f64 {
            return None;
        }
        let remaining = remaining.ceil() as u64;
        if self
            .reset_at
            .is_some_and(|reset| reset.saturating_sub(now) <= remaining)
        {
            return None;
        }
        Some(remaining)
    }
}

impl Forecast {
    pub fn set_interval(&mut self, seconds: u64) {
        self.interval = seconds;
    }

    pub fn weekly_estimates(&self) -> HashMap<String, (u64, &'static str)> {
        self.weekly_estimates.clone()
    }

    fn update_weekly(&mut self, accounts: &[AccountView], now: u64) {
        self.weekly_estimates.clear();
        self.weekly_histories
            .retain(|id, _| accounts.iter().any(|a| a.active && a.id == *id));
        for account in accounts.iter().filter(|a| a.active) {
            let observation =
                account
                    .checked_at
                    .zip(account.quota.weekly())
                    .and_then(|(at, weekly)| {
                        let reset = u64::try_from(weekly.reset_at?).ok()?;
                        (at <= now
                            && now - at < self.interval
                            && reset > now
                            && (0.0..=100.0).contains(&weekly.percent))
                        .then_some((at, weekly.percent, reset))
                    });
            let Some((at, percent, reset)) = observation else {
                self.weekly_histories.remove(&account.id);
                continue;
            };
            let history = self
                .weekly_histories
                .entry(account.id.clone())
                .or_insert_with(|| WeeklyHistory {
                    reset,
                    samples: Vec::new(),
                });
            if let Some(&(last_at, last_percent)) = history.samples.last() {
                if reset != history.reset
                    || at < last_at
                    // Polls are scheduled from completion, not the sample timestamp.
                    || at.saturating_sub(last_at) >= self.interval.saturating_mul(2)
                {
                    history.samples.clear();
                } else if at == last_at {
                    if let Some(seconds) = weekly_eta(&history.samples, reset, now) {
                        if let Some(absolute) = now.checked_add(seconds) {
                            self.weekly_estimates.insert(
                                account.id.clone(),
                                (absolute, weekly_confidence(&history.samples)),
                            );
                        }
                    }
                    continue;
                } else if percent > last_percent {
                    history.samples.clear();
                }
            }
            history.reset = reset;
            if history.samples.len() == 16 {
                history.samples.remove(0);
            }
            history.samples.push((at, percent));
            if let Some(seconds) = weekly_eta(&history.samples, reset, now) {
                if let Some(absolute) = now.checked_add(seconds) {
                    self.weekly_estimates.insert(
                        account.id.clone(),
                        (absolute, weekly_confidence(&history.samples)),
                    );
                }
            }
        }
    }

    pub fn update(&mut self, accounts: &[AccountView], now: u64) -> HashMap<String, u64> {
        self.update_weekly(accounts, now);
        // ponytail: roster is small; index active IDs if this scan becomes hot.
        self.histories.retain(|id, _| {
            accounts
                .iter()
                .any(|account| account.active && account.id == *id)
        });
        let mut estimates = HashMap::new();
        for account in accounts.iter().filter(|account| account.active) {
            let (
                Some(at),
                Quota::Known {
                    percent, reset_at, ..
                },
            ) = (account.checked_at, account.quota)
            else {
                self.histories.remove(&account.id);
                continue;
            };
            let reset = reset_at.and_then(|reset| u64::try_from(reset).ok());
            if at == 0
                || at > now
                || now - at > MAX_SAMPLE_AGE
                || !(0.0..=100.0).contains(&percent)
                || (reset_at.is_some() && reset.is_none_or(|reset| reset <= now))
            {
                self.histories.remove(&account.id);
                continue;
            }

            let history = if let Some(history) = self.histories.get_mut(&account.id) {
                history
            } else {
                self.histories.entry(account.id.clone()).or_insert(History {
                    reset_at: reset,
                    samples: [None; 3],
                })
            };
            if let Some(latest) = history.samples[2] {
                if latest.at > now || history.stale(now) {
                    if at <= latest.at {
                        continue;
                    }
                    history.samples = [None; 3];
                } else if at <= latest.at {
                    if let Some(seconds) = history.remaining(now) {
                        estimates.insert(account.id.clone(), seconds);
                    }
                    continue;
                } else if reset != history.reset_at
                    || percent > latest.percent
                    || at - latest.at > MAX_SAMPLE_AGE
                {
                    history.samples = [None; 3];
                }
            }
            history.reset_at = reset;
            history.samples.rotate_left(1);
            history.samples[2] = Some(Sample { at, percent });
            if let Some(seconds) = history.remaining(now) {
                estimates.insert(account.id.clone(), seconds);
            }
        }
        estimates
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn account(checked_at: u64, percent: f64) -> AccountView {
        AccountView {
            id: "a".into(),
            active: true,
            quota: Quota::Known {
                percent,
                reset_at: None,
                weekly: None,
            },
            ready: false,
            threshold: Some(20),
            checked_at: Some(checked_at),
        }
    }

    fn weekly_account(at: u64, percent: f64, reset: Option<i64>) -> AccountView {
        let mut view = account(at, 90.0);
        view.quota = Quota::Known {
            percent: 90.0,
            reset_at: None,
            weekly: Some(crate::rotation::QuotaWindow {
                percent,
                reset_at: reset,
            }),
        };
        view
    }

    #[test]
    fn weekly_history_allows_poll_latency_but_not_missed_polls() {
        let mut forecast = Forecast::default();
        forecast.set_interval(60);
        for (at, percent) in [(100, 80.0), (161, 70.0), (222, 60.0)] {
            forecast.update(&[weekly_account(at, percent, Some(4000))], at);
        }
        assert_eq!(forecast.weekly_estimates()["a"], (588, "low"));
        forecast.update(&[weekly_account(342, 50.0, Some(4000))], 342);
        assert!(forecast.weekly_estimates().is_empty());
    }

    #[test]
    fn weekly_eta_accepts_plateaus_and_expires_with_active_ttl() {
        let mut forecast = Forecast::default();
        forecast.set_interval(120);
        for (at, percent) in [(100, 80.0), (160, 70.0), (220, 70.0), (280, 60.0)] {
            forecast.update(&[weekly_account(at, percent, Some(4000))], at);
        }
        assert_eq!(forecast.weekly_estimates()["a"], (820, "low"));
        forecast.update(&[weekly_account(280, 60.0, Some(4000))], 400);
        assert!(forecast.weekly_estimates().is_empty());
    }

    #[test]
    fn weekly_confidence_increases_only_for_stable_extended_history() {
        let mut forecast = Forecast::default();
        forecast.set_interval(3600);
        for i in 0..10 {
            let at = 100 + i * 3600;
            forecast.update(&[weekly_account(at, 100.0 - i as f64, Some(1_000_000))], at);
            if i == 5 {
                assert_eq!(forecast.weekly_estimates()["a"].1, "medium");
            }
        }
        assert_eq!(forecast.weekly_estimates()["a"].1, "high");
        forecast.update(&[weekly_account(36_100, 80.0, Some(1_000_000))], 36_100);
        assert_eq!(forecast.weekly_estimates()["a"].1, "low");
    }

    #[test]
    fn weekly_only_and_clock_reversal_do_not_reuse_history() {
        let mut forecast = Forecast::default();
        forecast.set_interval(120);
        for (at, percent) in [(100, 80.0), (160, 70.0), (220, 60.0)] {
            let mut view = weekly_account(at, percent, Some(4000));
            view.quota = Quota::WeeklyOnly(crate::rotation::QuotaWindow {
                percent,
                reset_at: Some(4000),
            });
            forecast.update(&[view], at);
        }
        assert_eq!(forecast.weekly_estimates()["a"].0, 580);
        forecast.update(&[weekly_account(150, 50.0, Some(4000))], 150);
        assert!(forecast.weekly_estimates().is_empty());
    }

    #[test]
    fn weekly_eta_requires_two_declines_and_future_reset() {
        assert_eq!(
            weekly_eta(&[(0, 80.0), (60, 70.0), (120, 60.0)], 3600, 120),
            Some(360)
        );
        assert_eq!(
            weekly_eta(&[(0, 80.0), (60, 80.0), (120, 60.0)], 3600, 120),
            None
        );
        assert_eq!(
            weekly_eta(&[(0, 80.0), (60, 70.0), (120, 60.0)], 480, 120),
            None
        );
        assert_eq!(
            weekly_eta(&[(0, 80.0), (60, 70.0), (59, 60.0)], 3600, 120),
            None
        );
        assert_eq!(
            weekly_eta(&[(0, 80.0), (60, 70.0), (120, 75.0)], 3600, 120),
            None
        );
    }

    #[test]
    fn invalid_weekly_observation_does_not_poison_next_cycle() {
        let mut forecast = Forecast::default();
        forecast.set_interval(120);
        forecast.update(&[weekly_account(100, f64::NAN, Some(4000))], 100);
        for (at, percent) in [(160, 80.0), (220, 70.0), (280, 60.0)] {
            forecast.update(&[weekly_account(at, percent, Some(4000))], at);
        }
        assert_eq!(forecast.weekly_estimates()["a"], (640, "low"));
    }

    #[test]
    fn weekly_cycle_and_invalid_samples_clear_estimates_independently() {
        let mut forecast = Forecast::default();
        forecast.set_interval(120);
        for (at, percent) in [(100, 80.0), (160, 70.0), (220, 60.0)] {
            forecast.update(&[weekly_account(at, percent, Some(4000))], at);
        }
        assert_eq!(forecast.weekly_estimates()["a"], (580, "low"));
        forecast.update(&[weekly_account(280, 50.0, Some(5000))], 280);
        assert!(forecast.weekly_estimates().is_empty());
        forecast.update(&[weekly_account(340, 40.0, None)], 340);
        assert!(forecast.weekly_estimates().is_empty());
        forecast.update(&[], 400);
        assert!(forecast.weekly_estimates().is_empty());
    }

    #[test]
    fn forecasts_only_from_distinct_fresh_decreasing_samples() {
        let mut forecast = Forecast::default();
        assert!(forecast.update(&[account(100, 80.0)], 100).is_empty());
        assert!(forecast.update(&[account(160, 70.0)], 160).is_empty());
        assert!(forecast.update(&[account(160, 60.0)], 180).is_empty());
        assert_eq!(forecast.update(&[account(220, 60.0)], 220)["a"], 360);
        assert_eq!(forecast.update(&[account(220, 60.0)], 230)["a"], 350);
        assert!(forecast.update(&[account(220, 60.0)], 341).is_empty());
        assert!(forecast.update(&[account(400, 50.0)], 400).is_empty());
    }

    #[test]
    fn discards_flat_invalid_reset_and_inactive_history() {
        let mut forecast = Forecast::default();
        for (at, percent) in [
            (100, 80.0),
            (160, 70.0),
            (220, 70.0),
            (280, 95.0),
            (340, 90.0),
        ] {
            assert!(forecast.update(&[account(at, percent)], at).is_empty());
        }
        assert_eq!(forecast.update(&[account(400, 85.0)], 400)["a"], 1020);
        assert!(forecast.update(&[account(460, f64::NAN)], 460).is_empty());
        assert!(forecast.update(&[account(520, 75.0)], 520).is_empty());
        let mut inactive = account(580, 70.0);
        inactive.active = false;
        assert!(forecast.update(&[inactive], 580).is_empty());
        assert!(forecast.update(&[account(640, 65.0)], 640).is_empty());
        assert!(forecast.update(&[], 700).is_empty());
        assert!(forecast.update(&[account(700, 60.0)], 700).is_empty());
        assert!(forecast.update(&[account(760, 55.0)], 760).is_empty());
    }

    #[test]
    fn suppresses_depletion_at_or_after_reset_and_restarts_on_reset_change() {
        let mut forecast = Forecast::default();
        for (at, percent, reset) in [
            (100, 50.0, 460),
            (160, 45.0, 460),
            (220, 40.0, 460),
            (280, 35.0, 2000),
            (340, 30.0, 2000),
        ] {
            let mut view = account(at, percent);
            view.quota = Quota::Known {
                percent,
                reset_at: Some(reset),
                weekly: None,
            };
            assert!(forecast.update(&[view], at).is_empty());
        }
        let mut view = account(400, 25.0);
        view.quota = Quota::Known {
            percent: 25.0,
            reset_at: Some(2000),
            weekly: None,
        };
        assert_eq!(forecast.update(&[view], 400)["a"], 300);
    }
}
