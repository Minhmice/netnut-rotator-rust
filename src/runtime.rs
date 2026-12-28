use crate::{
    engine::{AccountView, Pool, now_ms},
    journal::{Activity, Config, Journal},
    rotation::Quota,
    router::{RouterClient, validate_url},
    scaling::Demand,
};
use std::{
    env, fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::{
    sync::mpsc,
    time::{Instant, sleep_until},
};

pub struct Credentials {
    url: String,
    password: String,
}

impl Credentials {
    fn pair(url: Option<String>, password: Option<String>) -> Result<Self, &'static str> {
        let url = validate_url(&url.unwrap_or_default())
            .map_err(|_| "Invalid NINEROUTER_URL; remote routers require HTTPS")?;
        let password = password
            .filter(|s| !s.is_empty())
            .ok_or("Missing NINEROUTER_PASSWORD")?;
        Ok(Self { url, password })
    }
    pub fn file(path: &Path) -> Result<Self, &'static str> {
        let mut url = None;
        let mut password = None;
        for entry in dotenvy::from_path_iter(path).map_err(|_| "Cannot open linked .env")? {
            let (key, value) = entry.map_err(|_| "Cannot parse linked .env")?;
            match key.as_str() {
                "NINEROUTER_URL" => url = Some(value),
                "NINEROUTER_PASSWORD" => password = Some(value),
                _ => {}
            }
        }
        Self::pair(url, password)
    }
    pub fn load(data: &Path) -> Result<Self, &'static str> {
        if let Some(file) = env::var_os("NETNUT_ENV_FILE") {
            return Self::file(Path::new(&file));
        }
        let link = data.join("router.env.path");
        if link.exists() {
            let path = fs::read_to_string(link).map_err(|_| "Cannot read .env link")?;
            return Self::file(Path::new(path.trim()));
        }
        let url = env::var("NINEROUTER_URL").ok();
        let password = env::var("NINEROUTER_PASSWORD").ok();
        if url.is_some() || password.is_some() {
            return Self::pair(url, password);
        }
        Self::file(&data.join(".env"))
    }
}

#[derive(Clone, Default)]
pub struct Status {
    pub mask: u8,
    pub reserve_min: u8,
    pub weekly_estimates: Arc<std::collections::HashMap<String, (u64, &'static str)>>,
    pub preview: String,
    pub preview_accounts: (Option<String>, Option<String>),
    pub handoff: String,
    pub ranks: Arc<std::collections::HashMap<String, i8>>,
    pub estimates: Arc<std::collections::HashMap<String, u64>>,
    pub timeline: Arc<[crate::journal::Event]>,
    pub scale: &'static str,
    pub config: Config,
    pub connected: bool,
    pub observed: bool,
    pub active: Vec<String>,
    pub tokens: Option<u64>,
    pub codex_tokens: Option<u64>,
    pub accounts: Arc<[AccountView]>,
    pub blocked: Arc<std::collections::HashSet<String>>,
    pub account_notice: &'static str,
    pub switching: bool,
    pub pending: Option<u64>,
    pub activity: Arc<Activity>,
    pub history_error: bool,
    pub checking: bool,
    pub rpm: Option<u64>,
    pub codex_rpm: Option<u64>,
    pub desired: u8,
    pub quotas: Vec<(String, Quota)>,
    pub updated_at: Option<u64>,
    pub stale: bool,
    pub reason: &'static str,
    pub strategy: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct DisableRequest {
    account: String,
    router: String,
    active: Vec<String>,
    inventory: Vec<String>,
    pub healthy_after: usize,
    pub reserves: usize,
    pub enabled: bool,
}

impl Status {
    pub fn pool_counts(&self) -> (usize, usize) {
        let mut healthy = 0;
        let mut reserves = 0;
        for account in self.accounts.iter() {
            if account.active {
                healthy += usize::from(account.healthy() && account.fresh(self.config.interval));
            } else if account.ready
                && account.fresh(self.config.standby_interval)
                && !self.blocked.contains(&account.id)
            {
                reserves += 1;
            }
        }
        (healthy, reserves)
    }

    // The native confirmation owns this value. It cannot be constructed or replayed by JS.
    pub fn disable_request(&self, id: &str) -> Option<DisableRequest> {
        if !self.observed || self.stale || self.switching || !self.active.iter().any(|a| a == id) {
            return None;
        }
        let account = self.accounts.iter().find(|a| a.id == id && a.active)?;
        let (healthy, reserves) = self.pool_counts();
        Some(DisableRequest {
            account: id.to_owned(),
            router: self.config.url.clone(),
            active: self.active.clone(),
            inventory: self.accounts.iter().map(|a| a.id.clone()).collect(),
            healthy_after: healthy.saturating_sub(usize::from(
                account.healthy() && account.fresh(self.config.interval),
            )),
            reserves,
            enabled: self.config.enabled,
        })
    }
}

pub enum Command {
    Priority(String, i8),
    Reserve(u8),
    Disable(DisableRequest),
    StopForUpdate(Box<dyn FnOnce(bool) + Send>),
    Alert(u8, bool),
    Rotation(bool),
    Target(u8, Vec<String>),
    Interval(u64),
    Startup(bool),
    Refresh,
    Auto(bool),
    Minimum(u8),
    Maximum(u8),
    Rpm(u64),
    StandbyInterval(u64),
    Account(String, bool),
    QuotaHistory {
        router: String,
        account: String,
        days: u8,
        reply: Box<dyn FnOnce(Option<crate::journal::QuotaHistory>) + Send>,
    },
}

enum NextCheck {
    Scheduled,
    ContinueHandoff,
    AfterStandbys,
}

pub struct Runtime {
    forecast: crate::forecast::Forecast,
    journal: Journal,
    data: PathBuf,
    client: Option<RouterClient>,
    status: Status,
    retire: Option<Vec<String>>,
    demand: Demand,
    pool: Pool,
    last_usage: Option<Instant>,
    pending_by_account: Option<std::collections::HashMap<String, u64>>,
}
impl Runtime {
    pub fn open(data: &Path) -> rusqlite::Result<Self> {
        let journal = Journal::open(&data.join("state.sqlite3"))?;
        let config = journal.config()?;
        let mask = journal.alert_mask()?;
        let reserve_min = journal.reserve_min()?;
        Ok(Self {
            journal,
            data: data.into(),
            client: None,
            status: Status {
                mask,
                reserve_min,
                desired: config.target,
                config,
                ..Default::default()
            },
            retire: None,
            demand: Demand::default(),
            forecast: Default::default(),
            pool: Pool::default(),
            last_usage: None,
            pending_by_account: None,
        })
    }
    fn connect(&mut self) -> Result<(), &'static str> {
        let credentials = Credentials::load(&self.data)?;
        let mut client = RouterClient::new(&credentials.url, &credentials.password)
            .map_err(|_| "Cannot initialize 9Router")?;
        let switched = self.status.config.url != credentials.url;
        let mut config = self.status.config.clone();
        if switched {
            config.url = credentials.url;
            config.enabled = false;
            self.journal
                .save_config(&config)
                .map_err(|_| "Router change blocked: check pending handoff or storage")?;
        }
        self.retire = None;
        self.demand = Demand::default();
        self.pool = Pool::default();
        self.forecast = Default::default();
        self.last_usage = None;
        self.pending_by_account = None;
        client.capture_quotas();
        self.client = Some(client);
        self.status = Status {
            mask: self.status.mask,
            reserve_min: self.status.reserve_min,
            desired: config.target,
            config,
            connected: true,
            reason: "Checking 9Router",
            ..Default::default()
        };
        Ok(())
    }
    fn apply(&mut self, action: Command) -> Result<(), &'static str> {
        if let Command::Reserve(min @ 1..=8) = action {
            self.journal
                .set_reserve_min(min)
                .map_err(|_| "Reserve threshold not saved")?;
            self.status.reserve_min = min;
            return Ok(());
        }
        if let Command::Alert(bit @ (1 | 2 | 4 | 8), on) = action {
            let mask = if on {
                self.status.mask | bit
            } else {
                self.status.mask & !bit
            };
            self.journal
                .set_alert_mask(mask)
                .map_err(|_| "Notification preference not saved")?;
            self.status.mask = mask;
            return Ok(());
        }
        if let Command::Priority(ref id, rank) = action {
            if !self.status.observed || !self.status.accounts.iter().any(|a| a.id == *id) {
                return Err("Refresh accounts before changing priority");
            }
            self.journal
                .set_priority(&self.status.config.url, id, rank)
                .map_err(|_| "Priority not saved")?;
            let ranks = Arc::make_mut(&mut self.status.ranks);
            if rank == 0 {
                ranks.remove(id);
            } else {
                ranks.insert(id.clone(), rank);
            }
            self.status.account_notice = "Priority saved";
            return Ok(());
        }
        if matches!(action, Command::Refresh) {
            if self.client.is_none() {
                self.connect()?;
            }
            return Ok(());
        }
        let mut cfg = self.status.config.clone();
        let mut retire = self.retire.clone();
        let scaling = matches!(
            action,
            Command::Minimum(_)
                | Command::Maximum(_)
                | Command::Auto(_)
                | Command::Rpm(_)
                | Command::Target(..)
        );
        if scaling
            && self
                .journal
                .intent()
                .map_err(|_| "Storage unavailable")?
                .is_some()
        {
            return Err("Finish pending handoff first");
        }
        match action {
            Command::Rotation(on) => {
                if on && self.client.is_none() {
                    return Err("Check router environment");
                }
                cfg.enabled = on;
                retire = None;
            }
            Command::Auto(on) => {
                if !on && self.status.observed {
                    cfg.target = self.status.active.len().clamp(2, 8) as u8;
                }
                cfg.auto = on;
                retire = None;
            }
            Command::Minimum(n) if (2..=cfg.max_slots).contains(&n) => cfg.min_slots = n,
            Command::Maximum(n) if (cfg.min_slots..=8).contains(&n) => cfg.max_slots = n,
            Command::Rpm(n) if (1..=1000).contains(&n) => cfg.rpm_per_slot = n,
            Command::Interval(n) if (15..=3600).contains(&n) => cfg.interval = n,
            Command::StandbyInterval(n) if (60..=86400).contains(&n) => cfg.standby_interval = n,
            Command::Startup(on) => cfg.autostart = on,
            Command::Target(n @ 2..=8, ids) => {
                retire = None;
                if self.status.active.len() > usize::from(n) {
                    if ids != self.status.active {
                        return Err("Accounts changed · confirm again");
                    }
                    retire = Some(ids);
                }
                cfg.target = n;
                cfg.auto = false;
            }
            _ => return Err("Invalid setting"),
        }
        self.journal
            .save_config(&cfg)
            .map_err(|_| "Settings not saved")?;
        if scaling || cfg.enabled != self.status.config.enabled {
            self.demand.reset_window();
            self.status.desired = if cfg.auto && self.status.observed {
                self.status.active.len().clamp(2, 8) as u8
            } else {
                cfg.target
            };
        }
        self.status.config = cfg;
        self.retire = retire;
        Ok(())
    }

    fn save_quota_history(&mut self) {
        if let Some(client) = &mut self.client {
            let readings = client.take_readings();
            if self
                .journal
                .record_quotas(&self.status.config.url, &readings, now_ms() / 1000)
                .is_err()
            {
                self.status.history_error = true;
            }
        }
    }

    fn update_accounts(&mut self) {
        match self.journal.disabled(&self.status.config.url) {
            Ok(ids) => self.status.blocked = Arc::new(ids),
            Err(_) => {
                self.status.observed = false;
                self.status.account_notice = "Cannot read account preferences";
                return;
            }
        }
        let accounts = self.pool.account_views(self.status.config.standby_interval);
        let now = now_ms() / 1000;
        self.forecast.set_interval(self.status.config.interval);
        let mut estimates = self.forecast.update(&accounts, now);
        for seconds in estimates.values_mut() {
            *seconds = seconds.saturating_add(now);
        }
        self.status.estimates = Arc::new(estimates);
        self.status.weekly_estimates = Arc::new(self.forecast.weekly_estimates());
        self.status.preview = self.pool.preview().to_owned();
        let (old, new) = self.pool.preview_accounts();
        self.status.preview_accounts = (old.map(str::to_owned), new.map(str::to_owned));
        match self.journal.priorities(&self.status.config.url) {
            Ok(ranks) => self.status.ranks = Arc::new(ranks),
            Err(_) => self.status.account_notice = "Could not read priorities",
        }
        self.status.accounts = accounts.into();
        self.update_pending();
    }

    fn update_pending(&mut self) {
        let s = &mut self.status;
        s.pending = self
            .pending_by_account
            .as_ref()
            .filter(|_| s.observed)
            .and_then(|counts| {
                s.accounts.iter().try_fold(0u64, |sum, a| {
                    sum.checked_add(counts.get(&a.id).copied().unwrap_or(0))
                })
            });
    }

    async fn measure(&mut self) -> bool {
        let client = self.client.as_ref().unwrap();
        let now = Instant::now();
        let sample = client.usage().await.ok();
        let s = &mut self.status;
        s.codex_rpm = self
            .demand
            .sample(now, sample.as_ref().and_then(|v| v.codex_requests));
        s.stale = sample.is_none();
        self.pending_by_account = None;
        if let Some(sample) = sample {
            s.tokens = sample.tokens;
            s.codex_tokens = sample.codex_tokens;
            s.rpm = sample.rpm;
            self.pending_by_account = sample.pending;
        }
        // The initial sample has no rate. Do not erase an existing point after a restart.
        let at = now_ms() / 1000;
        let pruned = self.journal.prune_events(at);
        let record = if self.last_usage.is_some() || s.codex_rpm.is_some() {
            self.journal.record_rpm(at, s.codex_rpm)
        } else {
            Ok(())
        };
        s.history_error = record.is_err() || pruned.is_err();
        if s.timeline
            .last()
            .is_some_and(|e| e.at < at.saturating_sub(604800))
        {
            s.timeline = s
                .timeline
                .iter()
                .filter(|e| e.at >= at.saturating_sub(604800))
                .cloned()
                .collect();
        }
        match self.journal.activity(at) {
            Ok(activity) => s.activity = Arc::new(activity),
            Err(_) => s.history_error = true,
        }
        self.update_pending();
        let s = &mut self.status;
        self.last_usage = s.codex_rpm.map(|_| now);
        if !s.config.auto
            || !s.config.enabled
            || !s.observed
            || !self.journal.intent().is_ok_and(|i| i.is_none())
        {
            self.demand.reset_window();
            return false;
        }
        let current = s.active.len().clamp(2, 8) as u8;
        let Some(rpm) = s.codex_rpm else {
            s.desired = current;
            s.scale = "Waiting for RPM";
            return false;
        };
        let (next, why) = self
            .demand
            .adaptive_target(&s.config, current, rpm, s.pending);
        s.scale = match why {
            "queue-growing" => "Queue growing",
            "minimum-slots" => "Minimum slots",
            "rpm-up" => "High RPM",
            "rpm-down" => "Low RPM",
            "queue-pressure" => "Pending requests",
            _ => "Stable load",
        };
        s.desired = next;
        next != current || s.active.len() < usize::from(s.config.min_slots)
    }

    async fn check(&mut self) -> NextCheck {
        let s = &mut self.status;
        let mut cfg = s.config.clone();
        let usable = self
            .last_usage
            .is_some_and(|t| t.elapsed() < Duration::from_secs(90));
        if cfg.auto {
            if !s.observed || !usable {
                s.desired = if s.observed {
                    s.active.len().clamp(2, 8) as u8
                } else {
                    cfg.min_slots
                };
            }
            cfg.target = s.desired;
        }
        let client = self.client.as_ref().unwrap();
        self.pool.scale_reason = if cfg.auto && usable {
            s.scale
        } else if cfg.auto {
            "Auto target"
        } else {
            "Manual target"
        };
        let retire = if cfg.auto {
            (usable && s.observed).then_some(s.active.as_slice())
        } else {
            self.retire.as_deref()
        };
        match self
            .pool
            .run_cycle(client, &self.journal, &cfg, retire)
            .await
        {
            Ok(obs) => {
                if cfg.auto && !s.observed {
                    s.desired = obs.active.len().clamp(2, 8) as u8;
                }
                if let Some(ids) = &mut self.retire
                    && ids != &obs.active
                {
                    if obs.changed
                        && ids.len() == obs.active.len() + 1
                        && obs.active.iter().all(|id| ids.contains(id))
                        && obs.active.len() > usize::from(cfg.target)
                    {
                        *ids = obs.active.clone();
                    } else {
                        self.retire = None;
                    }
                }
                let at = obs.checked_at / 1000;
                if s.observed
                    && (s.active.len() != obs.active.len()
                        || s.active.iter().any(|id| !obs.active.contains(id)))
                {
                    match self
                        .journal
                        .record_change(at, s.active.len(), obs.active.len())
                        .and_then(|_| self.journal.activity(at))
                    {
                        Ok(activity) => s.activity = Arc::new(activity),
                        Err(_) => s.history_error = true,
                    }
                }
                s.observed = true;
                s.updated_at = Some(at);

                if obs.changed || s.timeline.is_empty() || s.active != obs.active {
                    match self.journal.events(at) {
                        Ok(rows) => s.timeline = rows.into(),
                        Err(_) => s.history_error = true,
                    }
                }
                s.active = obs.active;
                s.quotas = obs.quotas;
                s.reason = obs.reason;
                if obs.needs_standbys {
                    NextCheck::AfterStandbys
                } else if obs.changed
                    && (s.active.len() < usize::from(cfg.target) || self.retire.is_some())
                {
                    NextCheck::ContinueHandoff
                } else {
                    NextCheck::Scheduled
                }
            }
            Err(_) => {
                s.reason = "9Router or storage unavailable · slots may be stale";
                s.observed = false;
                s.pending = None;
                self.retire = None;
                self.demand.reset_window();
                NextCheck::Scheduled
            }
        }
    }

    pub async fn run(
        mut self,
        mut commands: mpsc::UnboundedReceiver<Command>,
        publish: impl Fn(&Status),
    ) {
        if let Err(e) = self.connect() {
            self.status.reason = e;
        }
        publish(&self.status);
        // No catch-up bursts on resume; deadlines are measured from each real attempt.
        let mut check = Instant::now();
        let mut usage = check;
        let mut standby = check;
        let mut resume_after_scan = false;
        let mut refresh_pending = false;
        loop {
            let connected = self.client.is_some();
            tokio::select! {biased;
                action=commands.recv()=>{
                    let Some(action)=action else {break};
                    if let Command::QuotaHistory { router, account, days, reply } = action {
                        reply(if router == self.status.config.url && matches!(days, 1 | 7 | 30) {
                            self.journal.quota_history(&router, &account, days, now_ms() / 1000).ok()
                        } else { None });
                        continue;
                    }
                    if let Command::StopForUpdate(reply)=action {
                        let safe=matches!(self.journal.intent(),Ok(None)) && !self.status.switching;
                        reply(safe);
                        if safe {break;}
                        continue;
                    }
                    if matches!(action,Command::Refresh) && refresh_pending {continue;}
                    if matches!(action, Command::Account(..) | Command::Disable(_)) {
                        let (id,on,expected)=match action {
                            Command::Disable(request) => {
                                if self.status.disable_request(&request.account).as_ref()!=Some(&request) {
                                    self.status.account_notice="Accounts changed · confirm again";
                                    publish(&self.status);
                                    continue;
                                }
                                (request.account,false,Some((request.active,request.inventory)))
                            }
                            Command::Account(id,on)=>(id,on,None),
                            _=>unreachable!(),
                        };
                        self.status.switching=true;
                        self.status.account_notice="Updating account…";
                        publish(&self.status);
                        let result = match &self.client {
                            Some(client) if self.status.observed && !self.status.stale => match expected {
                                Some((ids,inventory))=>crate::engine::manual_account_checked(client,&self.journal,&self.status.config,&id,on,&ids,&inventory).await,
                                None=>crate::engine::manual_account(client,&self.journal,&self.status.config,&id,on).await,
                            },
                            _=> Err("Refresh accounts before changing them"),
                        };
                        self.save_quota_history();
                        self.status.switching=false;
                        if result.is_ok(){
                            let at=now_ms()/1000;
                            match self.journal.record_event(at,if on {"Enabled"} else {"Disabled"},Some(&id),"Manual").and_then(|_| self.journal.events(at)) {
                                Ok(rows)=>self.status.timeline=rows.into(), Err(_)=>self.status.history_error=true,
                            }
                        }
                        self.status.account_notice=match result {Ok(()) if on=>"Account enabled", Ok(())=>"Off until you enable it · Waiting",Err(e)=>e};
                        self.status.checking=connected;
                        refresh_pending=connected;
                        check=Instant::now();
                        publish(&self.status);
                        continue;
                    }
                    self.status.account_notice="";
                    let refresh=matches!(action,Command::Refresh|Command::Rotation(_)|Command::Target(..)|Command::Auto(_));
                    let reschedule=matches!(action,Command::Interval(_));
                    let scan=matches!(action,Command::StandbyInterval(_));
                    match self.apply(action){
                        Err(e)=>{self.status.reason=e;self.status.account_notice=e;},
                        Ok(())=>{
                            if refresh && self.client.is_some(){check=Instant::now();refresh_pending=true;self.status.checking=true;}
                            if reschedule && !refresh_pending {check=Instant::now()+Duration::from_secs(self.status.config.interval);}
                            if scan{standby=Instant::now();}
                        }
                    }
                }
                _=sleep_until(usage),if connected=>{
                    usage=Instant::now()+Duration::from_secs(60);
                    if self.measure().await {check=Instant::now();}
                }
                _=sleep_until(check),if connected=>{
                    refresh_pending = false;
                    let next = self.check().await;
                    self.status.handoff=match self.journal.intent() {
                        Ok(Some(_))=>{
                            let age=self.journal.intent_started_at().ok().flatten().map_or_else(||"age unknown".to_owned(), |at|format!("{}s",(now_ms()/1000).saturating_sub(at)));
                            format!("{} · {}",self.status.reason,age)
                        },
                        Ok(None)=>String::new(),
                        Err(_)=>"Handoff state unavailable".to_owned(),
                    };
                    self.save_quota_history();
                    self.status.checking = false;
                    if self.status.observed { self.update_accounts(); }
                    resume_after_scan = matches!(next, NextCheck::AfterStandbys);
                    check = Instant::now() + Duration::from_secs(match next {
                        NextCheck::ContinueHandoff => 2,
                        _ => self.status.config.interval,
                    });
                    if resume_after_scan {
                        standby = Instant::now();
                    } else if matches!(next, NextCheck::Scheduled) {
                        publish(&self.status);
                        let strategy = self.client.as_ref().unwrap().strategy().await.ok().flatten();
                        if strategy == self.status.strategy { continue; }
                        self.status.strategy = strategy;
                    }
                }
                _=sleep_until(standby),if connected=>{
                    let seconds = self.status.config.standby_interval;
                    let more = self.pool.refresh_standby_batch(self.client.as_ref().unwrap(), seconds).await;
                    self.save_quota_history();
                    if !more {
                        standby = Instant::now() + Duration::from_secs(seconds);
                        if self.status.observed {
                            self.update_accounts();
                            publish(&self.status);
                        }
                        if resume_after_scan {
                            check = Instant::now();
                        }
                    }
                    continue;
                }
            }
            publish(&self.status);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn confirmation_expires_on_router_or_active_change() {
        let mut s = Status {
            observed: true,
            active: vec!["a".into()],
            ..Default::default()
        };
        s.config.url = "https://a.invalid".into();
        s.accounts = vec![AccountView {
            id: "a".into(),
            active: true,
            ready: false,
            quota: Quota::Unknown,
            threshold: None,
            checked_at: None,
        }]
        .into();
        let request = s.disable_request("a").unwrap();
        s.config.url = "https://b.invalid".into();
        assert_ne!(Some(&request), s.disable_request("a").as_ref());
        s.active.clear();
        assert!(s.disable_request("a").is_none());
    }

    #[test]
    fn changing_link_disables_rotation_and_does_not_store_password() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fixture.env");
        let mut rt = Runtime::open(dir.path()).unwrap();
        fs::write(dir.path().join("router.env.path"), path.to_str().unwrap()).unwrap();
        for host in ["one", "two"] {
            fs::write(
                &path,
                format!(
                    "NINEROUTER_URL=https://{host}.example.org\nNINEROUTER_PASSWORD='test # only'\n"
                ),
            )
            .unwrap();
            rt.connect().unwrap();
            assert_eq!(rt.status.config.url, format!("https://{host}.example.org"));
            assert!(!rt.status.config.enabled);
            assert_eq!(Credentials::file(&path).unwrap().password, "test # only");
            rt.apply(Command::Rotation(true)).unwrap();
        }
        assert_eq!(
            fs::read_to_string(dir.path().join("router.env.path")).unwrap(),
            path.to_str().unwrap()
        );
        fs::write(&path, "NINEROUTER_URL=https://other.example.org").unwrap();
        assert!(Credentials::file(&path).is_err());
        assert!(
            Credentials::pair(Some("http://remote.example.org".into()), Some("x".into())).is_err()
        );
    }
}
