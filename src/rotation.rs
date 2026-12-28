use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Quota {
    Unknown,
    Known {
        percent: f64,
        reset_at: Option<i64>,
        weekly: Option<QuotaWindow>,
    },
    WeeklyOnly(QuotaWindow),
    AccountFault,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct QuotaWindow {
    pub percent: f64,
    pub reset_at: Option<i64>,
}

impl Quota {
    fn valid(self) -> Option<(f64, Option<i64>)> {
        match self {
            Self::Known {
                percent, reset_at, ..
            } if (0.0..=100.0).contains(&percent) => Some((percent, reset_at)),
            _ => None,
        }
    }

    pub fn weekly(self) -> Option<QuotaWindow> {
        match self {
            Self::Known { weekly, .. } => weekly,
            Self::WeeklyOnly(weekly) => Some(weekly),
            _ => None,
        }
        .filter(|weekly| (0.0..=100.0).contains(&weekly.percent))
    }

    fn standby_rank(self) -> Option<(f64, f64, Option<i64>)> {
        let (session, reset) = self.valid()?;
        let weekly = self.weekly()?.percent;
        (session > 20.0 && weekly > 0.0).then_some((weekly, session, reset))
    }

    pub(crate) fn eligible(self) -> bool {
        self.standby_rank().is_some()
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

    pub(crate) fn needs_replacement(&self) -> bool {
        self.quota == Quota::AccountFault
            || self
                .quota
                .weekly()
                .is_some_and(|weekly| weekly.percent == 0.0)
            || self.above_threshold() == Some(false)
    }

    pub(crate) fn healthy(&self) -> bool {
        self.above_threshold() == Some(true) && !self.needs_replacement()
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
    decide_ranked(input, &HashMap::new())
}

pub fn preview(input: &DecisionInput<'_>, ranks: &HashMap<String, i8>) -> Decision {
    decide_ranked(input, ranks)
}

pub(crate) fn decide_ranked(input: &DecisionInput<'_>, ranks: &HashMap<String, i8>) -> Decision {
    let rank = |id: &str| ranks.get(id).copied().unwrap_or(0);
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
        let is_healthy = Account::healthy;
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
                    .then_with(|| rank(&a.id).cmp(&rank(&b.id)))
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
        .filter_map(|account| Some((&account.id, account.quota.standby_rank()?)))
        .min_by(|(a, (aw, ah, ar)), (b, (bw, bh, br))| {
            bw.total_cmp(aw)
                .then_with(|| rank(b).cmp(&rank(a)))
                .then_with(|| bh.total_cmp(ah))
                .then_with(|| ar.is_none().cmp(&br.is_none()))
                .then_with(|| ar.cmp(br))
                .then_with(|| a.cmp(b))
        });
    match (old, next) {
        (_, None) => Decision::Hold("No eligible Codex standby"),
        (None, Some((new, _))) => Decision::Fill(new.clone()),
        (Some(old), Some((new, _))) => Decision::Replace {
            old: old.id.clone(),
            new: new.clone(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn account(id: &str, active: bool, percent: f64) -> Account {
        Account {
            id: id.into(),
            active,
            quota: Quota::Known {
                percent,
                reset_at: None,
                weekly: Some(QuotaWindow {
                    percent: 100.0,
                    reset_at: None,
                }),
            },
            threshold: Some(10),
        }
    }

    #[test]
    fn standby_priority_only_ranks_eligible_accounts_and_preserves_tiebreakers() {
        let mut accounts = [
            account("active", true, 50.0),
            account("ineligible-high", false, 20.0),
            account("lower-high", false, 30.0),
            account("higher-high", false, 40.0),
            account("normal", false, 99.0),
        ];
        let ranks = HashMap::from([("ineligible-high".into(), 1), ("higher-high".into(), 1)]);
        let input = DecisionInput {
            accounts: &accounts,
            target: 2,
            standbys_read: true,
            retire_authorized: false,
            boosted_id: None,
            pending: None,
        };
        assert_eq!(
            decide_ranked(&input, &ranks),
            Decision::Fill("higher-high".into())
        );
        assert_eq!(decide(&input), Decision::Fill("normal".into()));
        if let Quota::Known {
            weekly: Some(weekly),
            ..
        } = &mut accounts[2].quota
        {
            weekly.percent = 99.0;
        }
        for index in [3, 4] {
            let Quota::Known {
                weekly: Some(weekly),
                ..
            } = &mut accounts[index].quota
            else {
                unreachable!()
            };
            weekly.percent = 80.0;
        }
        let input = DecisionInput {
            accounts: &accounts,
            target: 2,
            standbys_read: true,
            retire_authorized: false,
            boosted_id: None,
            pending: None,
        };
        assert_eq!(
            decide_ranked(&input, &ranks),
            Decision::Fill("lower-high".into())
        );
    }

    #[test]
    fn retirement_checks_health_and_pending_before_priority() {
        let accounts = [
            account("reserve", true, 90.0),
            account("normal", true, 50.0),
            account("high", true, 30.0),
        ];
        let ranks = HashMap::from([("reserve".into(), -1), ("high".into(), 1)]);
        let pending = HashMap::new();
        let mut input = DecisionInput {
            accounts: &accounts,
            target: 2,
            standbys_read: false,
            retire_authorized: true,
            boosted_id: None,
            pending: Some(&pending),
        };
        assert_eq!(
            decide_ranked(&input, &ranks),
            Decision::Retire("reserve".into())
        );
        let busy = HashMap::from([("reserve".into(), 1)]);
        input.pending = Some(&busy);
        assert_eq!(
            decide_ranked(&input, &ranks),
            Decision::Retire("normal".into())
        );
        let unhealthy = [
            accounts[0].clone(),
            accounts[1].clone(),
            account("high", true, 5.0),
        ];
        input.accounts = &unhealthy;
        input.pending = Some(&pending);
        assert_eq!(
            decide_ranked(&input, &ranks),
            Decision::Retire("high".into())
        );
    }
}
