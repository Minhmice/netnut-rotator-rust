use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode, Uri},
    routing::{get, post, put},
};
use netnut_rotator_rust::{
    rotation::Quota,
    router::{RouterClient, validate_url},
    usage::UsageSample,
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

fn parse_usage(body: &Value) -> UsageSample {
    serde_json::from_slice(&serde_json::to_vec(body).unwrap()).unwrap()
}

#[test]
fn large_unused_stats_and_invalid_pending_cannot_hide_valid_codex_usage() {
    let sample = parse_usage(&json!({
        "byProvider":{"codex":{"requests":41,"promptTokens":11,"completionTokens":7},"irrelevant":{"requests":"bad"}},
        "totalPromptTokens": 123, "totalCompletionTokens": 456,
        "pending":{"byAccount":{"a":{"m":u64::MAX,"n":1}}},
        "byModel":{"unrelated":vec![17;12000]},
        "last10Minutes":[null,{},[],{}, {}, {}, {}, {}, {"requests": 8}, {}]
    }));
    assert_eq!(sample.codex_requests, Some(41));
    assert_eq!(sample.codex_tokens, Some(18));
    assert_eq!(sample.tokens, Some(579));
    assert_eq!(sample.rpm, Some(8));
    assert_eq!(sample.pending, None);
}

#[test]
fn usage_distinguishes_zero_from_unavailable() {
    let sample = parse_usage(&json!({
        "totalPromptTokens": 20, "totalCompletionTokens": 2, "totalCachedTokens": 9,
        "byProvider": {"codex":{"requests":128},"unrelated":{"requests":900}},
        "last10Minutes": [{}, {}, {}, {}, {}, {}, {}, {"requests": 4}, {"requests": 0}, {"requests": 999}],
        "pending": {"byAccount": {"a": {"codex/a": 1, "codex/b": 2}}}
    }));
    assert_eq!(sample.tokens, Some(22));
    assert_eq!(sample.codex_requests, Some(128));
    assert_eq!(sample.codex_tokens, None);
    for (prompt, completion, expected) in [
        (json!(0), json!(0), Some(0)),
        (json!(u64::MAX), json!(1), None),
        (json!(4), json!("2"), None),
    ] {
        assert_eq!(
            parse_usage(&json!({"byProvider": {"codex": {
                "promptTokens": prompt, "completionTokens": completion,
            }}}))
            .codex_tokens,
            expected,
        );
    }
    assert_eq!(sample.rpm, Some(0));
    assert_eq!(
        sample.pending,
        Some(HashMap::from([(String::from("a"), 3)]))
    );
    let bad = parse_usage(&json!({
        "totalPromptTokens": u64::MAX, "totalCompletionTokens": 1,
        "last10Minutes": [{"requests": 1}, {"requests": 99}], "pending": {"byAccount": {"a": {"model": -1}}}
    }));
    assert_eq!(bad.tokens, None);
    assert_eq!(bad.codex_requests, None);
    assert_eq!(bad.rpm, None);
    assert_eq!(bad.pending, None);
    assert_eq!(
        parse_usage(&json!({"pending": {"byAccount": {}}})).pending,
        Some(HashMap::new())
    );
}

#[test]
fn malformed_optional_usage_does_not_hide_valid_counters() {
    for pending in [
        json!(false),
        json!({"byAccount": []}),
        json!({"byAccount": {"a": 0}}),
    ] {
        let sample = parse_usage(
            &json!({"totalPromptTokens": 2, "totalCompletionTokens": 3, "pending": pending}),
        );
        assert_eq!(sample.tokens, Some(5));
        assert_eq!(sample.pending, None);
    }
    assert_eq!(
        parse_usage(&json!({"byProvider": false})).codex_requests,
        None
    );
}

#[tokio::test]
async fn invalid_inventory_never_authorizes_writes() {
    let mode = Arc::new(AtomicUsize::new(0));
    let puts = Arc::new(AtomicUsize::new(0));
    let app = Router::new()
        .route("/api/auth/login", post(|| async { ([ ("set-cookie", "auth_token=fixture") ], "") }))
        .route("/api/providers/client", get(|State((mode, _)): State<(Arc<AtomicUsize>, Arc<AtomicUsize>)>| async move {
            match mode.load(Ordering::Relaxed) {
                0 => Json(json!({"connections": [{"id":"a", "provider":"codex", "isActive":false}], "pagination":{"page":2,"total":1,"totalPages":1}})),
                1 => Json(json!({"connections": [{"id":"a/b", "provider":"codex", "isActive":false}], "pagination":{"page":1,"total":1,"totalPages":1}})),
                _ => Json(json!({"connections": [], "pagination":{"page":1,"total":1,"totalPages":2}})),
            }
        }))
        .route("/api/providers/a", put(|State((_, puts)): State<(Arc<AtomicUsize>, Arc<AtomicUsize>)>| async move {
            puts.fetch_add(1, Ordering::Relaxed);
            StatusCode::OK
        }))
        .with_state((mode.clone(), puts.clone()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = RouterClient::new(&format!("http://{addr}"), "fixture").unwrap();
    for value in 0..3 {
        mode.store(value, Ordering::Relaxed);
        assert!(client.inventory().await.is_err());
        assert!(client.set_active("a", true).await.is_err());
    }
    assert_eq!(puts.load(Ordering::Relaxed), 0);
    server.abort();
}

#[tokio::test]
async fn changed_inventory_blocks_deactivation() {
    let puts = Arc::new(AtomicUsize::new(0));
    let reads = Arc::new(AtomicUsize::new(0));
    let app = Router::new()
        .route("/api/auth/login", post(|| async { ([ ("set-cookie", "auth_token=fixture") ], "") }))
        .route("/api/providers/client", get(|State((_, reads)): State<(Arc<AtomicUsize>, Arc<AtomicUsize>)>| async move {
            let changed = reads.fetch_add(1, Ordering::Relaxed) != 0;
            Json(json!({"connections": [{"id":"a", "provider":"codex", "isActive":true}, {"id":"b", "provider":"codex", "isActive":changed}], "pagination":{"page":1,"total":2,"totalPages":1}}))
        }))
        .route("/api/providers/a", put(|State((puts, _)): State<(Arc<AtomicUsize>, Arc<AtomicUsize>)>| async move {
            puts.fetch_add(1, Ordering::Relaxed);
            StatusCode::OK
        }))
        .with_state((puts.clone(), reads));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = RouterClient::new(&format!("http://{addr}"), "fixture").unwrap();
    client.inventory().await.unwrap();
    assert!(client.set_active("a", false).await.is_err());
    assert_eq!(puts.load(Ordering::Relaxed), 0);
    server.abort();
}

#[test]
fn url_limits_unencrypted_login_to_loopback() {
    for url in [
        "http://127.0.0.1:9000",
        "http://[::1]:9000",
        "https://example.com/router/",
    ] {
        assert!(validate_url(url).is_ok(), "{url}");
    }
    for url in [
        "http://example.com",
        "https://user:pass@example.com",
        "https://example.com/?password=x",
        "https://example.com/#x",
    ] {
        assert!(validate_url(url).is_err(), "{url}");
    }
}

#[tokio::test]
async fn complete_inventory_authorizes_only_codex_and_mutation_is_not_retried() {
    let puts = Arc::new(AtomicUsize::new(0));
    let broken = Arc::new(AtomicUsize::new(0));
    let app = Router::new()
        .route("/api/auth/login", post(|Json(body): Json<Value>| async move {
            assert_eq!(body, json!({"password": "fixture"}));
            ([("set-cookie", "auth_token=fixture; Path=/; HttpOnly")], Json(json!({"success": true})))
        }))
        .route("/api/providers/client", get(|State((_, broken)): State<(Arc<AtomicUsize>, Arc<AtomicUsize>)>, headers: HeaderMap,                  uri: Uri| async move {
                    let query: HashMap<_, _> = uri.query().unwrap().split('&').filter_map(|pair| pair.split_once('=')).collect();
            assert_eq!(headers["cookie"], "auth_token=fixture");
            assert_eq!(query["provider"], "codex");
            let (page, id, active) =                         if query.get("page").is_none_or(|&v| v == "1") { (1, "a", true) } else if broken.load(Ordering::Relaxed) == 0 { (2, "b", false) } else { (2, "a", true) };
            Json(json!({"connections": [{"id": id, "provider": "codex", "isActive": active}], "pagination": {"page": page, "total": 2, "totalPages": 2}}))
        }))
        .route("/api/usage/a", get(|| async { Json(json!({"quotas": {"session": {"total": 100, "remaining": 0, "resetAt": "2026-12-22T00:00:00.250Z"}, "weekly": {"total": 100, "remaining": 99}}})) }))
        .route("/api/usage/b", get(|State((_, mode)): State<(Arc<AtomicUsize>, Arc<AtomicUsize>)>| async move {
            match mode.load(Ordering::Relaxed) {
                4 => return (StatusCode::OK, Json(json!({"quotas":{"session":{"total":200,"used":50,"resetAt":1700000000000_i64},"weekly":{"remaining":0}}}))),
                5 => return (StatusCode::OK, Json(json!({"message":"temporarily unavailable","quotas":{"session":{"total":100,"remaining":0}}}))),
                6 => return (StatusCode::OK, Json(json!({"quotas":{"session":{"total":"invalid"},"weekly":{"total":100,"used":100,"resetAt":1800000000}}}))),
                _ => {}
            }
            let status = match mode.load(Ordering::Relaxed) {
                2 => StatusCode::TOO_MANY_REQUESTS,
                3 => StatusCode::SERVICE_UNAVAILABLE,
                _ => StatusCode::OK,
            };
            (status, Json(json!({"quotas": {"session": {"total": 100, "remaining": -1}}})))
        }))
        .route("/api/providers/b", put(|State((puts, _)): State<(Arc<AtomicUsize>, Arc<AtomicUsize>)>, Json(body): Json<Value>| async move {
            puts.fetch_add(1, Ordering::Relaxed);
            assert_eq!(body, json!({"isActive": true}));
            StatusCode::UNAUTHORIZED
        }))
        .with_state((puts.clone(), broken.clone()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = RouterClient::new(&format!("http://{addr}"), "fixture").unwrap();
    assert!(client.set_active("b", true).await.is_err());
    let accounts = client.inventory().await.unwrap();
    assert_eq!(
        accounts.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(),
        ["a", "b"]
    );
    assert!(matches!(
        client.quota("a").await,
        Quota::Known {
            percent: 0.0,
            reset_at: Some(1797897600),
            weekly: Some(netnut_rotator_rust::rotation::QuotaWindow {
                percent: 99.0,
                reset_at: None
            }),
        }
    ));
    assert!(matches!(client.quota("b").await, Quota::Unknown));
    broken.store(2, Ordering::Relaxed);
    assert_eq!(client.quota("b").await, Quota::Unknown);
    broken.store(3, Ordering::Relaxed);
    assert!(matches!(client.quota("b").await, Quota::Unknown));
    broken.store(4, Ordering::Relaxed);
    assert_eq!(
        client.quota("b").await,
        Quota::Known {
            percent: 75.0,
            reset_at: Some(1700000000),
            weekly: None,
        }
    );
    broken.store(5, Ordering::Relaxed);
    assert_eq!(client.quota("b").await, Quota::Unknown);
    broken.store(6, Ordering::Relaxed);
    assert_eq!(
        client.quota("b").await,
        Quota::WeeklyOnly(netnut_rotator_rust::rotation::QuotaWindow {
            percent: 0.0,
            reset_at: Some(1800000000)
        })
    );
    broken.store(0, Ordering::Relaxed);
    assert!(client.set_active("other-provider", true).await.is_err());
    assert!(client.set_active("b", true).await.is_err());
    assert_eq!(puts.load(Ordering::Relaxed), 1);
    broken.store(1, Ordering::Relaxed);
    assert!(client.inventory().await.is_err());
    assert!(client.set_active("b", true).await.is_err());
    assert_eq!(puts.load(Ordering::Relaxed), 1);
    server.abort();
}
