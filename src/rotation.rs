use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Quota {
    Unknown,
    Known { percent: f64, reset_at: Option<i64> },
    AccountFault,
}

impl Quota {
    fn valid(self) -> Option<(f64, Option<i64>)> {
        match self {
            Self::Known { percent, reset_at } if (0.0..=100.0).contains(&percent) => {
                Some((percent, reset_at))
            }
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Account {
    pub id: String,
    pub active: bool,
    pub quota: Quota,
    pub threshold: Option<u8>,
}

impl Account {
    fn above_threshold(&self) -> Option<bool> {
        let (percent, _) = self.quota.valid()?;
        let threshold = self.threshold.filter(|value| (5..=10).contains(value))?;
        Some(percent > f64::from(threshold))
    }

    fn needs_replacement(&self) -> bool {
        self.quota == Quota::AccountFault || self.above_threshold() == Some(false)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    Keep,
    Hold(&'static str),
    ReadStandbys,
    Fill(String),
    Replace { old: String, new: String },
    Retire(String),
}

pub struct DecisionInput<'a> {
    pub accounts: &'a [Account],
    pub target: u8,
    pub standbys_read: bool,
    pub retire_authorized: bool,
    pub boosted_id: Option<&'a str>,
    pub pending: Option<&'a HashMap<String, u64>>,
}

pub fn decide(input: &DecisionInput<'_>) -> Decision {
    if !matches!(input.target, 2 | 3) {
        return Decision::Hold("Target must be 2 or 3 slots");
    }

    let active = || input.accounts.iter().filter(|account| account.active);
    let count = active().count();
    if count > 3 {
        return Decision::Hold("More than 3 active slots; reconcile manually");
    }
    let target = usize::from(input.target);
    if count > target {
        if !input.retire_authorized {
            return Decision::Hold("Confirm retirement in Settings");
        }
        let Some(pending) = input.pending else {
            return Decision::Hold("Fresh per-account pending requests unavailable");
        };
        let healthy = active()
            .filter(|account| account.above_threshold() == Some(true))
            .count();
        if healthy < 2 {
            return Decision::Hold("Need two healthy slots before retirement");
        }
        return active()
            .filter(|account| healthy == 3 || account.above_threshold() != Some(true))
            .filter(|account| pending.get(&account.id).copied().unwrap_or(0) == 0)
            .min_by_key(|account| {
                (
                    Some(account.id.as_str()) != input.boosted_id,
                    account.id.as_str(),
                )
            })
            .map_or(
                Decision::Hold("Eligible retirement slot has pending requests"),
                |account| Decision::Retire(account.id.clone()),
            );
    }

    let fill = count < target;
    let old = if fill {
        None
    } else {
        active()
            .filter(|account| account.needs_replacement())
            .min_by_key(|account| &account.id)
    };
    if !fill && old.is_none() {
        return Decision::Keep;
    }
    if count == 3 {
        return Decision::Hold("Handoff deferred at 3 active slots");
    }

    let standbys = || input.accounts.iter().filter(|account| !account.active);
    if !input.standbys_read {
        return if standbys().next().is_some() {
            Decision::ReadStandbys
        } else {
            Decision::Keep
        };
    }
    let next = standbys()
        .filter_map(|account| {
            let (percent, reset) = account.quota.valid()?;
            (percent > 20.0).then_some((&account.id, percent, reset))
        })
        .min_by(|a, b| {
            b.1.total_cmp(&a.1)
                .then_with(|| a.2.is_none().cmp(&b.2.is_none()))
                .then_with(|| a.2.cmp(&b.2))
                .then_with(|| a.0.cmp(b.0))
        });
    match (old, next) {
        (_, None) => Decision::Keep,
        (None, Some((new, _, _))) => Decision::Fill(new.clone()),
        (Some(old), Some((new, _, _))) => Decision::Replace {
            old: old.id.clone(),
            new: new.clone(),
        },
    }
}
