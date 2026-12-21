use std::collections::HashMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::time::Instant;

use futures_util::{StreamExt, stream};

use crate::journal::{Config, Intent, Journal};
use crate::rotation::{Account, Decision, DecisionInput, Quota, decide};
use crate::router::RouterClient;

#[derive(Debug, PartialEq, Eq)]
pub enum Flow {
    Enable,
    Drain,
    Confirm,
    Disable,
    Finish,
    Hold,
}

pub fn next_step(
    confirmed: bool,
    old: Option<bool>,
    new: Option<bool>,
    active: usize,
    enabled: bool,
) -> Flow {
    match (confirmed, old, new) {
        (_, _, _) if active > 8 => Flow::Hold,
        (false, Some(true), Some(false)) if enabled && active == 8 => Flow::Drain,
        (false, Some(_), Some(false)) if enabled && active < 8 => Flow::Enable,
        (false, _, Some(true)) => Flow::Confirm,
        (true, Some(true), Some(true)) if enabled => Flow::Disable,
        (true, Some(false), Some(true)) => Flow::Finish,
        _ => Flow::Hold,
    }
}

#[derive(Debug, thiserror::Error)]
pub enum CycleError {
    #[error("9Router check or update failed; rechecking before further writes")]
    Router(#[from] crate::router::RouterError),
    #[error("Could not persist rotation state")]
    Journal(#[from] rusqlite::Error),
    #[error("Could not generate an activation threshold")]
    Random,
}

pub struct Observation {
    pub active: Vec<String>,
    pub checked_at: u64,
    pub quotas: Vec<(String, Quota)>,
    pub changed: bool,
    pub reason: &'static str,
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn threshold() -> Result<u8, CycleError> {
    loop {
        let mut byte = [0];
        getrandom::fill(&mut byte).map_err(|_| CycleError::Random)?;
        if byte[0] < 252 {
            return Ok(5 + byte[0] % 6);
        }
    }
}

fn healthy(account: &Account) -> bool {
    matches!((account.quota, account.threshold), (Quota::Known { percent, .. }, Some(t)) if percent.is_finite() && percent > f64::from(t) && percent <= 100.0)
}

async fn read_quotas(client: &RouterClient, accounts: &mut [Account], active: bool) {
    stream::iter(
        accounts
            .iter_mut()
            .filter(|account| account.active == active),
    )
    .for_each_concurrent(4, |account| async {
        account.quota = client.quota(&account.id).await;
    })
    .await;
}

fn state(accounts: &[Account], id: &str) -> Option<bool> {
    accounts
        .iter()
        .find(|account| account.id == id)
        .map(|account| account.active)
}

fn eligible(q: Quota) -> bool {
    matches!(q, Quota::Known {percent,..} if percent>20.0 && percent<=100.0)
}

async fn idle(client: &RouterClient, id: &str) -> Result<bool, CycleError> {
    Ok(client
        .usage()
        .await?
        .pending
        .is_some_and(|counts| counts.get(id).copied().unwrap_or(0) == 0))
}

async fn reconcile(
    client: &RouterClient,
    journal: &Journal,
    cfg: &Config,
    intent: &Intent,
    mut accounts: Vec<Account>,
) -> Result<(Vec<Account>, &'static str), CycleError> {
    let limit = usize::from(if cfg.auto { cfg.max_slots } else { cfg.target });
    let mut drained_quota = None;
    let mut confirmed = intent.confirmed;
    let mut may_write = cfg.enabled;
    loop {
        let count = accounts.iter().filter(|a| a.active).count();
        if count > 8 {
            return Ok((accounts, "Unexpected active accounts; reconcile manually"));
        }
        let old = intent.old.as_deref().and_then(|id| state(&accounts, id));
        let new = intent.new.as_deref().and_then(|id| state(&accounts, id));
        // The old slot may already have been refilled during recovery or readback.
        if old == Some(false) && new == Some(false) && count >= limit {
            journal.finish()?;
            return Ok((accounts, "Capacity restored · replacement cancelled"));
        }
        let step = match (&intent.old, &intent.new) {
            (None, Some(_)) => match new {
                Some(true) => Flow::Finish,
                Some(false) if count < usize::from(cfg.target) && may_write => Flow::Enable,
                _ => Flow::Hold,
            },
            (Some(_), None) => match old {
                Some(false) => Flow::Finish,
                Some(true) if count > usize::from(cfg.target) && may_write => Flow::Disable,
                _ => Flow::Hold,
            },
            (Some(_), Some(_))
                if !confirmed
                    && old == Some(true)
                    && new == Some(false)
                    && may_write
                    && count >= limit =>
            {
                Flow::Drain
            }
            (Some(_), Some(_)) => next_step(confirmed, old, new, count, may_write),
            (None, None) => Flow::Hold,
        };
        match step {
            Flow::Drain => {
                let id = intent.old.as_deref().unwrap();
                let successor = intent.new.as_deref().unwrap();
                // A previously issued removal may have failed. Never replay it on stale evidence.
                let fresh = client.quota(successor).await;
                if !eligible(fresh) {
                    journal.finish()?;
                    return Ok((accounts, "Standby not ready · kept current accounts"));
                }
                read_quotas(client, &mut accounts, true).await;
                for a in accounts.iter_mut().filter(|a| a.active) {
                    a.threshold = journal.threshold(&a.id)?;
                }
                let exhausted = accounts.iter().any(|a| {
                    a.id == id
                        && (a.quota == Quota::AccountFault
                            || matches!(a.quota, Quota::Known { .. })
                                && a.threshold.is_some()
                                && !healthy(a))
                });
                if !exhausted
                    || !accounts
                        .iter()
                        .any(|a| a.active && a.id != id && healthy(a))
                    || !idle(client, id).await?
                {
                    journal.finish()?;
                    return Ok((accounts, "Waiting for idle slot and healthy capacity"));
                }
                client.set_active(id, false).await?;
                accounts = client.inventory().await?;
                drained_quota = Some(fresh);
                if state(&accounts, id) != Some(false) {
                    may_write = false;
                }
            }
            Flow::Enable => {
                let id = intent.new.as_deref().expect("enable has successor");
                let Some(candidate) = accounts.iter().find(|a| a.id == id) else {
                    return Ok((accounts, "Standby missing; verify router state"));
                };
                let quota = if let Some(verified) = drained_quota {
                    verified
                } else if matches!(candidate.quota, Quota::Unknown) {
                    client.quota(id).await
                } else {
                    candidate.quota
                };
                if !eligible(quota) {
                    journal.finish()?;
                    return Ok((accounts, "Standby unavailable · reselecting next cycle"));
                }
                client.set_active(id, true).await?;
                accounts = client.inventory().await?;
                if intent.new.as_deref().and_then(|id| state(&accounts, id)) != Some(true) {
                    may_write = false;
                }
            }
            Flow::Confirm => {
                journal.set_confirmed()?;
                confirmed = true;
            }
            Flow::Disable => {
                let id = intent.old.as_deref().expect("disable has incumbent");
                if intent.new.is_none() {
                    read_quotas(client, &mut accounts, true).await;
                    for a in accounts.iter_mut().filter(|a| a.active) {
                        a.threshold = journal.threshold(&a.id)?;
                    }
                    if accounts
                        .iter()
                        .filter(|a| a.active && a.id != id && healthy(a))
                        .count()
                        < usize::from(cfg.target)
                        || !idle(client, id).await?
                    {
                        // The chosen account is still active; no outstanding removal to confirm.
                        journal.finish()?;
                        return Ok((
                            accounts,
                            "Scale-down held: survivor quota or pending requests",
                        ));
                    }
                } else if !idle(client, id).await? {
                    return Ok((accounts, "Waiting for requests to finish"));
                }
                client.set_active(id, false).await?;
                accounts = client.inventory().await?;
                if state(&accounts, id) != Some(false) {
                    may_write = false;
                }
            }
            Flow::Finish => {
                if let (Some(id), Some(t)) = (&intent.new, intent.threshold) {
                    journal.save_threshold(id, t)?;
                    if intent.boosted {
                        journal.set_boosted_id(Some(id))?;
                    }
                }
                if let Some(id) = &intent.old {
                    journal.clear_threshold(id)?;
                    if journal.boosted_id()?.as_ref() == Some(id) {
                        journal.set_boosted_id(None)?;
                    }
                }
                journal.finish()?;
                return Ok((accounts, "Confirmed Codex update"));
            }
            Flow::Hold => return Ok((accounts, "Codex update awaiting confirmed readback")),
        }
    }
}

#[derive(Default)]
pub struct Pool {
    standby: HashMap<String, Option<(Instant, Quota)>>,
    active: HashMap<String, Quota>,
}

impl Pool {
    pub async fn refresh_standbys(&mut self, client: &RouterClient, seconds: u64) {
        let ttl = Duration::from_secs(seconds);
        stream::iter(
            self.standby
                .iter_mut()
                .filter(|(_, sample)| sample.is_none_or(|(at, _)| at.elapsed() >= ttl)),
        )
        .for_each_concurrent(4, |(id, sample)| async move {
            let quota = client.quota(id).await;
            *sample = Some((Instant::now(), quota));
        })
        .await;
    }

    fn observe(
        &mut self,
        accounts: Vec<Account>,
        reason: &'static str,
        changed: bool,
    ) -> Observation {
        let mut active = Vec::new();
        let mut quotas = Vec::new();
        for a in accounts.into_iter().filter(|a| a.active) {
            let quota = self
                .active
                .get(&a.id)
                .copied()
                .or_else(|| self.standby.remove(&a.id).flatten().map(|(_, q)| q))
                .unwrap_or(a.quota);
            quotas.push((a.id.clone(), quota));
            active.push(a.id);
        }
        Observation {
            active,
            quotas,
            reason,
            changed,
            checked_at: now_ms(),
        }
    }

    pub async fn run_cycle(
        &mut self,
        client: &RouterClient,
        journal: &Journal,
        cfg: &Config,
        retirement: Option<&[String]>,
    ) -> Result<Observation, CycleError> {
        let mut accounts = client.inventory().await?;
        let active_count = accounts.iter().filter(|a| a.active).count();
        // In automatic mode the caller supplies the observed pool only with fresh load evidence.
        // Still allow quota replacement while waiting for the next measurement.
        let mut held;
        let cfg = if cfg.auto && retirement.is_none() {
            held = cfg.clone();
            held.target = active_count.min(8) as u8;
            &held
        } else {
            cfg
        };
        self.standby = accounts
            .iter()
            .filter(|a| !a.active)
            .map(|a| (a.id.clone(), self.standby.remove(&a.id).flatten()))
            .collect();
        self.active.clear();
        let retire_authorized = active_count > usize::from(cfg.target)
            && retirement.is_some_and(|ids| {
                ids.len() == active_count
                    && accounts
                        .iter()
                        .filter(|a| a.active)
                        .all(|a| ids.contains(&a.id))
            });
        if let Some(intent) = journal.intent()? {
            if intent.old.is_none()
                && intent.new.as_deref().and_then(|id| state(&accounts, id)) == Some(false)
                && active_count >= usize::from(cfg.target)
            {
                journal.finish()?;
                return Ok(self.observe(accounts, "Capacity restored · waiting for demand", false));
            }
            // A restart loses the operator's pool authorization, not the duty to read back.
            if intent.new.is_none()
                && !retire_authorized
                && intent.old.as_deref().and_then(|id| state(&accounts, id)) == Some(true)
            {
                journal.finish()?;
                return Ok(self.observe(
                    accounts,
                    "Scale-down cancelled; confirm the current accounts",
                    false,
                ));
            }
            let (accounts, reason) = reconcile(client, journal, cfg, &intent, accounts).await?;
            return Ok(self.observe(accounts, reason, journal.intent()?.is_none()));
        }
        if active_count > 8 {
            return Ok(self.observe(accounts, "More than 8 active · reconcile manually", false));
        }
        for a in &mut accounts {
            let saved = journal.threshold(&a.id)?;
            if a.active {
                let t = match saved {
                    Some(t) => t,
                    None => {
                        let t = threshold()?;
                        journal.save_threshold(&a.id, t)?;
                        t
                    }
                };
                a.threshold = Some(t);
            } else if saved.is_some() {
                journal.clear_threshold(&a.id)?;
                if journal.boosted_id()?.as_deref() == Some(&a.id) {
                    journal.set_boosted_id(None)?;
                }
            }
        }
        read_quotas(client, &mut accounts, true).await;
        self.active.extend(
            accounts
                .iter()
                .filter(|a| a.active)
                .map(|a| (a.id.clone(), a.quota)),
        );
        if !cfg.enabled {
            return Ok(self.observe(accounts, "Rotation is off", false));
        }
        if cfg.auto && retirement.is_none() && active_count < 2 {
            return Ok(self.observe(accounts, "Waiting for a fresh Codex RPM sample", false));
        }
        let boosted = if retire_authorized {
            journal.boosted_id()?
        } else {
            None
        };
        let pending: Option<HashMap<String, u64>> = if retire_authorized {
            client.usage().await?.pending
        } else {
            None
        };
        let plan = |accounts: &[Account], standbys_read| {
            decide(&DecisionInput {
                accounts,
                target: cfg.target,
                standbys_read,
                retire_authorized,
                boosted_id: boosted.as_deref(),
                pending: pending.as_ref(),
            })
        };
        let mut decision = plan(&accounts, false);
        if decision == Decision::ReadStandbys {
            let started = Instant::now();
            self.refresh_standbys(client, cfg.standby_interval).await;
            for a in accounts.iter_mut().filter(|a| !a.active) {
                if let Some((_, q)) = self.standby[&a.id] {
                    a.quota = q;
                }
            }
            loop {
                decision = plan(&accounts, true);
                let id = match &decision {
                    Decision::Fill(id) | Decision::Replace { new: id, .. } => id,
                    _ => break,
                };
                if self.standby[id].is_some_and(|(at, _)| at >= started) {
                    break;
                }
                let quota = client.quota(id).await;
                self.standby
                    .insert(id.clone(), Some((Instant::now(), quota)));
                accounts.iter_mut().find(|a| a.id == *id).unwrap().quota = quota;
                if eligible(quota) {
                    break;
                }
            }
        }
        let (old, new, boosted) = match decision {
            Decision::Fill(id) => (None, Some(id), active_count >= 2),
            Decision::Replace { old, new } => (Some(old), Some(new), false),
            Decision::Retire(id) => (Some(id), None, false),
            Decision::Keep => return Ok(self.observe(accounts, "Quota healthy", false)),
            Decision::Hold(reason) => return Ok(self.observe(accounts, reason, false)),
            Decision::ReadStandbys => unreachable!(),
        };
        let sampled = new.as_ref().map(|_| threshold()).transpose()?;
        let intent = Intent {
            old,
            new,
            threshold: sampled,
            confirmed: false,
            boosted,
        };
        journal.begin(&intent)?;
        let (accounts, reason) = reconcile(client, journal, cfg, &intent, accounts).await?;
        let changed = intent
            .new
            .as_deref()
            .is_some_and(|id| state(&accounts, id) == Some(true))
            || intent
                .old
                .as_deref()
                .is_some_and(|id| state(&accounts, id) == Some(false));
        Ok(self.observe(accounts, reason, changed))
    }
}
