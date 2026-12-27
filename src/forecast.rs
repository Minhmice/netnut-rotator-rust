use std::collections::HashMap;

use crate::{engine::AccountView, rotation::Quota};

// Allow two intervals at the maximum configured active polling cadence.
const MAX_SAMPLE_AGE: u64 = 7200;

#[derive(Default)]
pub(crate) struct Forecast {
    histories: HashMap<String, History>,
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
    pub fn update(&mut self, accounts: &[AccountView], now: u64) -> HashMap<String, u64> {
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
