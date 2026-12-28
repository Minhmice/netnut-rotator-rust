use crate::{
    rotation::{Account, Quota, QuotaWindow},
    usage::UsageSample,
};
use reqwest::{
    Client, Method, Response, StatusCode, Url,
    header::{COOKIE, HeaderValue, SET_COOKIE},
};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{collections::HashMap, net::IpAddr, time::Duration};
use tokio::sync::Mutex;

#[derive(Debug, thiserror::Error)]
pub enum RouterError {
    #[error(
        "Invalid 9Router URL; use HTTPS or loopback HTTP without credentials, query, or fragment"
    )]
    InvalidUrl,
    #[error("9Router dashboard authentication failed")]
    Auth,
    #[error("9Router request failed")]
    Transport,
    #[error("9Router returned HTTP {0}")]
    Status(StatusCode),
    #[error("9Router returned an invalid or incomplete response")]
    InvalidResponse,
    #[error("Current complete Codex inventory does not permit this change")]
    InventoryGuard,
}

pub fn validate_url(input: &str) -> Result<String, RouterError> {
    let url = Url::parse(input.trim()).map_err(|_| RouterError::InvalidUrl)?;
    let host = url.host_str().ok_or(RouterError::InvalidUrl)?;
    let loopback = host.eq_ignore_ascii_case("localhost")
        || host
            .trim_matches(['[', ']'])
            .parse::<IpAddr>()
            .is_ok_and(|ip| ip.is_loopback());
    if !(url.scheme() == "https" || (url.scheme() == "http" && loopback))
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(RouterError::InvalidUrl);
    }
    Ok(url.as_str().trim_end_matches('/').to_owned())
}

pub struct RouterClient {
    http: Client,
    base: Url,
    password: String,
    cookie: Mutex<Option<HeaderValue>>,
    inventory: Mutex<HashMap<String, bool>>,
    readings: std::sync::Mutex<Option<Vec<crate::journal::quota_history::Reading>>>,
}

#[derive(Deserialize)]
struct Connection {
    id: String,
    provider: String,
    #[serde(rename = "isActive")]
    active: bool,
}

#[derive(Deserialize)]
struct InventoryPage {
    connections: Vec<Connection>,
    pagination: Pagination,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Pagination {
    page: usize,
    total: usize,
    total_pages: usize,
}

impl RouterClient {
    pub fn new(url: &str, password: &str) -> Result<Self, RouterError> {
        let base = Url::parse(&validate_url(url)?).map_err(|_| RouterError::InvalidUrl)?;
        let http = Client::builder()
            .timeout(Duration::from_secs(10))
            .pool_max_idle_per_host(4)
            .pool_idle_timeout(Duration::from_secs(65))
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .no_proxy()
            .build()
            .map_err(|_| RouterError::Transport)?;
        Ok(Self {
            http,
            base,
            password: password.to_owned(),
            cookie: Mutex::new(None),
            inventory: Mutex::new(HashMap::new()),
            readings: std::sync::Mutex::new(None),
        })
    }

    fn endpoint(&self, segments: &[&str]) -> Url {
        let mut url = self.base.clone();
        url.path_segments_mut()
            .expect("validated HTTP URL")
            .pop_if_empty()
            .extend(segments);
        url
    }

    async fn session(&self) -> Result<HeaderValue, RouterError> {
        let mut cookie = self.cookie.lock().await;
        if let Some(value) = cookie.as_ref() {
            return Ok(value.clone());
        }
        let response = self
            .http
            .post(self.endpoint(&["api", "auth", "login"]))
            .json(&json!({"password": self.password}))
            .send()
            .await
            .map_err(|_| RouterError::Transport)?;
        if !response.status().is_success() {
            return Err(match response.status() {
                StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => RouterError::Auth,
                status => RouterError::Status(status),
            });
        }
        let auth = response
            .headers()
            .get_all(SET_COOKIE)
            .iter()
            .filter_map(|header| {
                let pair = header.to_str().ok()?.split(';').next()?;
                let token = pair.strip_prefix("auth_token=")?;
                if token.is_empty() {
                    return None;
                }
                HeaderValue::from_str(pair).ok()
            })
            .next()
            .ok_or(RouterError::Auth)?;
        let mut auth = auth;
        auth.set_sensitive(true);
        *cookie = Some(auth.clone());
        Ok(auth)
    }

    async fn request(
        &self,
        method: Method,
        url: Url,
        body: Option<Value>,
    ) -> Result<Response, RouterError> {
        let cookie = self.session().await?;
        let mut request = self
            .http
            .request(method, url)
            .header(COOKIE, cookie.clone());
        if let Some(body) = body {
            request = request.json(&body);
        }
        let response = request.send().await.map_err(|_| RouterError::Transport)?;
        if matches!(
            response.status(),
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN
        ) {
            let mut cached = self.cookie.lock().await;
            if cached.as_ref() == Some(&cookie) {
                *cached = None;
            }
        }
        Ok(response)
    }

    async fn get<T: DeserializeOwned>(&self, url: Url) -> Result<T, RouterError> {
        let response = self.request(Method::GET, url, None).await?;
        success(response)?
            .json()
            .await
            .map_err(|_| RouterError::InvalidResponse)
    }

    pub async fn inventory(&self) -> Result<Vec<Account>, RouterError> {
        let mut authorized = self.inventory.lock().await;
        authorized.clear();
        let mut accounts = Vec::new();
        *authorized = self.read_inventory(Some(&mut accounts)).await?;
        Ok(accounts)
    }

    async fn read_inventory(
        &self,
        mut accounts: Option<&mut Vec<Account>>,
    ) -> Result<HashMap<String, bool>, RouterError> {
        let mut ids = HashMap::new();
        let mut expected = None;
        for page in 1.. {
            let mut url = self.endpoint(&["api", "providers", "client"]);
            url.query_pairs_mut()
                .append_pair("provider", "codex")
                .append_pair("pageSize", "50")
                .append_pair("page", &page.to_string());
            let InventoryPage {
                connections,
                pagination,
            } = self.get(url).await?;
            let Pagination {
                page: actual,
                total,
                total_pages,
            } = pagination;
            if actual != page
                || (total != 0 && total_pages > total)
                || (total == 0 && (page != 1 || total_pages > 1))
                || (total != 0 && page > total_pages)
                || expected.is_some_and(|previous| previous != (total, total_pages))
                || (connections.is_empty() && page < total_pages)
            {
                return Err(RouterError::InvalidResponse);
            }
            expected = Some((total, total_pages));
            for Connection {
                id,
                provider,
                active,
            } in connections
            {
                if provider != "codex"
                    || id.trim() != id
                    || id.is_empty()
                    || matches!(id.as_str(), "." | "..")
                    || id
                        .chars()
                        .any(|c| c.is_control() || matches!(c, '/' | '\\'))
                {
                    return Err(RouterError::InvalidResponse);
                }
                if let Some(rows) = &mut accounts {
                    rows.push(Account {
                        id: id.clone(),
                        active,
                        quota: Quota::Unknown,
                        threshold: None,
                    });
                }
                if ids.insert(id, active).is_some() {
                    return Err(RouterError::InvalidResponse);
                }
            }
            if ids.len() > total {
                return Err(RouterError::InvalidResponse);
            }
            if page >= total_pages {
                if ids.len() != total {
                    return Err(RouterError::InvalidResponse);
                }
                return Ok(ids);
            }
        }
        unreachable!()
    }

    pub(crate) fn capture_quotas(&mut self) {
        *self.readings.get_mut().unwrap() = Some(Vec::new());
    }

    pub(crate) fn take_readings(&mut self) -> Vec<crate::journal::quota_history::Reading> {
        self.readings
            .get_mut()
            .unwrap()
            .as_mut()
            .map(std::mem::take)
            .unwrap_or_default()
    }

    pub async fn quota(&self, id: &str) -> Quota {
        if !self.inventory.lock().await.contains_key(id) {
            return Quota::Unknown;
        }
        let (quota, reason) = self.read_quota(id).await;
        if let Some(readings) = self.readings.lock().unwrap().as_mut() {
            readings.push(crate::journal::quota_history::Reading {
                account: id.to_owned(),
                at: crate::engine::now_ms() / 1000,
                quota,
                reason,
            });
        }
        quota
    }

    async fn read_quota(&self, id: &str) -> (Quota, Option<&'static str>) {
        let mut url = self.endpoint(&["api", "usage", id]);
        url.query_pairs_mut().append_pair("force", "1");
        let response = match self.request(Method::GET, url, None).await {
            Ok(response) => response,
            Err(RouterError::Auth) => return (Quota::Unknown, Some("auth")),
            Err(RouterError::Status(StatusCode::TOO_MANY_REQUESTS)) => {
                return (Quota::Unknown, Some("rate_limited"));
            }
            Err(RouterError::Status(_)) => return (Quota::Unknown, Some("http_error")),
            Err(_) => return (Quota::Unknown, Some("network")),
        };
        match response.status() {
            StatusCode::TOO_MANY_REQUESTS => (Quota::Unknown, Some("rate_limited")),
            StatusCode::UNAUTHORIZED => {
                // A generic dashboard 401 or a transient refresh failure is not an account fault.
                if let Ok(body) = response.json::<Value>().await
                    && body["error"].as_str().is_some_and(|message| {
                        message.starts_with(
                            "Credential refresh failed: Refresh token invalid or reused.",
                        )
                    })
                {
                    (Quota::AccountFault, Some("account_fault"))
                } else {
                    (Quota::Unknown, Some("auth"))
                }
            }
            StatusCode::FORBIDDEN => (Quota::Unknown, Some("auth")),
            status if status.is_success() => match response
                .json::<QuotaResponse>()
                .await
                .ok()
                .and_then(parse_quota)
            {
                Some(quota) => (quota, None),
                None => (Quota::Unknown, Some("invalid_response")),
            },
            _ => (Quota::Unknown, Some("http_error")),
        }
    }

    pub async fn usage(&self) -> Result<UsageSample, RouterError> {
        let mut url = self.endpoint(&["api", "usage", "stats"]);
        url.query_pairs_mut().append_pair("period", "today");
        self.get(url).await
    }

    pub async fn strategy(&self) -> Result<Option<String>, RouterError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Settings {
            #[serde(default)]
            provider_strategies: Value,
            #[serde(default)]
            fallback_strategy: Value,
            #[serde(default, rename = "error", deserialize_with = "reject_error")]
            _error: (),
        }
        fn reject_error<'de, D: serde::Deserializer<'de>>(_: D) -> Result<(), D::Error> {
            Err(serde::de::Error::custom("invalid router settings"))
        }
        let body: Settings = self.get(self.endpoint(&["api", "settings"])).await?;
        let value = body.provider_strategies["codex"]["fallbackStrategy"]
            .as_str()
            .filter(|v| !v.is_empty())
            .or_else(|| body.fallback_strategy.as_str().filter(|v| !v.is_empty()))
            .unwrap_or("fill-first");
        Ok(matches!(value, "fill-first" | "round-robin").then(|| value.to_owned()))
    }

    pub async fn set_active(&self, id: &str, active: bool) -> Result<(), RouterError> {
        self.set_active_if(id, active, || true).await
    }

    pub(crate) async fn set_active_if(
        &self,
        id: &str,
        active: bool,
        allow: impl FnOnce() -> bool,
    ) -> Result<(), RouterError> {
        let mut authorized = self.inventory.lock().await;
        let Some(&previous) = authorized.get(id) else {
            return Err(RouterError::InventoryGuard);
        };
        if previous == active
            || (active && authorized.values().filter(|&&state| state).count() >= 8)
        {
            return Err(RouterError::InventoryGuard);
        }
        // Quota and pending checks can outlive the inventory that authorized the write.
        // Compare under the same lock and consume the authorization even on failure.
        let snapshot = std::mem::take(&mut *authorized);
        if self.read_inventory(None).await? != snapshot || !allow() {
            return Err(RouterError::InventoryGuard);
        }
        let response = self
            .request(
                Method::PUT,
                self.endpoint(&["api", "providers", id]),
                Some(json!({"isActive": active})),
            )
            .await?;
        success(response)?;
        Ok(())
    }
}

fn success(response: Response) -> Result<Response, RouterError> {
    if response.status().is_success() {
        Ok(response)
    } else {
        Err(RouterError::Status(response.status()))
    }
}

#[derive(Deserialize)]
struct QuotaResponse {
    error: Option<String>,
    message: Option<String>,
    quotas: Quotas,
}

#[derive(Deserialize)]
struct Quotas {
    #[serde(default)]
    session: Value,
    #[serde(default)]
    weekly: Value,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WindowResponse {
    total: f64,
    remaining: Option<f64>,
    #[serde(default)]
    used: Value,
    #[serde(default)]
    reset_at: Value,
}

fn parse_quota(body: QuotaResponse) -> Option<Quota> {
    if body.error.is_some_and(|s| !s.is_empty()) || body.message.is_some_and(|s| !s.is_empty()) {
        return None;
    }
    let weekly = parse_window(body.quotas.weekly);
    match parse_window(body.quotas.session) {
        Some(QuotaWindow { percent, reset_at }) => Some(Quota::Known {
            percent,
            reset_at,
            weekly,
        }),
        None => weekly.map(Quota::WeeklyOnly),
    }
}

fn parse_window(value: Value) -> Option<QuotaWindow> {
    let window: WindowResponse = serde_json::from_value(value).ok()?;
    let total = window.total;
    let remaining = window
        .remaining
        .or_else(|| Some(total - window.used.as_f64()?))?;
    if !total.is_finite() || total <= 0.0 || !(0.0..=total).contains(&remaining) {
        return None;
    }
    Some(QuotaWindow {
        percent: remaining / total * 100.0,
        reset_at: parse_reset(&window.reset_at),
    })
}

fn parse_reset(value: &Value) -> Option<i64> {
    if let Some(timestamp) = value.as_i64().filter(|&x| x >= 0) {
        return Some(if timestamp >= 1_000_000_000_000 {
            timestamp / 1000
        } else {
            timestamp
        });
    }
    // Upstream normalizes timestamps to Date.toISOString() (UTC).
    let text = value.as_str()?.strip_suffix('Z')?;
    let (date, time) = text.split_once('T')?;
    let (year, rest) = date.split_once('-')?;
    let (month, day) = rest.split_once('-')?;
    let (hour, rest) = time.split_once(':')?;
    let (min, sec) = rest.split_once(':')?;
    let (y, m, d, h, min, s): (i64, i64, i64, i64, i64, i64) = (
        year.parse().ok()?,
        month.parse().ok()?,
        day.parse().ok()?,
        hour.parse().ok()?,
        min.parse().ok()?,
        sec.split('.').next()?.parse().ok()?,
    );
    if !(1970..=9999).contains(&y)
        || !(1..=12).contains(&m)
        || !(0..24).contains(&h)
        || !(0..60).contains(&min)
        || !(0..60).contains(&s)
    {
        return None;
    }
    let leap = |y| y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    let offsets = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334, 365];
    let month = usize::try_from(m - 1).ok()?;
    if !(1..=offsets[month + 1] - offsets[month] + i64::from(m == 2 && leap(y))).contains(&d) {
        return None;
    }
    let leap_days = |y| y / 4 - y / 100 + y / 400;
    let days = (y - 1970) * 365 + leap_days(y - 1) - leap_days(1969)
        + offsets[month]
        + i64::from(m > 2 && leap(y))
        + d
        - 1;
    Some(days * 86400 + h * 3600 + min * 60 + s)
}
