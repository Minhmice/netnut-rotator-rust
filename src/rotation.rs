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
    if !(2..=8).contains(&input.target) {
        return Decision::Hold("Target must be 2–8 slots");
    }

    let active = || input.accounts.iter().filter(|account| account.active);
    let count = active().count();
    if count > 8 {
        return Decision::Hold("More than 8 active slots; reconcile manually");
    }
    let target = usize::from(input.target);
    if count > target {
        if !input.retire_authorized {
            return Decision::Hold("Confirm slot retirement");
        }
        let Some(pending) = input.pending else {
            return Decision::Hold("Pending request counts unavailable");
        };
        let is_healthy = |account: &Account| account.above_threshold() == Some(true);
        let healthy = active().filter(|account| is_healthy(account)).count();
        if healthy < target {
            return Decision::Hold("Not enough healthy slots to retire");
        }
        let quota = |account: &Account| account.quota.valid().map_or(-1.0, |(percent, _)| percent);
        let is_boosted = |account: &Account| Some(account.id.as_str()) == input.boosted_id;
        return active()
            .filter(|account| healthy > target || !is_healthy(account))
            .filter(|account| pending.get(&account.id).copied().unwrap_or(0) == 0)
            .min_by(|a, b| {
                is_healthy(a)
                    .cmp(&is_healthy(b))
                    .then_with(|| quota(a).total_cmp(&quota(b)))
                    .then_with(|| is_boosted(b).cmp(&is_boosted(a)))
                    .then_with(|| a.id.cmp(&b.id))
            })
            .map_or(
                Decision::Hold("Retirement waiting for pending requests"),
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

    let standbys = || input.accounts.iter().filter(|account| !account.active);
    if !input.standbys_read {
        return if standbys().next().is_some() {
            Decision::ReadStandbys
        } else {
            Decision::Hold("No eligible Codex standby")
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
        (_, None) => Decision::Hold("No eligible Codex standby"),
        (None, Some((new, _, _))) => Decision::Fill(new.clone()),
        (Some(old), Some((new, _, _))) => Decision::Replace {
            old: old.id.clone(),
            new: new.clone(),
        },
    }
}
