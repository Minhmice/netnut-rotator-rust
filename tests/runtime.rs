use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use netnut_rotator_rust::{
    engine::Pool,
    journal::{Config, Journal},
    router::RouterClient,
};
use serde_json::{Value, json};

#[derive(Debug, PartialEq, Eq)]
enum Event {
    Inventory(Vec<&'static str>),
    Quota(String),
    Write(String, bool),
    Pending,
}

#[derive(Default)]
struct Scenario {
    accounts: Vec<(&'static str, bool, u8)>,
    events: Vec<Event>,
    fail_after_enable: bool,
    fail_after_disable: bool,
    pending: VecDeque<Value>,
    codex_total: Option<u64>,
    standby_gate: Option<Arc<tokio::sync::Semaphore>>,
    weekly: std::collections::HashMap<&'static str, Option<u8>>,
    weekly_on_read: std::collections::HashMap<&'static str, VecDeque<Option<u8>>>,
    limited: Option<&'static str>,
}

type Shared = Arc<Mutex<Scenario>>;

struct Fixture {
    server: tokio::task::JoinHandle<()>,
    state: Shared,
    config: Config,
    dir: tempfile::TempDir,
}

impl Fixture {
    async fn start(accounts: &[(&'static str, bool, u8)], target: u8) -> Self {
        let state = Arc::new(Mutex::new(Scenario {
            accounts: accounts.to_vec(),
            ..Scenario::default()
        }));
        let app = Router::new()
            .route("/api/auth/login", post(|| async {
                ([("set-cookie", "auth_token=fixture; Path=/; HttpOnly")], Json(json!({"success": true})))
            }))
            .route("/api/providers/client", get(|State(state): State<Shared>| async move {
                let mut state = state.lock().unwrap();
                let active = state.accounts.iter().filter(|a| a.1).map(|a| a.0).collect();
                state.events.push(Event::Inventory(active));
                let connections: Vec<_> = state.accounts.iter().map(|(id, active, _)| {
                    json!({"id": id, "provider": "codex", "isActive": active})
                }).collect();
                Json(json!({"connections": connections, "pagination": {"page": 1, "total": connections.len(), "totalPages": 1}}))
            }))
            .route("/api/usage/{id}", get(|State(state): State<Shared>, Path(id): Path<String>| async move {
                let (remaining, weekly, limited, gate) = {
                    let mut state = state.lock().unwrap();
                    let (key, active, remaining) = *state.accounts.iter().find(|a| a.0 == id).unwrap();
                    let weekly = state.weekly_on_read.get_mut(key).and_then(VecDeque::pop_front)
                        .unwrap_or_else(|| state.weekly.get(key).copied().unwrap_or(Some(100)));
                    let limited = state.limited == Some(key);
                    state.events.push(Event::Quota(id));
                    (remaining, weekly, limited, if active { None } else { state.standby_gate.clone() })
                };
                if let Some(gate) = gate {
                    gate.acquire().await.unwrap().forget();
                }
                let mut quotas = json!({"session": {"total": 100, "remaining": remaining}});
                if let Some(weekly) = weekly {
                    quotas["weekly"] = json!({"total": 100, "remaining": weekly});
                }
                (if limited { StatusCode::TOO_MANY_REQUESTS } else { StatusCode::OK }, Json(json!({"quotas": quotas})))
            }))
            .route("/api/providers/{id}", put(|State(state): State<Shared>, Path(id): Path<String>, Json(body): Json<Value>| async move {
                let mut state = state.lock().unwrap();
                let active = body["isActive"].as_bool().unwrap();
                state.accounts.iter_mut().find(|a| a.0 == id).unwrap().1 = active;
                state.events.push(Event::Write(id, active));
                if (active && std::mem::take(&mut state.fail_after_enable))
                    || (!active && std::mem::take(&mut state.fail_after_disable)) {
                    StatusCode::INTERNAL_SERVER_ERROR
                } else {
                    StatusCode::OK
                }
            }))
            .route("/api/settings", get(|| async { Json(json!({"fallbackStrategy":"round-robin"})) }))
            .route("/api/usage/stats", get(|State(state): State<Shared>| async move {
                let mut state = state.lock().unwrap();
                state.events.push(Event::Pending);
                if let Some(total)=state.codex_total {
                    return Json(json!({"totalPromptTokens":total,"totalCompletionTokens":0,"byProvider":{"codex":{"requests":total},"other":{"requests":999}},"last10Minutes":vec![json!({"requests":999});10],"pending":{"byAccount":{}}}));
                }
                Json(state.pending.pop_front().unwrap_or_else(||json!({"pending":{"byAccount":{}}})))
            }))
            .with_state(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let config = Config {
            url: format!("http://{}", listener.local_addr().unwrap()),
            enabled: true,
            target,
            ..Config::default()
        };
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let dir = tempfile::tempdir().unwrap();
        Self {
            server,
            state,
            config,
            dir,
        }
    }

    fn runtime(&self) -> netnut_rotator_rust::runtime::Runtime {
        assert!(
            std::env::var_os("NETNUT_ENV_FILE").is_none(),
            "run fixture without a router override"
        );
        let data = self.dir.path();
        let file = data.join("fixture.env");
        std::fs::write(
            &file,
            format!(
                "NINEROUTER_URL={}\nNINEROUTER_PASSWORD=fixture-only",
                self.config.url
            ),
        )
        .unwrap();
        std::fs::write(data.join("router.env.path"), file.to_str().unwrap()).unwrap();
        let journal = Journal::open(&data.join("state.sqlite3")).unwrap();
        // Saving a new router disables rotation until explicitly enabled.
        journal.save_config(&self.config).unwrap();
        journal.save_config(&self.config).unwrap();
        drop(journal);
        netnut_rotator_rust::runtime::Runtime::open(data).unwrap()
    }

    fn journal(&self) -> Journal {
        Journal::open(&self.dir.path().join("journal.sqlite")).unwrap()
    }

    fn client(&self) -> RouterClient {
        RouterClient::new(&self.config.url, "fixture-only").unwrap()
    }

    fn events(&self) -> Vec<Event> {
        std::mem::take(&mut self.state.lock().unwrap().events)
    }
}

#[tokio::test]
async fn quota_history_records_poll_zero_but_not_rate_limit_zero() {
    let f = Fixture::start(&[("a", true, 0), ("b", true, 0)], 2).await;
    f.state.lock().unwrap().limited = Some("b");
    let runtime = f.runtime();
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let (published, mut updates) = tokio::sync::mpsc::unbounded_channel();
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let worker = tokio::task::spawn_local(async move {
                runtime
                    .run(rx, |s| {
                        let _ = published.send(s.observed);
                    })
                    .await;
            });
            tokio::time::timeout(std::time::Duration::from_secs(2), async {
                while !updates
                    .recv()
                    .await
                    .expect("runtime stopped before observation")
                {}
            })
            .await
            .unwrap();
            for account in ["a", "b"] {
                let (reply, rows) = tokio::sync::oneshot::channel();
                tx.send(netnut_rotator_rust::runtime::Command::QuotaHistory {
                    router: f.config.url.clone(),
                    account: account.into(),
                    days: 7,
                    reply: Box::new(move |data| {
                        let _ = reply.send(data);
                    }),
                })
                .unwrap();
                let result = tokio::time::timeout(std::time::Duration::from_secs(2), rows)
                    .await
                    .unwrap()
                    .unwrap()
                    .unwrap();
                let result = serde_json::to_value(result).unwrap();
                if account == "a" {
                    assert_eq!(result["session"][0][1], 0.0);
                    assert_eq!(result["weekly"][0][1], 100.0);
                } else {
                    assert_eq!(result["session"], json!([]));
                    assert_eq!(result["weekly"], json!([]));
                }
                assert!(result.get("account").is_none());
            }
            drop(tx);
            worker.await.unwrap();
        })
        .await;
    let events = f.events();
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, Event::Quota(_)))
            .count(),
        2
    );
    assert!(!events.iter().any(|e| matches!(e, Event::Write(..))));
}

#[tokio::test]
async fn manual_off_survives_lost_reply_and_restart_until_explicit_enable() {
    let f = Fixture::start(&[("a", true, 99), ("b", true, 70), ("c", false, 65)], 2).await;
    let client = f.client();
    f.state.lock().unwrap().fail_after_disable = true;
    let toggle = netnut_rotator_rust::engine::manual_account;
    toggle(&client, &f.journal(), &f.config, "a", false)
        .await
        .unwrap();
    let journal = f.journal();
    let obs = Pool::default()
        .run_cycle(&client, &journal, &f.config, None)
        .await
        .unwrap();
    assert_eq!(obs.active, ["b", "c"]);
    assert!(
        toggle(&client, &journal, &f.config, "a", true)
            .await
            .is_err()
    );
    assert!(journal.disabled(&f.config.url).unwrap().contains("a"));
    toggle(&client, &journal, &f.config, "c", false)
        .await
        .unwrap();
    toggle(&client, &journal, &f.config, "a", true)
        .await
        .unwrap();
    assert!(!f.journal().disabled(&f.config.url).unwrap().contains("a"));
    assert!(f.state.lock().unwrap().accounts[0].1);
}

#[tokio::test]
async fn priorities_drive_real_fill_and_history_survives_reopening() {
    use netnut_rotator_rust::runtime::Command;
    use tokio::sync::mpsc::unbounded_channel;
    let f = Fixture::start(
        &[
            ("a", true, 80),
            ("b", true, 90),
            ("reserve", false, 99),
            ("high", false, 52),
        ],
        2,
    )
    .await;
    for restart in [false, true] {
        let rt = f.runtime();
        let (tx, rx) = unbounded_channel();
        let (publish, mut updates) = unbounded_channel();
        let exercise = async {
            let first = loop {
                let s: netnut_rotator_rust::runtime::Status = updates.recv().await.unwrap();
                if s.observed {
                    break s;
                }
            };
            if restart {
                assert_eq!(first.ranks.get("high"), Some(&1));
                assert_eq!(first.mask, 13);
                assert_eq!(first.timeline[0].account.as_deref(), Some("high"));
            } else {
                tx.send(Command::Priority("high".into(), 1)).unwrap();
                tx.send(Command::Priority("reserve".into(), -1)).unwrap();
                tx.send(Command::Alert(2, false)).unwrap();
                tx.send(Command::Target(3, vec![])).unwrap();
                loop {
                    let s = updates.recv().await.unwrap();
                    if s.active.len() != 3 {
                        continue;
                    }
                    assert!(s.active.iter().any(|id| id == "high"));
                    assert_eq!(s.timeline[0].reason, "Manual target");
                    break;
                }
            }
            drop(tx);
        };
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            tokio::join!(
                rt.run(rx, |s| {
                    let _ = publish.send(s.clone());
                }),
                exercise
            );
        })
        .await
        .unwrap();
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

#[tokio::test]
async fn refresh_burst_preserves_pause_and_coalesces() {
    use netnut_rotator_rust::runtime::Command;
    let f = Fixture::start(&[("a", true, 90), ("b", true, 85), ("c", false, 90)], 2).await;
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    f.state.lock().unwrap().standby_gate = Some(gate.clone());
    let runtime = f.runtime();
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let (states, mut updates) =
        tokio::sync::mpsc::unbounded_channel::<netnut_rotator_rust::runtime::Status>();
    let drive = async {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(4);
        while !f
            .state
            .lock()
            .unwrap()
            .events
            .contains(&Event::Quota("c".into()))
        {
            assert!(std::time::Instant::now() < until);
            tokio::task::yield_now().await;
        }
        for i in 0..20 {
            if i == 10 {
                tx.send(Command::Rotation(false)).unwrap();
            }
            if i == 18 {
                tx.send(Command::Interval(3600)).unwrap();
            }
            tx.send(Command::Refresh).unwrap();
        }
        gate.add_permits(1);
        let mut checking = false;
        loop {
            let s = updates.recv().await.unwrap();
            checking |= s.checking;
            if !s.config.enabled && !s.checking && s.observed {
                assert_eq!(s.config.interval, 3600);
                break;
            }
        }
        assert!(checking);
        let events = f.events();
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, Event::Quota(id) if id == "a"))
                .count(),
            2
        );
        assert!(!events.iter().any(|e| matches!(e, Event::Write(..))));
    };
    tokio::select! {
        _=runtime.run(rx, |s|{let _=states.send(s.clone());})=>panic!("worker stopped"),
        _=drive=>(),
        _=tokio::time::sleep(std::time::Duration::from_secs(5))=>panic!("interval change postponed refresh"),
    }
}

#[tokio::test(start_paused = true)]
async fn scheduler_scales_only_from_codex_and_keeps_standbys_cold() {
    use netnut_rotator_rust::runtime::Command;
    use tokio::time::{Duration, advance};
    let mut fixture = Fixture::start(
        &[
            ("a", true, 90),
            ("b", true, 80),
            ("c", false, 99),
            ("d", false, 60),
        ],
        2,
    )
    .await;
    fixture.config.auto = true;
    fixture.state.lock().unwrap().codex_total = Some(100);
    let runtime = fixture.runtime();
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<Command>();
    let (states, mut updates) =
        tokio::sync::mpsc::unbounded_channel::<netnut_rotator_rust::runtime::Status>();
    let exercise = async {
        async fn until(mut ready: impl FnMut() -> bool) {
            let deadline = std::time::Instant::now() + Duration::from_secs(3);
            while !ready() {
                assert!(
                    std::time::Instant::now() < deadline,
                    "scheduler failed to reach expected state"
                );
                tokio::task::yield_now().await;
            }
        }
        until(|| {
            fixture
                .state
                .lock()
                .unwrap()
                .events
                .contains(&Event::Quota("d".into()))
        })
        .await;
        // A recorded server request is not yet a completed client read. Queue a
        // setting change behind the scan before advancing the paused HTTP clock.
        tx.send(Command::Startup(true)).unwrap();
        until(|| {
            updates.try_recv().is_ok_and(|s| {
                if !s.observed || !s.config.autostart {
                    return false;
                }
                assert_eq!(
                    s.accounts.iter().filter(|a| a.ready && !a.active).count(),
                    2
                );
                assert_eq!(s.pending, Some(0));
                assert_eq!(s.codex_tokens, None);
                true
            })
        })
        .await;
        let mut total = 100;
        let mut quota = 90_u8;
        for minute in 1..=30 {
            let rpm = if minute <= 2 { 27 } else { 1 };
            total += rpm;
            // Wait for both the usage sample and any quota check before advancing
            // past the HTTP deadline. Load changes at minutes 2 and 12 reset cadence.
            if matches!(minute, 2 | 5 | 8 | 11 | 12 | 15 | 18 | 21 | 24 | 27 | 30) {
                quota = if quota == 90 { 95 } else { 90 };
            }
            {
                let mut state = fixture.state.lock().unwrap();
                state.codex_total = Some(total);
                state.accounts[0].2 = quota;
            }
            advance(Duration::from_secs(60)).await;
            let expected = if (2..12).contains(&minute) { 3 } else { 2 };
            until(|| {
                updates.try_recv().is_ok_and(|s| {
                    assert!(s.observed, "minute {minute}: {}",s.reason);
                    s.tokens == Some(total) && s.active.len() == expected && s.codex_rpm == Some(rpm)
                        && s.quotas.iter().any(|(id,q)| id == "a" && matches!(q,netnut_rotator_rust::rotation::Quota::Known{percent,..} if *percent == f64::from(quota)))
                })
            })
            .await;
            if minute == 30 {
                until(|| {
                    fixture
                        .state
                        .lock()
                        .unwrap()
                        .events
                        .iter()
                        .filter(|e| matches!(e,Event::Quota(a) if a=="d"))
                        .count()
                        >= 2
                })
                .await;
            }
            let state = fixture.state.lock().unwrap();
            let active = state.accounts.iter().filter(|a| a.1).count();
            assert_eq!(
                active,
                if (2..12).contains(&minute) { 3 } else { 2 },
                "minute {minute}"
            );
            if minute == 1 {
                assert_eq!(
                    state
                        .events
                        .iter()
                        .filter(|e| matches!(e,Event::Quota(id) if id=="a"))
                        .count(),
                    1
                );
            }
            if minute == 5 {
                assert_eq!(
                    state
                        .events
                        .iter()
                        .filter(|e| matches!(e,Event::Quota(id) if id=="a"))
                        .count(),
                    3
                );
            }
            assert_eq!(
                state
                    .events
                    .iter()
                    .filter(|e| matches!(e,Event::Quota(id) if id=="d"))
                    .count(),
                if minute < 30 { 1 } else { 2 },
                "minute {minute}"
            );
        }
        tx.send(Command::Target(4, vec![])).unwrap();
        until(|| {
            updates
                .try_recv()
                .is_ok_and(|s| s.active.len() == 3 && !s.config.auto)
        })
        .await;
        advance(Duration::from_secs(2)).await;
        until(|| {
            updates
                .try_recv()
                .is_ok_and(|s| s.active.len() == 4 && !s.config.auto)
        })
        .await;
        assert_eq!(
            fixture
                .state
                .lock()
                .unwrap()
                .accounts
                .iter()
                .filter(|a| a.1)
                .count(),
            4
        );
    };
    tokio::select! {
        _=runtime.run(rx,|s|{states.send(s.clone()).unwrap();})=>panic!("scheduler stopped"),
        _=exercise=>(),
    }
}

#[tokio::test]
async fn pause_preempts_periodic_and_fill_scans_between_batches() {
    use netnut_rotator_rust::runtime::{Command, Status};
    use tokio::{
        sync::{Semaphore, mpsc},
        time::{Duration, timeout},
    };
    for target in [2, 3] {
        let fixture = Fixture::start(
            &[
                ("a", true, 80),
                ("b", true, 80),
                ("c", false, 90),
                ("d", false, 90),
                ("e", false, 90),
                ("f", false, 90),
                ("g", false, 99),
                ("h", false, 90),
            ],
            target,
        )
        .await;
        let gate = Arc::new(Semaphore::new(0));
        fixture.state.lock().unwrap().standby_gate = Some(gate.clone());
        let runtime = fixture.runtime();
        let (tx, rx) = mpsc::unbounded_channel();
        let (states, mut updates) = mpsc::unbounded_channel::<Status>();
        let exercise = async {
            while fixture
                .state
                .lock()
                .unwrap()
                .events
                .iter()
                .filter(|e| matches!(e, Event::Quota(_)))
                .count()
                < 6
            {
                tokio::task::yield_now().await;
            }
            tx.send(Command::Rotation(false)).unwrap();
            gate.add_permits(4);
            while updates.recv().await.unwrap().config.enabled {}
            assert!(
                !fixture
                    .events()
                    .iter()
                    .any(|e| matches!(e, Event::Write(..)))
            );
            gate.add_permits(8);
            if target == 3 {
                tx.send(Command::Rotation(true)).unwrap();
                while updates.recv().await.unwrap().active.len() != 3 {}
                assert!(fixture.events().contains(&Event::Write("g".into(), true)));
            }
        };
        tokio::select! {
            _ = runtime.run(rx, |s| states.send(s.clone()).unwrap()) => panic!("scheduler stopped"),
            result = timeout(Duration::from_secs(2), exercise) => result.expect("pause or resume blocked by standby scan"),
        }
    }
}

#[tokio::test]
async fn fill_resumes_after_all_standby_batches_without_waiting_for_the_active_timer() {
    let fixture = Fixture::start(
        &[
            ("a", true, 90),
            ("b", true, 90),
            ("c", false, 50),
            ("d", false, 70),
            ("e", false, 80),
            ("f", false, 60),
            ("g", false, 99),
            ("h", false, 55),
        ],
        3,
    )
    .await;
    let (_tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let (states, mut updates) = tokio::sync::mpsc::unbounded_channel();
    let filled = async {
        while let Some(active) = updates.recv().await {
            if active == ["a", "b", "g"] {
                return;
            }
        }
        panic!("scheduler stopped");
    };
    tokio::select! {
        _ = fixture.runtime().run(rx, |s| states.send(s.active.clone()).unwrap()) => panic!("scheduler stopped"),
        result = tokio::time::timeout(std::time::Duration::from_secs(2), filled) => result.expect("fill did not resume"),
    }
    let writes: Vec<_> = fixture
        .events()
        .into_iter()
        .filter(|e| matches!(e, Event::Write(..)))
        .collect();
    assert_eq!(writes, [Event::Write("g".into(), true)]);
}
#[tokio::test]
async fn healthy_pool_reads_only_active_quotas() {
    let fixture = Fixture::start(&[("a", true, 80), ("b", true, 80), ("c", false, 90)], 2).await;
    let journal = fixture.journal();
    let result = Pool::default()
        .run_cycle(&fixture.client(), &journal, &fixture.config, None)
        .await
        .unwrap();
    assert_eq!(result.active, ["a", "b"]);
    let events = fixture.events();
    assert_eq!(events.len(), 3);
    assert_eq!(events[0], Event::Inventory(vec!["a", "b"]));
    assert!(events[1..].contains(&Event::Quota("a".into())));
    assert!(events[1..].contains(&Event::Quota("b".into())));
    assert_eq!(journal.intent().unwrap(), None);
}

#[tokio::test]
async fn automatic_slots_wait_for_valid_load_before_filling() {
    let mut fixture = Fixture::start(&[("a", true, 90), ("b", false, 90)], 2).await;
    fixture.config.auto = true;
    let journal = fixture.journal();
    let mut pool = Pool::default();
    let client = fixture.client();
    let stale = pool
        .run_cycle(&client, &journal, &fixture.config, None)
        .await
        .unwrap();
    assert_eq!(stale.active, ["a"]);
    assert!(
        !fixture
            .events()
            .iter()
            .any(|event| matches!(event, Event::Write(..)))
    );
    let live = pool
        .run_cycle(&client, &journal, &fixture.config, Some(&stale.active))
        .await
        .unwrap();
    assert_eq!(live.active, ["a", "b"]);
}

#[tokio::test]
async fn lowering_auto_cap_does_not_refill_drift_or_force_early_retirement() {
    let mut fixture = Fixture::start(
        &[
            ("a", true, 90),
            ("b", true, 90),
            ("c", true, 90),
            ("d", true, 90),
            ("e", true, 90),
        ],
        5,
    )
    .await;
    fixture.config.auto = true;
    fixture.config.max_slots = 3;
    fixture.state.lock().unwrap().codex_total = Some(150);
    let mut pool = Pool::default();
    let client = fixture.client();
    let journal = fixture.journal();
    let previous = ["a".into(), "b".into(), "c".into(), "d".into(), "e".into()];
    for count in [5, 4] {
        fixture.state.lock().unwrap().accounts[4].1 = count == 5;
        let result = pool
            .run_cycle(&client, &journal, &fixture.config, Some(&previous))
            .await
            .unwrap();
        assert_eq!(result.active, previous[..count]);
        assert!(
            !fixture
                .events()
                .iter()
                .any(|e| matches!(e, Event::Write(..)))
        );
    }
}

#[tokio::test]
async fn activation_requires_unchanged_inventory_after_quota_checks() {
    let fixture = Fixture::start(
        &[
            ("a", true, 90),
            ("b", true, 90),
            ("c", true, 90),
            ("d", true, 90),
            ("e", true, 90),
            ("f", true, 90),
            ("g", true, 90),
            ("h", false, 90),
            ("i", false, 90),
        ],
        8,
    )
    .await;
    let client = fixture.client();
    client.inventory().await.unwrap();
    fixture.state.lock().unwrap().accounts[7].1 = true;
    assert!(client.set_active("i", true).await.is_err());
    assert!(
        !fixture
            .events()
            .iter()
            .any(|e| matches!(e, Event::Write(..)))
    );
    assert_eq!(
        client
            .inventory()
            .await
            .unwrap()
            .iter()
            .filter(|a| a.active)
            .count(),
        8
    );
}
#[tokio::test]
async fn weekly_rotation_skips_exhausted_and_unknown_standbys() {
    let f = Fixture::start(
        &[
            ("a", true, 100),
            ("b", true, 80),
            ("empty", false, 100),
            ("unknown", false, 100),
            ("best", false, 30),
            ("other", false, 90),
        ],
        2,
    )
    .await;
    f.state.lock().unwrap().weekly.extend([
        ("a", Some(0)),
        ("empty", Some(0)),
        ("unknown", None),
        ("best", Some(95)),
        ("other", Some(80)),
    ]);
    let obs = Pool::default()
        .run_cycle(&f.client(), &f.journal(), &f.config, None)
        .await
        .unwrap();
    assert_eq!(obs.active, ["b", "best"]);
    assert!(f.events().contains(&Event::Write("best".into(), true)));
}

#[tokio::test]
async fn replacement_rechecks_weekly_before_draining_incumbent() {
    for latest in [Some(0), None] {
        let f = Fixture::start(&[("a", true, 0), ("b", true, 80), ("c", false, 90)], 2).await;
        f.state
            .lock()
            .unwrap()
            .weekly_on_read
            .insert("c", VecDeque::from([Some(100), latest]));
        let obs = Pool::default()
            .run_cycle(&f.client(), &f.journal(), &f.config, None)
            .await
            .unwrap();
        assert_eq!(obs.active, ["a", "b"]);
        assert!(!f.events().iter().any(|e| matches!(e, Event::Write(..))));
    }
}

#[tokio::test]
async fn replacement_respects_manual_and_automatic_limits_below_eight() {
    for auto in [false, true] {
        let mut fixture =
            Fixture::start(&[("a", true, 0), ("b", true, 80), ("c", false, 90)], 2).await;
        fixture.config.auto = auto;
        if auto {
            fixture.config.max_slots = 2;
        }
        let mut pool = Pool::default();
        let client = fixture.client();
        let journal = fixture.journal();
        fixture
            .state
            .lock()
            .unwrap()
            .pending
            .push_back(json!({"pending":{"byAccount":{"a":{"codex":1}}}}));
        let busy = pool
            .run_cycle(&client, &journal, &fixture.config, None)
            .await
            .unwrap();
        assert_eq!(busy.active, ["a", "b"]);
        assert!(
            fixture
                .events()
                .iter()
                .all(|e| !matches!(e, Event::Write(..)))
        );
        let result = pool
            .run_cycle(&client, &journal, &fixture.config, None)
            .await
            .unwrap();
        assert_eq!(result.active, ["b", "c"]);
        assert!(
            fixture
                .events()
                .iter()
                .all(|e| !matches!(e,Event::Inventory(ids) if ids.len()>2))
        );
    }
}

#[tokio::test]
async fn replacement_reads_back_both_writes_in_order() {
    let mut fixture = Fixture::start(&[("a", true, 0), ("b", true, 80), ("c", false, 90)], 2).await;
    fixture.config.auto = true;
    let journal = fixture.journal();
    let result = Pool::default()
        .run_cycle(&fixture.client(), &journal, &fixture.config, None)
        .await
        .unwrap();
    assert_eq!(result.active, ["b", "c"]);
    let events = fixture.events();
    let observed: Vec<_> = events
        .into_iter()
        .filter(|event| !matches!(event, Event::Quota(_)))
        .collect();
    assert_eq!(
        observed,
        [
            Event::Inventory(vec!["a", "b"]),
            Event::Inventory(vec!["a", "b"]),
            Event::Inventory(vec!["a", "b"]),
            Event::Write("c".into(), true),
            Event::Inventory(vec!["a", "b", "c"]),
            Event::Inventory(vec!["a", "b", "c"]),
            Event::Pending,
            Event::Inventory(vec!["a", "b", "c"]),
            Event::Write("a".into(), false),
            Event::Inventory(vec!["b", "c"])
        ]
    );
    assert_eq!(journal.intent().unwrap(), None);
    assert_eq!(journal.threshold("a").unwrap(), None);
    assert!(matches!(journal.threshold("c").unwrap(), Some(5..=10)));
}

#[tokio::test]
async fn accepted_enable_with_500_reconciles_after_restart_without_second_enable() {
    let mut fixture = Fixture::start(&[("a", true, 0), ("b", true, 80), ("c", false, 90)], 2).await;
    fixture.config.auto = true;
    fixture.state.lock().unwrap().fail_after_enable = true;
    let journal = fixture.journal();
    let failure = Pool::default()
        .run_cycle(&fixture.client(), &journal, &fixture.config, None)
        .await;
    assert!(failure.is_err());
    let intent = journal.intent().unwrap().unwrap();
    assert!(!intent.confirmed);
    assert_eq!(intent.new.as_deref(), Some("c"));
    let writes: Vec<_> = fixture
        .events()
        .into_iter()
        .filter(|event| matches!(event, Event::Write(..)))
        .collect();
    assert_eq!(writes, [Event::Write("c".into(), true)]);
    drop(journal);

    let journal = fixture.journal();
    let result = Pool::default()
        .run_cycle(&fixture.client(), &journal, &fixture.config, None)
        .await
        .unwrap();
    assert_eq!(result.active, ["b", "c"]);
    assert_eq!(
        fixture.events(),
        [
            Event::Inventory(vec!["a", "b", "c"]),
            Event::Inventory(vec!["a", "b", "c"]),
            Event::Quota("c".into()),
            Event::Pending,
            Event::Inventory(vec!["a", "b", "c"]),
            Event::Write("a".into(), false),
            Event::Inventory(vec!["b", "c"])
        ]
    );
    assert_eq!(journal.intent().unwrap(), None);
    assert_eq!(journal.threshold("c").unwrap(), intent.threshold);
}

#[tokio::test]
async fn lost_disable_reply_requires_readback_without_reissuing_the_write() {
    let mut fixture = Fixture::start(&[("a", true, 0), ("b", true, 80), ("c", false, 90)], 2).await;
    fixture.config.auto = true;
    fixture.state.lock().unwrap().fail_after_disable = true;
    let journal = fixture.journal();
    assert!(
        Pool::default()
            .run_cycle(&fixture.client(), &journal, &fixture.config, None)
            .await
            .is_err()
    );
    assert!(journal.intent().unwrap().unwrap().confirmed);
    drop(journal);
    fixture.events();
    let journal = fixture.journal();
    let result = Pool::default()
        .run_cycle(&fixture.client(), &journal, &fixture.config, None)
        .await
        .unwrap();
    assert_eq!(result.active, ["b", "c"]);
    assert_eq!(fixture.events(), [Event::Inventory(vec!["b", "c"])]);
    assert!(journal.intent().unwrap().is_none());
}

#[tokio::test]
async fn recovered_retirement_needs_current_pool_authorization() {
    let fixture = Fixture::start(&[("a", true, 80), ("d", true, 90), ("c", true, 60)], 2).await;
    let journal = fixture.journal();
    for id in ["a", "d", "c"] {
        journal.save_threshold(id, 7).unwrap();
    }
    journal
        .begin(&netnut_rotator_rust::journal::Intent {
            old: Some("c".into()),
            new: None,
            threshold: None,
            confirmed: false,
            boosted: false,
        })
        .unwrap();
    fixture
        .state
        .lock()
        .unwrap()
        .pending
        .push_back(json!({"pending":{"byAccount":{}}}));
    let previous = ["a".into(), "b".into(), "c".into()];
    let result = Pool::default()
        .run_cycle(
            &fixture.client(),
            &journal,
            &fixture.config,
            Some(&previous),
        )
        .await
        .unwrap();
    assert_eq!(result.active, ["a", "d", "c"]);
    assert_eq!(fixture.events(), [Event::Inventory(vec!["a", "d", "c"])]);
    assert!(journal.intent().unwrap().is_none());
}

#[tokio::test]
async fn recovered_replacement_cannot_take_an_already_refilled_slot() {
    let fixture = Fixture::start(
        &[
            ("a", false, 0),
            ("b", true, 80),
            ("c", false, 90),
            ("d", true, 80),
        ],
        2,
    )
    .await;
    let journal = fixture.journal();
    journal
        .begin(&netnut_rotator_rust::journal::Intent {
            old: Some("a".into()),
            new: Some("c".into()),
            threshold: Some(7),
            confirmed: false,
            boosted: false,
        })
        .unwrap();
    let result = Pool::default()
        .run_cycle(&fixture.client(), &journal, &fixture.config, None)
        .await
        .unwrap();
    assert_eq!(result.active, ["b", "d"]);
    assert!(
        !fixture
            .events()
            .iter()
            .any(|event| matches!(event, Event::Write(..)))
    );
    assert!(journal.intent().unwrap().is_none());
}

#[tokio::test]
async fn stale_intent_cannot_enable_a_depleted_standby() {
    let fixture = Fixture::start(&[("a", true, 0), ("b", true, 80), ("c", false, 20)], 2).await;
    let journal = fixture.journal();
    journal
        .begin(&netnut_rotator_rust::journal::Intent {
            old: Some("a".into()),
            new: Some("c".into()),
            threshold: Some(7),
            confirmed: false,
            boosted: false,
        })
        .unwrap();
    let result = Pool::default()
        .run_cycle(&fixture.client(), &journal, &fixture.config, None)
        .await
        .unwrap();
    assert_eq!(result.active, ["a", "b"]);
    assert!(
        !fixture
            .events()
            .iter()
            .any(|e| matches!(e, Event::Write(..)))
    );
    assert!(journal.intent().unwrap().is_none());
}

#[tokio::test]
async fn recovered_fill_never_enables_standby_without_weekly_capacity() {
    for weekly in [Some(0), None] {
        let f = Fixture::start(&[("a", true, 80), ("b", false, 100)], 2).await;
        f.state.lock().unwrap().weekly.insert("b", weekly);
        let journal = f.journal();
        journal
            .begin(&netnut_rotator_rust::journal::Intent {
                old: None,
                new: Some("b".into()),
                threshold: Some(7),
                confirmed: false,
                boosted: false,
            })
            .unwrap();
        let obs = Pool::default()
            .run_cycle(&f.client(), &journal, &f.config, None)
            .await
            .unwrap();
        assert_eq!(obs.active, ["a"]);
        assert!(!f.events().iter().any(|e| matches!(e, Event::Write(..))));
        assert!(journal.intent().unwrap().is_none());
    }
}

#[tokio::test]
async fn disabled_observation_ends_inactive_tenure() {
    let mut fixture = Fixture::start(&[("a", false, 70), ("b", true, 80)], 2).await;
    fixture.config.enabled = false;
    let journal = fixture.journal();
    journal.save_threshold("a", 9).unwrap();
    Pool::default()
        .run_cycle(&fixture.client(), &journal, &fixture.config, None)
        .await
        .unwrap();
    assert_eq!(journal.threshold("a").unwrap(), None);
    assert_eq!(
        fixture.events(),
        [Event::Inventory(vec!["b"]), Event::Quota("b".into())]
    );
}

#[tokio::test]
async fn full_pool_drain_requires_idle_then_recovers_at_seven_after_lost_reply() {
    let fixture = Fixture::start(
        &[
            ("a", true, 0),
            ("b", true, 80),
            ("c", true, 80),
            ("d", true, 80),
            ("e", true, 80),
            ("f", true, 80),
            ("g", true, 80),
            ("h", true, 80),
            ("i", false, 90),
        ],
        8,
    )
    .await;
    let journal = fixture.journal();
    let client = fixture.client();
    let mut pool = Pool::default();
    let inventory = client.inventory().await.unwrap();
    assert_eq!(inventory.len(), 9);
    assert!(client.set_active("i", true).await.is_err());
    for pending in [
        json!({}),
        json!({"pending":{"byAccount":{"a":{"codex":1}}}}),
    ] {
        fixture.state.lock().unwrap().pending.push_back(pending);
        pool.run_cycle(&client, &journal, &fixture.config, None)
            .await
            .unwrap();
        assert!(
            !fixture
                .events()
                .iter()
                .any(|e| matches!(e, Event::Write(..)))
        );
    }
    fixture.state.lock().unwrap().fail_after_disable = true;
    assert!(
        pool.run_cycle(&client, &journal, &fixture.config, None)
            .await
            .is_err()
    );
    assert!(journal.intent().unwrap().is_some());
    drop(journal);
    let result = Pool::default()
        .run_cycle(&fixture.client(), &fixture.journal(), &fixture.config, None)
        .await
        .unwrap();
    assert_eq!(result.active, ["b", "c", "d", "e", "f", "g", "h", "i"]);
    let events = fixture.events();
    assert!(
        events
            .iter()
            .all(|e| !matches!(e,Event::Inventory(ids) if ids.len()>8))
    );
    assert_eq!(
        events
            .into_iter()
            .filter(|e| matches!(e, Event::Write(..)))
            .collect::<Vec<_>>(),
        [
            Event::Write("a".into(), false),
            Event::Write("i".into(), true)
        ]
    );
}

#[tokio::test]
async fn standby_scan_reuses_results_but_revalidates_the_chosen_candidate() {
    let fixture = Fixture::start(
        &[
            ("a", true, 80),
            ("b", true, 80),
            ("c", false, 99),
            ("d", false, 85),
        ],
        2,
    )
    .await;
    let journal = fixture.journal();
    let client = fixture.client();
    let mut pool = Pool::default();
    pool.run_cycle(&client, &journal, &fixture.config, None)
        .await
        .unwrap();
    assert!(!pool.refresh_standby_batch(&client, 1800).await);
    let first = fixture.events();
    assert!(first.contains(&Event::Quota("c".into())) && first.contains(&Event::Quota("d".into())));
    assert!(!pool.refresh_standby_batch(&client, 1800).await);
    assert!(fixture.events().is_empty());
    {
        let mut state = fixture.state.lock().unwrap();
        state.accounts[0].2 = 0;
        state.accounts[2].2 = 5;
    }
    let result = pool
        .run_cycle(&client, &journal, &fixture.config, None)
        .await
        .unwrap();
    assert_eq!(result.active, ["b", "d"]);
    let events = fixture.events();
    assert!(!events.contains(&Event::Write("c".into(), true)));
    assert!(
        events.contains(&Event::Quota("c".into())) && events.contains(&Event::Quota("d".into()))
    );
}

#[tokio::test]
async fn retirement_requires_fresh_pending_read_and_holds_on_missing_or_positive_counts() {
    let fixture = Fixture::start(&[("a", true, 80), ("b", true, 80), ("c", true, 0)], 2).await;
    let journal = fixture.journal();
    let authorized = ["a".into(), "b".into(), "c".into()];
    let result = Pool::default()
        .run_cycle(&fixture.client(), &journal, &fixture.config, None)
        .await
        .unwrap();
    assert_eq!(result.active, ["a", "b", "c"]);
    assert_eq!(journal.intent().unwrap(), None);
    assert!(
        fixture
            .events()
            .iter()
            .all(|event| !matches!(event, Event::Write(..) | Event::Pending))
    );

    let idle = json!({"pending": {"byAccount": {}}});
    let busy = json!({"pending": {"byAccount": {"c": {"codex/fixture": 1}}}});
    fixture.state.lock().unwrap().pending.extend([
        json!({}),
        busy.clone(),
        idle.clone(),
        busy,
        idle.clone(),
    ]);
    for _ in 0..3 {
        let result = Pool::default()
            .run_cycle(
                &fixture.client(),
                &journal,
                &fixture.config,
                Some(&authorized),
            )
            .await
            .unwrap();
        assert_eq!(result.active, ["a", "b", "c"]);
        assert!(
            fixture
                .events()
                .iter()
                .all(|event| !matches!(event, Event::Write(..)))
        );
    }
    assert_eq!(journal.intent().unwrap(), None);
    fixture
        .state
        .lock()
        .unwrap()
        .pending
        .push_back(json!({"pending":{"byAccount":{}}}));
    let result = Pool::default()
        .run_cycle(
            &fixture.client(),
            &journal,
            &fixture.config,
            Some(&authorized),
        )
        .await
        .unwrap();
    assert_eq!(result.active, ["a", "b"]);
    let events = fixture.events();
    assert_eq!(
        &events[events.len() - 4..],
        &[
            Event::Pending,
            Event::Inventory(vec!["a", "b", "c"]),
            Event::Write("c".into(), false),
            Event::Inventory(vec!["a", "b"])
        ]
    );
    assert_eq!(journal.intent().unwrap(), None);
}

#[tokio::test]
async fn recovered_confirmed_handoff_never_disables_old_when_successor_depleted_or_pending_unknown()
{
    for (weekly, pending) in [
        (Some(0), json!({"pending":{"byAccount":{}}})),
        (Some(100), json!({})),
    ] {
        let fixture = Fixture::start(&[("a", true, 0), ("b", true, 80), ("c", true, 90)], 2).await;
        fixture.state.lock().unwrap().weekly.insert("c", weekly);
        fixture.state.lock().unwrap().pending.push_back(pending);
        let journal = fixture.journal();
        journal
            .begin(&netnut_rotator_rust::journal::Intent {
                old: Some("a".into()),
                new: Some("c".into()),
                threshold: Some(7),
                confirmed: true,
                boosted: false,
            })
            .unwrap();
        let mut pool = Pool::default();
        let result = pool
            .run_cycle(&fixture.client(), &journal, &fixture.config, None)
            .await
            .unwrap();
        assert_eq!(result.active, ["a", "b", "c"]);
        assert_eq!(pool.preview_accounts(), (Some("a"), Some("c")));
        assert!(
            !fixture
                .events()
                .iter()
                .any(|event| matches!(event, Event::Write(..)))
        );
        assert!(journal.intent().unwrap().is_some());
    }
}

#[test]
fn invalid_and_expired_standby_quotas_are_unknown_not_exhausted() {
    use netnut_rotator_rust::{
        engine::AccountView,
        rotation::{Quota, QuotaWindow},
    };
    let mut view = AccountView {
        id: "s".into(),
        active: false,
        ready: false,
        threshold: None,
        checked_at: Some(1),
        quota: Quota::Known {
            percent: f64::NAN,
            reset_at: None,
            weekly: Some(QuotaWindow {
                percent: 100.0,
                reset_at: None,
            }),
        },
    };
    assert_eq!(view.eligibility(false), "quota_missing");
    view.quota = Quota::Known {
        percent: 0.0,
        reset_at: Some(1),
        weekly: Some(QuotaWindow {
            percent: 100.0,
            reset_at: None,
        }),
    };
    assert_eq!(view.eligibility(false), "stale");
}

#[tokio::test]
async fn manual_off_rejects_changed_full_inventory() {
    let f = Fixture::start(&[("a", true, 80), ("b", true, 80)], 2).await;
    let active = vec!["a".to_string(), "b".to_string()];
    let inventory = vec!["a".to_string(), "b".to_string(), "standby".to_string()];
    let result = netnut_rotator_rust::engine::manual_account_checked(
        &f.client(),
        &f.journal(),
        &f.config,
        "a",
        false,
        &active,
        &inventory,
    )
    .await;
    assert!(result.is_err());
    assert!(
        !f.events()
            .iter()
            .any(|event| matches!(event, Event::Write(..)))
    );
}

#[tokio::test]
async fn partial_drain_records_retirement_if_successor_quota_disappears() {
    let f = Fixture::start(&[("a", true, 0), ("b", true, 80), ("c", false, 90)], 2).await;
    f.state
        .lock()
        .unwrap()
        .weekly_on_read
        .insert("c", VecDeque::from([Some(100), Some(100), None]));
    let journal = f.journal();
    let result = Pool::default()
        .run_cycle(&f.client(), &journal, &f.config, None)
        .await
        .unwrap();
    assert_eq!(result.active, ["b"]);
    assert!(journal.intent().unwrap().is_none());
    let events = journal
        .events(netnut_rotator_rust::engine::now_ms() / 1000)
        .unwrap();
    assert!(
        events
            .iter()
            .any(|event| event.kind == "Retired" && event.account.as_deref() == Some("a"))
    );
    assert!(!events.iter().any(|event| event.kind == "Activated"));
}

#[tokio::test]
async fn successful_activation_clears_obsolete_preview() {
    let f = Fixture::start(&[("a", true, 80), ("b", false, 80)], 2).await;
    let mut pool = Pool::default();
    let result = pool
        .run_cycle(&f.client(), &f.journal(), &f.config, None)
        .await
        .unwrap();
    assert_eq!(result.active, ["a", "b"]);
    assert_eq!(pool.preview_accounts(), (None, None));
    assert!(!pool.preview().contains("Propose activating"));
}
