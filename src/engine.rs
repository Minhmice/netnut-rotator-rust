use std::collections::HashMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::time::Instant;

use futures_util::{StreamExt, stream};

use crate::journal::{Config, Intent, Journal};
use crate::rotation::{Account, Decision, DecisionInput, Quota, decide_ranked};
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
    pub needs_standbys: bool,
    pub reason: &'static str,
}

#[derive(Clone, Debug)]
pub struct AccountView {
    pub id: String,
    pub active: bool,
    pub quota: Quota,
    pub ready: bool,
    pub threshold: Option<u8>,
    pub checked_at: Option<u64>,
}

#[derive(Clone, Copy)]
struct QuotaSample {
    at: Instant,
    checked_at: u64,
    quota: Quota,
}

impl QuotaSample {
    fn new(quota: Quota) -> Self {
        Self {
            at: Instant::now(),
            checked_at: now_ms() / 1000,
            quota,
        }
    }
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

async fn read_active_quotas(
    client: &RouterClient,
    accounts: &mut [Account],
    samples: &mut HashMap<String, QuotaSample>,
) {
    let mut reads = stream::iter(accounts.iter_mut().filter(|account| account.active))
        .map(|account| async {
            account.quota = client.quota(&account.id).await;
            (account.id.clone(), QuotaSample::new(account.quota))
        })
        .buffer_unordered(4);
    while let Some((id, sample)) = reads.next().await {
        samples.insert(id, sample);
    }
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

pub async fn manual_account(
    client: &RouterClient,
    journal: &Journal,
    cfg: &Config,
    id: &str,
    on: bool,
) -> Result<(), &'static str> {
    let storage = "Cannot save account preference";
    let offline = "Cannot verify account · refresh before retrying";
    if journal.intent().map_err(|_| storage)?.is_some() {
        return Err("Rotation in progress · retry shortly");
    }
    let accounts = client.inventory().await.map_err(|_| offline)?;
    let active = state(&accounts, id).ok_or("Account no longer available")?;
    if on && !active {
        let limit = if cfg.auto { cfg.max_slots } else { cfg.target };
        if accounts.iter().filter(|a| a.active).count() >= usize::from(limit) {
            return Err("Slot limit reached · turn another account off first");
        }
        if !eligible(client.quota(id).await) {
            return Err("Verified session quota above 20% required");
        }
    }
    if !on {
        if active && !idle(client, id).await.map_err(|_| offline)? {
            return Err("Account busy or pending requests unknown");
        }
        journal.block(&cfg.url, id, true).map_err(|_| storage)?;
    }
    if active != on {
        // A lost response can follow a successful write. Trust inventory, never replay blindly.
        let _ = client.set_active(id, on).await;
        let after = client.inventory().await.map_err(|_| offline)?;
        if state(&after, id) != Some(on) {
            return Err("9Router did not confirm the change");
        }
    }
    if on {
        journal.block(&cfg.url, id, false).map_err(|_| storage)?;
    } else {
        journal.clear_threshold(id).map_err(|_| storage)?;
    }
    Ok(())
}

async fn reconcile(
    client: &RouterClient,
    journal: &Journal,
    cfg: &Config,
    intent: &Intent,
    cause: &str,
    mut accounts: Vec<Account>,
    samples: &mut HashMap<String, QuotaSample>,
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
                samples.insert(successor.to_owned(), QuotaSample::new(fresh));
                if !eligible(fresh) {
                    journal.finish()?;
                    return Ok((accounts, "Standby not ready · kept current accounts"));
                }
                read_active_quotas(client, &mut accounts, samples).await;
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
                    let quota = client.quota(id).await;
                    samples.insert(id.to_owned(), QuotaSample::new(quota));
                    quota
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
                    read_active_quotas(client, &mut accounts, samples).await;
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
                journal.complete(intent, now_ms() / 1000, cause)?;
                return Ok((accounts, "Confirmed Codex update"));
            }
            Flow::Hold => return Ok((accounts, "Codex update awaiting confirmed readback")),
        }
    }
}

#[derive(Default)]
pub struct Pool {
    pub(crate) scale_reason: &'static str,
    standby: HashMap<String, Option<QuotaSample>>,
    active: Vec<AccountView>,
    readback_standby: HashMap<String, QuotaSample>,
}

impl Pool {
    pub fn account_views(&self, standby_interval: u64) -> Vec<AccountView> {
        let ttl = Duration::from_secs(standby_interval);
        let now = now_ms() / 1000;
        let mut views = Vec::with_capacity(self.active.len() + self.standby.len());
        views.extend(self.active.iter().cloned());
        let standby_start = views.len();
        views.extend(self.standby.iter().map(|(id, cached)| {
            // Readback can be newer than the rotation cache; it is for display only.
            let sample = self.readback_standby.get(id).copied()
                .filter(|readback| cached.is_none_or(|cached| readback.at > cached.at))
                .or(*cached);
            let quota = sample.map_or(Quota::Unknown, |sample| sample.quota);
            let ready = sample.is_some_and(|sample| sample.at.elapsed() < ttl)
                && eligible(quota)
                && !matches!(quota, Quota::Known { reset_at: Some(reset), .. } if reset <= now as i64);
            AccountView {
                id: id.clone(),
                active: false,
                quota,
                ready,
                threshold: None,
                checked_at: sample.map(|sample| sample.checked_at),
            }
        }));
        views[standby_start..].sort_unstable_by(|a, b| a.id.cmp(&b.id));
        views
    }

    /// Returns true when more quotas are due. Yield to commands and timers between batches.
    pub async fn refresh_standby_batch(&mut self, client: &RouterClient, seconds: u64) -> bool {
        let ttl = Duration::from_secs(seconds);
        let mut due = self
            .standby
            .iter_mut()
            .filter(|(_, sample)| sample.is_none_or(|sample| sample.at.elapsed() >= ttl));
        stream::iter(due.by_ref().take(4))
            .for_each_concurrent(4, |(id, sample)| async move {
                let quota = client.quota(id).await;
                *sample = Some(QuotaSample::new(quota));
            })
            .await;
        due.next().is_some()
    }

    fn observe(
        &mut self,
        accounts: Vec<Account>,
        journal: &Journal,
        samples: &HashMap<String, QuotaSample>,
        reason: &'static str,
        changed: bool,
    ) -> Result<Observation, CycleError> {
        let mut roster = Vec::new();
        let mut active = Vec::new();
        let mut quotas = Vec::new();
        let pending = journal.intent()?;
        for a in accounts.iter().filter(|a| a.active) {
            let sample = samples
                .get(&a.id)
                .copied()
                .or_else(|| self.standby.get(&a.id).copied().flatten());
            let quota = sample.map_or(a.quota, |sample| sample.quota);
            let threshold = match a.threshold.or(journal.threshold(&a.id)?) {
                Some(t) => Some(t),
                None => pending
                    .as_ref()
                    .filter(|intent| intent.new.as_ref() == Some(&a.id))
                    .and_then(|intent| intent.threshold),
            };
            quotas.push((a.id.clone(), quota));
            active.push(a.id.clone());
            roster.push(AccountView {
                id: a.id.clone(),
                active: true,
                quota,
                ready: false,
                threshold,
                checked_at: sample.map(|sample| sample.checked_at),
            });
        }
        self.sync_standby(&accounts);
        self.readback_standby
            .retain(|id, _| self.standby.contains_key(id));
        self.readback_standby.extend(
            samples
                .iter()
                .filter(|(id, _)| self.standby.contains_key(*id))
                .map(|(id, sample)| (id.clone(), *sample)),
        );
        self.active = roster;
        Ok(Observation {
            active,
            quotas,
            reason,
            changed,
            needs_standbys: false,
            checked_at: now_ms(),
        })
    }

    fn sync_standby(&mut self, accounts: &[Account]) {
        self.standby = accounts
            .iter()
            .filter(|a| !a.active)
            .map(|a| (a.id.clone(), self.standby.remove(&a.id).flatten()))
            .collect();
    }

    pub async fn run_cycle(
        &mut self,
        client: &RouterClient,
        journal: &Journal,
        cfg: &Config,
        retirement: Option<&[String]>,
    ) -> Result<Observation, CycleError> {
        let mut accounts = client.inventory().await?;
        let disabled = journal.disabled(&cfg.url)?;
        let active_count = accounts.iter().filter(|a| a.active).count();
        // A held target can exceed a newly lowered cap during the downscale window.
        // It authorizes neither refilling lost slots nor retiring accounts early.
        let retirement = retirement.filter(|_| !cfg.auto || cfg.target <= cfg.max_slots);
        let mut held;
        let cfg = if cfg.auto && retirement.is_none() {
            held = cfg.clone();
            held.target = active_count.min(usize::from(cfg.max_slots)) as u8;
            &held
        } else {
            cfg
        };
        self.sync_standby(&accounts);
        let mut samples = HashMap::new();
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
                return self.observe(
                    accounts,
                    journal,
                    &samples,
                    "Capacity restored · waiting for demand",
                    false,
                );
            }
            // A restart loses the operator's pool authorization, not the duty to read back.
            if intent.new.is_none()
                && !retire_authorized
                && intent.old.as_deref().and_then(|id| state(&accounts, id)) == Some(true)
            {
                journal.finish()?;
                return self.observe(
                    accounts,
                    journal,
                    &samples,
                    "Scale-down cancelled; confirm the current accounts",
                    false,
                );
            }
            let (accounts, reason) = reconcile(
                client,
                journal,
                cfg,
                &intent,
                "Handoff confirmed",
                accounts,
                &mut samples,
            )
            .await?;
            return self.observe(
                accounts,
                journal,
                &samples,
                reason,
                journal.intent()?.is_none(),
            );
        }
        if active_count > 8 {
            return self.observe(
                accounts,
                journal,
                &samples,
                "More than 8 active · reconcile manually",
                false,
            );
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
        read_active_quotas(client, &mut accounts, &mut samples).await;
        if !cfg.enabled {
            return self.observe(accounts, journal, &samples, "Rotation is off", false);
        }
        if cfg.auto && retirement.is_none() && active_count < 2 {
            return self.observe(
                accounts,
                journal,
                &samples,
                "Waiting for a fresh Codex RPM sample",
                false,
            );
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
        let ranks = journal.priorities(&cfg.url)?;
        let plan = |accounts: &[Account], standbys_read| {
            decide_ranked(
                &DecisionInput {
                    accounts,
                    target: cfg.target,
                    standbys_read,
                    retire_authorized,
                    boosted_id: boosted.as_deref(),
                    pending: pending.as_ref(),
                },
                &ranks,
            )
        };
        let mut decision = plan(&accounts, false);
        if decision == Decision::ReadStandbys {
            let started = Instant::now();
            if self
                .refresh_standby_batch(client, cfg.standby_interval)
                .await
            {
                let mut obs = self.observe(
                    accounts,
                    journal,
                    &samples,
                    "Checking standby quotas",
                    false,
                )?;
                obs.needs_standbys = true;
                return Ok(obs);
            }
            for a in accounts.iter_mut().filter(|a| !a.active) {
                if disabled.contains(&a.id) {
                    continue;
                }
                if let Some(sample) = self.standby[&a.id] {
                    a.quota = sample.quota;
                }
            }
            loop {
                decision = plan(&accounts, true);
                let id = match &decision {
                    Decision::Fill(id) | Decision::Replace { new: id, .. } => id,
                    _ => break,
                };
                if self.standby[id].is_some_and(|sample| sample.at >= started) {
                    break;
                }
                let quota = client.quota(id).await;
                self.standby
                    .insert(id.clone(), Some(QuotaSample::new(quota)));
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
            Decision::Keep => {
                return self.observe(accounts, journal, &samples, "Quota healthy", false);
            }
            Decision::Hold(reason) => {
                return self.observe(accounts, journal, &samples, reason, false);
            }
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
        let cause = match (&intent.old, &intent.new) {
            (Some(id), Some(_)) => {
                if accounts
                    .iter()
                    .any(|a| a.id == *id && a.quota == Quota::AccountFault)
                {
                    "Auth fault"
                } else {
                    "Low quota"
                }
            }
            _ if self.scale_reason.is_empty() || self.scale_reason == "Stable load" => {
                "Slot target"
            }
            _ => self.scale_reason,
        };
        journal.begin(&intent)?;
        let (accounts, reason) =
            reconcile(client, journal, cfg, &intent, cause, accounts, &mut samples).await?;
        let changed = intent
            .new
            .as_deref()
            .is_some_and(|id| state(&accounts, id) == Some(true))
            || intent
                .old
                .as_deref()
                .is_some_and(|id| state(&accounts, id) == Some(false));
        self.observe(accounts, journal, &samples, reason, changed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roster_only_marks_fresh_eligible_standbys_ready() {
        let mut pool = Pool::default();
        let now = now_ms() / 1000;
        let eligible = Quota::Known {
            percent: 21.0,
            reset_at: None,
        };
        let cases = [
            ("fresh", 0, eligible, true),
            ("stale", 60, eligible, false),
            ("unknown", 0, Quota::Unknown, false),
            (
                "floor",
                0,
                Quota::Known {
                    percent: 20.0,
                    reset_at: None,
                },
                false,
            ),
            (
                "reset",
                0,
                Quota::Known {
                    percent: 50.0,
                    reset_at: Some(now as i64),
                },
                false,
            ),
        ];
        for (id, age, quota, _) in cases {
            pool.standby.insert(
                id.to_owned(),
                Some(QuotaSample {
                    at: Instant::now() - Duration::from_secs(age),
                    checked_at: now - age,
                    quota,
                }),
            );
        }
        pool.standby.insert("unchecked".to_owned(), None);
        let views = pool.account_views(60);
        for (id, age, quota, ready) in cases {
            let view = views.iter().find(|view| view.id == id).unwrap();
            assert_eq!(
                (view.ready, view.quota, view.checked_at),
                (ready, quota, Some(now - age))
            );
        }
        let unchecked = views.iter().find(|view| view.id == "unchecked").unwrap();
        assert_eq!(
            (unchecked.ready, unchecked.quota, unchecked.checked_at),
            (false, Quota::Unknown, None)
        );
    }
}
