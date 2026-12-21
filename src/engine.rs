use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

use futures_util::{StreamExt, stream};

use crate::journal::{Config, Intent, Journal};
use crate::rotation::{Account, Decision, DecisionInput, Quota, decide};
use crate::router::RouterClient;

#[derive(Debug, PartialEq, Eq)]
pub enum Flow {
    Enable,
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
        (_, _, _) if active > 3 => Flow::Hold,
        (false, Some(true), Some(false)) if enabled && active < 3 => Flow::Enable,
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

async fn reconcile(
    client: &RouterClient,
    journal: &Journal,
    cfg: &Config,
    intent: &Intent,
    mut accounts: Vec<Account>,
) -> Result<(Vec<Account>, &'static str), CycleError> {
    let mut confirmed = intent.confirmed;
    let mut may_write = cfg.enabled;
    loop {
        let count = accounts.iter().filter(|a| a.active).count();
        if count > 3 {
            return Ok((accounts, "Unexpected active accounts; reconcile manually"));
        }
        let old = intent.old.as_deref().and_then(|id| state(&accounts, id));
        let new = intent.new.as_deref().and_then(|id| state(&accounts, id));
        let step = match (&intent.old, &intent.new) {
            (None, Some(_)) => match new {
                Some(true) => Flow::Finish,
                Some(false) if count < usize::from(cfg.target) && may_write => Flow::Enable,
                _ => Flow::Hold,
            },
            (Some(_), None) => match old {
                Some(false) => Flow::Finish,
                Some(true) if cfg.target == 2 && count == 3 && may_write => Flow::Disable,
                _ => Flow::Hold,
            },
            (Some(_), Some(_)) => next_step(confirmed, old, new, count, may_write),
            (None, None) => Flow::Hold,
        };
        match step {
            Flow::Enable => {
                let id = intent.new.as_deref().expect("enable has successor");
                let Some(candidate) = accounts.iter().find(|a| a.id == id) else {
                    return Ok((accounts, "Standby missing; verify router state"));
                };
                let quota = if matches!(candidate.quota, Quota::Unknown) {
                    client.quota(id).await
                } else {
                    candidate.quota
                };
                if !matches!(quota, Quota::Known { percent, .. } if percent > 20.0 && percent <= 100.0)
                {
                    journal.finish()?;
                    return Ok((
                        accounts,
                        "Standby quota unavailable or too low; kept incumbent",
                    ));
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
                    let pending = client.usage().await?.pending;
                    if accounts
                        .iter()
                        .filter(|a| a.active && a.id != id && healthy(a))
                        .count()
                        != 2
                        || !pending
                            .as_ref()
                            .is_some_and(|counts| counts.get(id).copied().unwrap_or(0) == 0)
                    {
                        // The chosen account is still active; no outstanding removal to confirm.
                        journal.finish()?;
                        return Ok((
                            accounts,
                            "Scale-down held: survivor quota or pending requests",
                        ));
                    }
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

pub async fn run_cycle(
    client: &RouterClient,
    journal: &Journal,
    cfg: &Config,
    retirement: Option<&[String]>,
) -> Result<Observation, CycleError> {
    let mut accounts = client.inventory().await?;
    let finish = |accounts: Vec<Account>, reason| Observation {
        active: accounts
            .into_iter()
            .filter(|a| a.active)
            .map(|a| a.id)
            .collect(),
        checked_at: now_ms(),
        reason,
    };
    let active_count = accounts.iter().filter(|a| a.active).count();
    let retire_authorized = cfg.target == 2
        && active_count == 3
        && retirement.is_some_and(|ids| {
            ids.len() == active_count
                && accounts
                    .iter()
                    .filter(|a| a.active)
                    .all(|a| ids.contains(&a.id))
        });
    if let Some(intent) = journal.intent()? {
        // A restart loses the operator's pool authorization, not the duty to read back.
        if intent.new.is_none()
            && !retire_authorized
            && intent.old.as_deref().and_then(|id| state(&accounts, id)) == Some(true)
        {
            journal.finish()?;
            return Ok(finish(
                accounts,
                "Scale-down cancelled; confirm the current accounts",
            ));
        }
        let (accounts, reason) = reconcile(client, journal, cfg, &intent, accounts).await?;
        return Ok(finish(accounts, reason));
    }
    if !cfg.enabled {
        for account in accounts.iter().filter(|a| !a.active) {
            if journal.threshold(&account.id)?.is_some() {
                journal.clear_threshold(&account.id)?;
                if journal.boosted_id()?.as_ref() == Some(&account.id) {
                    journal.set_boosted_id(None)?;
                }
            }
        }
        return Ok(finish(accounts, "Rotation is off"));
    }
    if active_count > 3 {
        return Ok(finish(
            accounts,
            "Unexpected active accounts; reconcile manually",
        ));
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
        read_quotas(client, &mut accounts, false).await;
        decision = plan(&accounts, true);
    }
    let (old, new, boosted) = match decision {
        Decision::Fill(id) => (None, Some(id), cfg.target == 3 && active_count == 2),
        Decision::Replace { old, new } => (Some(old), Some(new), false),
        Decision::Retire(id) => (Some(id), None, false),
        Decision::Keep => return Ok(finish(accounts, "No Codex update needed")),
        Decision::Hold(reason) => return Ok(finish(accounts, reason)),
        Decision::ReadStandbys => return Ok(finish(accounts, "No eligible Codex standby")),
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
    Ok(finish(accounts, reason))
}
