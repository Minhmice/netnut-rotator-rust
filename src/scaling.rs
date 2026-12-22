use crate::journal::Config;
use tokio::time::Instant;

#[derive(Default)]
pub(crate) struct Demand {
    previous: Option<(Instant, u64)>,
    up: Option<u8>,
    low: u8,
    pending: Option<u64>,
    pending_rises: u8,
}

impl Demand {
    // 9Router reports a daily counter by provider, but its minute buckets mix providers.
    pub fn sample(&mut self, now: Instant, requests: Option<u64>) -> Option<u64> {
        let prev = self.previous.take();
        self.previous = requests.map(|n| (now, n));
        let rpm = prev.and_then(|(then, total)| {
            let ms = now.saturating_duration_since(then).as_millis();
            if !(50_000..=90_000).contains(&ms) {
                return None;
            }
            let delta = requests?.checked_sub(total)?;
            u64::try_from((u128::from(delta) * 60_000 + ms / 2) / ms).ok()
        });
        if rpm.is_none() {
            self.reset_window();
        }
        rpm
    }

    pub fn reset_window(&mut self) {
        self.up = None;
        self.low = 0;
        self.pending = None;
        self.pending_rises = 0;
    }

    pub fn adaptive_target(
        &mut self,
        cfg: &Config,
        current: u8,
        rpm: u64,
        pending: Option<u64>,
    ) -> (u8, &'static str) {
        if matches!((self.pending, pending), (Some(previous), Some(next)) if next > previous) {
            self.pending_rises = self.pending_rises.saturating_add(1);
        } else {
            self.pending_rises = 0;
        }
        self.pending = pending;

        if current >= cfg.min_slots && current < cfg.max_slots && self.pending_rises >= 2 {
            self.reset_window();
            return (current + 1, "queue-growing");
        }

        let pressure = pending.is_some_and(|pending| pending > 0);
        if pressure {
            self.low = 0;
        }
        let next = self.target(cfg, current, rpm);
        if pressure {
            self.low = 0;
        }
        let reason = match next.cmp(&current) {
            std::cmp::Ordering::Greater if current < cfg.min_slots => "minimum-slots",
            std::cmp::Ordering::Greater => "rpm-up",
            std::cmp::Ordering::Less => "rpm-down",
            std::cmp::Ordering::Equal if pressure => "queue-pressure",
            std::cmp::Ordering::Equal => "stable",
        };
        (next, reason)
    }

    pub fn target(&mut self, cfg: &Config, current: u8, rpm: u64) -> u8 {
        let wanted = rpm
            .div_ceil(cfg.rpm_per_slot)
            .clamp(cfg.min_slots.into(), cfg.max_slots.into()) as u8;
        if current < cfg.min_slots {
            self.reset_window();
            return cfg.min_slots;
        }
        if wanted > current {
            self.low = 0;
            // Only add capacity supported by both completed samples, not a single spike.
            if let Some(prior) = self.up.take() {
                return prior.min(wanted);
            }
            self.up = Some(wanted);
        } else {
            self.up = None;
            if wanted < current {
                self.low += 1;
                if self.low >= 10 {
                    self.low = 0;
                    return (current - 1).min(cfg.max_slots);
                }
            } else {
                self.low = 0;
            }
        }
        current
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn rising_pending_adds_one_slot_before_rpm_hysteresis() {
        let mut d = Demand::default();
        let cfg = Config::default();
        assert_eq!(d.adaptive_target(&cfg, 2, 20, Some(0)).0, 2);
        assert_eq!(d.adaptive_target(&cfg, 2, 20, Some(1)).0, 2);
        assert_eq!(
            d.adaptive_target(&cfg, 2, 20, Some(2)),
            (3, "queue-growing")
        );
        assert_eq!(d.adaptive_target(&cfg, 3, 20, Some(3)).0, 3);
        assert_eq!(d.adaptive_target(&cfg, 3, 20, Some(4)).0, 3);
        assert_eq!(d.adaptive_target(&cfg, 3, 41, Some(5)).0, 4);
        assert_eq!(d.adaptive_target(&cfg, 8, 0, Some(6)).0, 8);
        assert_eq!(d.adaptive_target(&cfg, 8, 0, Some(u64::MAX)).0, 8);
    }

    #[test]
    fn spikes_missing_queue_and_reset_do_not_carry_pressure_forward() {
        let mut d = Demand::default();
        let cfg = Config::default();
        for pending in [0, 100, 0, 1] {
            assert_eq!(d.adaptive_target(&cfg, 2, 0, Some(pending)).0, 2);
        }
        assert_eq!(d.adaptive_target(&cfg, 2, 41, None).0, 2);
        assert_eq!(d.adaptive_target(&cfg, 2, 45, None).0, 5);
        assert_eq!(d.adaptive_target(&cfg, 2, 0, Some(2)).0, 2);
        assert_eq!(d.adaptive_target(&cfg, 2, 0, Some(3)).0, 2);
        d.reset_window();
        assert_eq!(d.adaptive_target(&cfg, 2, 0, Some(4)).0, 2);
    }

    #[test]
    fn backlog_blocks_retirement_and_clears_low_rpm_streak() {
        let mut d = Demand::default();
        let cfg = Config::default();
        for _ in 0..9 {
            assert_eq!(d.adaptive_target(&cfg, 3, 0, None).0, 3);
        }
        for _ in 0..12 {
            assert_eq!(
                d.adaptive_target(&cfg, 3, 0, Some(5)),
                (3, "queue-pressure")
            );
        }
        for _ in 0..9 {
            assert_eq!(d.adaptive_target(&cfg, 3, 0, Some(0)).0, 3);
        }
        assert_eq!(d.adaptive_target(&cfg, 3, 0, None).0, 2);
    }
    #[test]
    fn two_high_minutes_ten_low_minutes_and_bounds() {
        let mut d = Demand::default();
        let cfg = Config::default();
        assert_eq!(d.target(&cfg, 2, 41), 2);
        assert_eq!(d.target(&cfg, 2, 45), 5);
        assert_eq!(d.target(&cfg, 5, 400), 5);
        assert_eq!(d.target(&cfg, 5, 400), 8);
        for _ in 0..9 {
            assert_eq!(d.target(&cfg, 8, 0), 8);
        }
        assert_eq!(d.target(&cfg, 8, 0), 7);
        assert_eq!(d.target(&cfg, 2, 0), 2);
        let cfg = Config {
            min_slots: 3,
            max_slots: 6,
            rpm_per_slot: 15,
            ..cfg
        };
        assert_eq!(d.target(&cfg, 2, 0), 3);
        assert_eq!(d.target(&cfg, 3, 100), 3);
        assert_eq!(d.target(&cfg, 3, 90), 6);
    }
    #[test]
    fn missing_reset_or_delayed_counters_never_look_like_zero_load() {
        let mut d = Demand::default();
        let cfg = Config::default();
        let now = Instant::now();
        let at = |s| now + Duration::from_secs(s);
        assert_eq!(d.sample(at(0), Some(400)), None);
        assert_eq!(d.sample(at(60), Some(441)), Some(41));
        assert_eq!(d.target(&cfg, 2, 41), 2);
        assert_eq!(d.sample(at(120), None), None);
        assert_eq!(d.sample(at(180), Some(900)), None);
        assert_eq!(d.sample(at(240), Some(950)), Some(50));
        assert_eq!(d.target(&cfg, 2, 50), 2);
        assert_eq!(d.sample(at(300), Some(3)), None);
        assert_eq!(d.sample(at(500), Some(13)), None);
        assert_eq!(d.sample(at(560), Some(13)), Some(0));
    }
}
