use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use netnut_rotator_rust::{
    engine::run_cycle,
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
                let mut state = state.lock().unwrap();
                let remaining = state.accounts.iter().find(|a| a.0 == id).unwrap().2;
                state.events.push(Event::Quota(id));
                Json(json!({"quotas": {"session": {"total": 100, "remaining": remaining}}}))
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
            .route("/api/usage/stats", get(|State(state): State<Shared>| async move {
                let mut state = state.lock().unwrap();
                state.events.push(Event::Pending);
                Json(state.pending.pop_front().expect("expected pending read"))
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

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

#[tokio::test]
async fn healthy_pool_reads_only_active_quotas() {
    let fixture = Fixture::start(&[("a", true, 80), ("b", true, 80), ("c", false, 90)], 2).await;
    let journal = fixture.journal();
    let result = run_cycle(&fixture.client(), &journal, &fixture.config, None)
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
async fn replacement_reads_back_both_writes_in_order() {
    let fixture = Fixture::start(&[("a", true, 0), ("b", true, 80), ("c", false, 90)], 2).await;
    let journal = fixture.journal();
    let result = run_cycle(&fixture.client(), &journal, &fixture.config, None)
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
            Event::Write("c".into(), true),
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
    let fixture = Fixture::start(&[("a", true, 0), ("b", true, 80), ("c", false, 90)], 2).await;
    fixture.state.lock().unwrap().fail_after_enable = true;
    let journal = fixture.journal();
    let failure = run_cycle(&fixture.client(), &journal, &fixture.config, None).await;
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
    let result = run_cycle(&fixture.client(), &journal, &fixture.config, None)
        .await
        .unwrap();
    assert_eq!(result.active, ["b", "c"]);
    assert_eq!(
        fixture.events(),
        [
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
    let fixture = Fixture::start(&[("a", true, 0), ("b", true, 80), ("c", false, 90)], 2).await;
    fixture.state.lock().unwrap().fail_after_disable = true;
    let journal = fixture.journal();
    assert!(
        run_cycle(&fixture.client(), &journal, &fixture.config, None)
            .await
            .is_err()
    );
    assert!(journal.intent().unwrap().unwrap().confirmed);
    drop(journal);
    fixture.events();
    let journal = fixture.journal();
    let result = run_cycle(&fixture.client(), &journal, &fixture.config, None)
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
    let result = run_cycle(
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
    let result = run_cycle(&fixture.client(), &journal, &fixture.config, None)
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
async fn disabled_observation_ends_inactive_tenure() {
    let mut fixture = Fixture::start(&[("a", false, 70), ("b", true, 80)], 2).await;
    fixture.config.enabled = false;
    let journal = fixture.journal();
    journal.save_threshold("a", 9).unwrap();
    run_cycle(&fixture.client(), &journal, &fixture.config, None)
        .await
        .unwrap();
    assert_eq!(journal.threshold("a").unwrap(), None);
    assert_eq!(fixture.events(), [Event::Inventory(vec!["b"])]);
}

#[tokio::test]
async fn full_three_slot_pool_does_not_turn_any_account_off_or_enable_a_fourth() {
    let fixture = Fixture::start(
        &[
            ("a", true, 0),
            ("b", true, 80),
            ("c", true, 90),
            ("d", false, 99),
        ],
        3,
    )
    .await;
    let journal = fixture.journal();
    let result = run_cycle(&fixture.client(), &journal, &fixture.config, None)
        .await
        .unwrap();
    assert_eq!(result.active, ["a", "b", "c"]);
    assert!(fixture.events().iter().all(|event| matches!(
        event,
        Event::Inventory(_) | Event::Quota(_)
    ) && *event != Event::Quota("d".into())));
    assert_eq!(journal.intent().unwrap(), None);
}

#[tokio::test]
async fn retirement_requires_fresh_pending_read_and_holds_on_missing_or_positive_counts() {
    let fixture = Fixture::start(&[("a", true, 80), ("b", true, 80), ("c", true, 0)], 2).await;
    let journal = fixture.journal();
    let authorized = ["a".into(), "b".into(), "c".into()];
    let result = run_cycle(&fixture.client(), &journal, &fixture.config, None)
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
        let result = run_cycle(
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
    let result = run_cycle(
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
        &events[events.len() - 3..],
        &[
            Event::Pending,
            Event::Write("c".into(), false),
            Event::Inventory(vec!["a", "b"])
        ]
    );
    assert_eq!(journal.intent().unwrap(), None);
}
