use crate::{
    engine::Pool,
    journal::{Config, Journal},
    rotation::Quota,
    router::{RouterClient, validate_url},
    scaling::Demand,
};
use std::{
    env, fs,
    path::{Path, PathBuf},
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
    pub config: Config,
    pub connected: bool,
    pub observed: bool,
    pub active: Vec<String>,
    pub tokens: Option<u64>,
    pub rpm: Option<u64>,
    pub codex_rpm: Option<u64>,
    pub desired: u8,
    pub quotas: Vec<(String, Quota)>,
    pub updated_at: Option<u64>,
    pub stale: bool,
    pub reason: &'static str,
    pub strategy: Option<String>,
}

pub enum Command {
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
}

pub struct Runtime {
    journal: Journal,
    data: PathBuf,
    client: Option<RouterClient>,
    status: Status,
    retire: Option<Vec<String>>,
    demand: Demand,
    pool: Pool,
    last_usage: Option<Instant>,
}
impl Runtime {
    pub fn open(data: &Path) -> rusqlite::Result<Self> {
        let journal = Journal::open(&data.join("state.sqlite3"))?;
        let config = journal.config()?;
        Ok(Self {
            journal,
            data: data.into(),
            client: None,
            status: Status {
                desired: config.target,
                config,
                ..Default::default()
            },
            retire: None,
            demand: Demand::default(),
            pool: Pool::default(),
            last_usage: None,
        })
    }
    fn connect(&mut self) -> Result<(), &'static str> {
        let credentials = Credentials::load(&self.data)?;
        let client = RouterClient::new(&credentials.url, &credentials.password)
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
        self.last_usage = None;
        self.client = Some(client);
        self.status = Status {
            desired: config.target,
            config,
            connected: true,
            reason: "Checking 9Router",
            ..Default::default()
        };
        Ok(())
    }
    fn apply(&mut self, action: Command) -> Result<(), &'static str> {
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

    async fn measure(&mut self) -> bool {
        let client = self.client.as_ref().unwrap();
        let now = Instant::now();
        let sample = client.usage().await.ok();
        let s = &mut self.status;
        s.codex_rpm = self
            .demand
            .sample(now, sample.as_ref().and_then(|v| v.codex_requests));
        s.stale = sample.is_none();
        if let Some(sample) = sample {
            s.tokens = sample.tokens;
            s.rpm = sample.rpm;
        }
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
            return false;
        };
        let next = self.demand.target(&s.config, current, rpm);
        s.desired = next;
        next != current || s.active.len() < usize::from(s.config.min_slots)
    }

    async fn check(&mut self) -> bool {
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
                s.observed = true;
                s.updated_at = Some(obs.checked_at / 1000);
                s.active = obs.active;
                s.quotas = obs.quotas;
                s.reason = obs.reason;
                obs.changed && (s.active.len() < usize::from(cfg.target) || self.retire.is_some())
            }
            Err(_) => {
                s.reason = "9Router or storage unavailable · slots may be stale";
                s.observed = false;
                self.retire = None;
                self.demand.reset_window();
                false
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
        loop {
            let connected = self.client.is_some();
            tokio::select! {biased;
                action=commands.recv()=>{
                    let Some(action)=action else {break};
                    let refresh=matches!(action,Command::Refresh|Command::Rotation(_)|Command::Target(..)|Command::Auto(_));
                    let reschedule=matches!(action,Command::Interval(_));
                    let scan=matches!(action,Command::StandbyInterval(_));
                    match self.apply(action){
                        Err(e)=>self.status.reason=e,
                        Ok(())=>{
                            if refresh{check=Instant::now();}
                            if reschedule{check=Instant::now()+Duration::from_secs(self.status.config.interval);}
                            if scan{standby=Instant::now();}
                        }
                    }
                }
                _=sleep_until(usage),if connected=>{
                    usage=Instant::now()+Duration::from_secs(60);
                    if self.measure().await {check=Instant::now();}
                }
                _=sleep_until(check),if connected=>{
                    let again=self.check().await;
                    check=Instant::now()+Duration::from_secs(if again{2}else{self.status.config.interval});
                    publish(&self.status);
                    if !again{self.status.strategy=self.client.as_ref().unwrap().strategy().await.ok().flatten();}
                }
                _=sleep_until(standby),if connected=>{
                    let seconds=self.status.config.standby_interval;
                    self.pool.refresh_standbys(self.client.as_ref().unwrap(),seconds).await;
                    standby=Instant::now()+Duration::from_secs(seconds);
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
