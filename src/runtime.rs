use crate::{
    engine::run_cycle,
    journal::{Config, Journal},
    router::{RouterClient, validate_url},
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
    pub stale: bool,
    pub reason: &'static str,
    pub strategy: Option<String>,
}

pub enum Command {
    Rotation(bool),
    Target(u8, Vec<String>),
    Interval(u64),
    Startup(bool),
    Link(PathBuf),
    Reload,
}

pub struct Runtime {
    journal: Journal,
    data: PathBuf,
    client: Option<RouterClient>,
    status: Status,
    retire: Option<Vec<String>>,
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
                config,
                ..Default::default()
            },
            retire: None,
        })
    }
    fn connect(&mut self, file: Option<PathBuf>) -> Result<(), &'static str> {
        let credentials = match &file {
            Some(path) => Credentials::file(path)?,
            None => Credentials::load(&self.data)?,
        };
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
        if let Some(path) = file {
            let link = self.data.join("router.env.path");
            let temp = link.with_extension("tmp");
            fs::write(&temp, path.to_str().ok_or("Unsupported path")?)
                .and_then(|_| fs::rename(temp, link))
                .map_err(|_| "Cannot save .env link")?;
        }
        self.retire = None;
        self.client = Some(client);
        self.status = Status {
            config,
            connected: true,
            reason: "Checking 9Router",
            ..Default::default()
        };
        Ok(())
    }
    fn apply(&mut self, action: Command) -> Result<(), &'static str> {
        let mut config = self.status.config.clone();
        let mut retire = None;
        match action {
            Command::Link(path) => return self.connect(Some(path)),
            Command::Reload => return self.connect(None),
            Command::Rotation(on) => {
                if on && self.client.is_none() {
                    return Err("Link .env first");
                };
                config.enabled = on
            }
            Command::Interval(seconds) if (15..=3600).contains(&seconds) => {
                config.interval = seconds
            }
            Command::Startup(on) => config.autostart = on,
            Command::Target(target @ (2 | 3), ids) => {
                if self
                    .journal
                    .intent()
                    .map_err(|_| "Journal unavailable")?
                    .is_some()
                {
                    return Err("Handoff pending");
                }
                if target == 2 && self.status.active.len() == 3 {
                    if !config.enabled || ids != self.status.active {
                        return Err("Enable rotation and confirm current accounts");
                    }
                    retire = Some(ids);
                }
                config.target = target;
            }
            _ => return Err("Invalid setting"),
        }
        self.journal
            .save_config(&config)
            .map_err(|_| "Settings not saved")?;
        self.status.config = config;
        self.retire = retire;
        Ok(())
    }
    pub async fn run(
        mut self,
        mut commands: mpsc::UnboundedReceiver<Command>,
        publish: impl Fn(&Status),
    ) {
        if let Err(e) = self.connect(None) {
            self.status.reason = e;
        }
        publish(&self.status);
        let mut check = Instant::now();
        let mut usage = check;
        loop {
            tokio::select! {biased;
                action=commands.recv()=>{
                    let Some(action)=action else {break};
                    let reconnect=matches!(action,Command::Link(_)|Command::Reload);
                    let refresh=matches!(action,Command::Rotation(_)|Command::Target(..));
                    match self.apply(action){
                        Err(e)=>{if reconnect {self.client=None;self.status=Status{config:self.journal.config().unwrap_or_default(),..Default::default()};}self.status.reason=e;},
                        Ok(())=>{if reconnect{usage=Instant::now();}check=if refresh||reconnect{Instant::now()}else{Instant::now()+Duration::from_secs(self.status.config.interval)};}
                    }
                }
                _=sleep_until(check),if self.client.is_some()=>{
                    let client=self.client.as_ref().unwrap();
                    match run_cycle(client,&self.journal,&self.status.config,self.retire.as_deref()).await{
                        Ok(obs)=>{if self.retire.as_ref().is_some_and(|ids|ids!=&obs.active){self.retire=None;}
                            self.status.observed=true;self.status.active=obs.active;self.status.reason=obs.reason;},
                        Err(_)=>self.status.reason="9Router or storage unavailable; slots may be stale",
                    }
                    check=Instant::now()+Duration::from_secs(self.status.config.interval);
                }
                _=sleep_until(usage),if self.client.is_some()=>{
                    let client=self.client.as_ref().unwrap();
                    match client.usage().await { Ok(sample)=>{self.status.tokens=sample.tokens;self.status.rpm=sample.rpm;self.status.stale=false;},Err(_)=>self.status.stale=true }
                    self.status.strategy=client.strategy().await.ok().flatten();
                    usage=Instant::now()+Duration::from_secs(60);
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
        for host in ["one", "two"] {
            fs::write(
                &path,
                format!(
                    "NINEROUTER_URL=https://{host}.example.org\nNINEROUTER_PASSWORD='test # only'\n"
                ),
            )
            .unwrap();
            rt.apply(Command::Link(path.clone())).unwrap();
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
