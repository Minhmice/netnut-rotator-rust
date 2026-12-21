use crate::journal::Config;
use tokio::time::Instant;

#[derive(Default)]
pub(crate) struct Demand {
    previous: Option<(Instant, u64)>,
    up: Option<u8>,
    low: u8,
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
