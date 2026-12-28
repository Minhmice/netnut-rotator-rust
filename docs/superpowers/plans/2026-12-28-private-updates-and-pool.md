# Netnut Rotator 0.4.0 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Ship safer rotation, quota analysis, a responsive panel and verified private updates without changing the user's pool during tests.

**Architecture:** Rust owns decisions, persistence, credentials and update state. Wry receives only anonymous display values and opaque action references. A separate installer process replaces the app only after the engine grants a safe stop.

**Tech Stack:** Rust 2024, Tokio, rusqlite, Wry, native macOS arm64 and Windows x64 desktop integration, GitHub Actions and private Releases.

**Spec:** [Approved design](../specs/2026-12-28-private-updates-and-pool-design.md)

## Global Constraints

- Preserve 2–8 slots, polling cadence, manual-off, manual-enable exception, readback, pending checks and Weekly-first tie breakers. No live router writes, production credentials, publishing, retagging 0.3.0 or replacing installed app during development.
- Target 0.4.0. Desktop CI and real signed-release evidence are distinct. No secrets in source, WebView, logs, fixtures, CLI arguments or SQLite. No silent substitutes for signed release, native measurements or GUI tests.
- Parent owns Cargo.toml, Cargo.lock, src/lib.rs, src/main.rs, src/runtime.rs, src/desktop.rs, src/panel.rs, tests/runtime.rs, README.md and integration. Leaf owners below never edit shared files. Pass proposed imports and shared fields to parent. Work in waves; review each slice before consuming its interfaces. Keep unrelated working tree files untouched.

## Review Focus

1. A 429 during confirmation must not look like a genuine 0% or approve a write (A1–A2).
2. A router/account changes while a confirmation is open: no block or PUT (B2).
3. A repeated account ID after router switch must not inherit old markers (A3).
4. Twenty refreshes during one poll must not suppress a queued Pause (B1).
5. Crash on either side of the update commit must not roll back later writes (B4).

## Wave 0 — capture before changes

- [ ] Performance owner #31: add reproducible fixture and measurements under `tools/` alongside `measure-windows.ps1` and `compare-profiles.ps1`. Run release with isolated data, no external credentials or real network; drive tray, Pulse 24h, quota 30d and after close. Verify correct view before sampling. Five runs per scenario, separate attributed app and renderer RSS median/peak and CPU median plus totals. Reject ambiguous PID attribution. Capture baseline before product edits; repeat on identical input after C.
- [ ] Parent #32: instrument actual outbound JS dispatch in `src/panel.rs` in test builds, not serialized source estimates. Baseline per page with fixed clock, 32 accounts, 1,440 minute samples, 100 events, 768 points/window. Count UTF-8 bytes and sends by entry point. `unchanged_snapshot`: `assert_eq!((sends, bytes), (0, 0));`. Track render time separately in browser. Set explicit measured caps per scenario; require explanation for growth from new fields. Run `cargo test --locked --bin netnut-rotator-rust panel` and check all selected tests pass.

## Wave A — independent owners

### A1. Router contract #16
- [ ] Router owner `src/router.rs`, `src/usage.rs`, `tests/router_contract.rs`: `rate_limit_not_zero` asserts `assert_eq!(quota, Quota::Unknown);` on 429, separate capture reason `rate_limited`; measured 0 stays known. Test invalid pagination, malformed `pending.byAccount`, partial quota and missing optional counters.
- [ ] Keep `RouterClient::quota(&self, id: &str) -> Quota`. Return classified reason separately to A3 capture. Reject unsafe inventory/identity and changed inventory before either PUT, fail closed only on required fields; no replay on lost response. `cargo test --locked --test router_contract` must pass.

### A2. Policy #1 #2 #3 #5
- [ ] Policy owner `src/rotation.rs`, `src/engine.rs`, `src/alerts.rs`, `tests/policy.rs`, `tests/handoff.rs`: factor `preview(input: &DecisionInput<'_>, ranks: &HashMap<String, i8>) -> Decision` through `decide_ranked`; use same reason codes and freshness as normal decisions. No I/O, journal changes or new thresholds in preview. Enforce 5h >20%, Weekly >0%, unknown ≠ 0, manual-off, elapsed TTL and known reset checks. Readback-only cache cannot authorize writes.
- [ ] `weekly_beats_rank` checks 80 beats 70 despite rank; 5h exactly 20 excluded. `reserve_shortage(ready: usize, unknown: usize, minimum: u8) -> Option<bool>`: `assert_eq!(reserve_shortage(1,1,2),None); assert_eq!(reserve_shortage(1,0,2),Some(true));`. Keep 600s cooldown. Check paused, stale and manual-off states.
- [ ] Recheck successor and fresh per-account pending before disabling old slot, preserve safe pre-drain at capacity. Explicit wait reasons, no timeout bypass. Recovery fixture `assert_eq!(writes_after_restart, 0);` for lost successor eligibility, unknown pending or mismatched inventory. Run `cargo test --locked --test policy --test handoff` and parent runtime recovery cases.

### A3. Journal #5 #14 #19
- [ ] Storage owner `src/journal.rs`, `src/journal/`, `tests/journal.rs`: migrate transactionally with nullable fields or companion tables for intent time, reserve threshold 1–8 default 1, scoped markers and per-window reason codes. Name INSERT columns. Preserve prior settings, priorities, disabled IDs, thresholds, intent. Do not backfill ambiguous events. Carry current router through timeline reads/writes; insert confirmed events only.
- [ ] Keep `quota_history(&self, router: &str, account: &str, days: u8, end: u64) -> Result<QuotaHistory>` enriched with markers, truncation, last valid sample and bounded gaps. `router_isolation` asserts `assert!(other.markers.is_empty());` even for identical IDs. `history_bounds` asserts `assert!(history.markers.len() <= 100 && history.weekly.len() <= 768);`. Verify 0%, 429, missing single window, reset, unknown old rows, >100 unrelated events and a 10-day marker. Preserve 30-day history, 7-day Pulse. Run `cargo test --locked --test journal` and `cargo test --locked --lib journal`.

### A4. Forecast #12
- [ ] Forecast owner `src/forecast.rs`: independent bounded tracker per active ID. `weekly_eta(samples: &[(u64, f64)], reset: u64, now: u64) -> Option<u64>` in seconds. `assert_eq!(weekly_eta(&[(0,80.),(60,70.),(120,60.)],3600,120),Some(360));`. Require two declines, allow flat intervals, reject increase/clock reversal, expired or missing reset, stale sample and ETA at/after reset. Confidence low initially, higher only with longer stable observations. Reset on cycle/router change. Run `cargo test --locked --lib forecast`.

### A5. UI #11 #21 #23 #28 #30
- [ ] UI owner `src/panel/`, `tests/panel.test.mjs`: add local roster search by anonymous display number, status/manual-off filters, stable in-group Weekly/reset sorts, and local-day reset calendar including WeeklyOnly. Snapshot fields `weekly_percent`, `weekly_reset_at`, `weekly_eta`, `confidence`, `eligibility`, `reserve_min`, `healthy`, `ready_count`, `preview`, `handoff`. Use nullable numbers; no router ID. Show scoped markers, gap reasons and truncation in existing charts; local Pulse type/account/time filters never trigger aggregate fallback on empty results.
- [ ] Confirmation uses `prepareOff:<number>` and `confirmOff:<nonce>` via B2. Display remaining active/healthy counts, reserve and rotation state. Cancel leaves switch intact. `roster_reorder` asserts `assert.deepEqual(sent, [])` after filtering/sorting and a poll; test keyboard focus, direct navigation, 80/80/0/null ordering, old revision, cancel, empty filtered Pulse and stale confirmation. `node --test tests/panel.test.mjs` must pass; inspect Chromium and native Wry normal/Pocket.

### A6. Update trust and retrieval #51
- [ ] Update owner `src/update/` excluding B4 installer files. `verify_manifest(bytes: &[u8], signature: &[u8], key: &[u8]) -> Result<Manifest, UpdateError>` verifies exact signed bytes with maintained signature library and pinned public key before consuming signed fields. Manifest binds product, version, OS, architecture, asset name, length, SHA-256. No trusted key means no install. Keep fixtures separate from production keys.
- [ ] Native secure input and storage for repo-only fine-grained read PAT via Keychain/Credential Manager. Check private stable release at startup, every 6h and manually on separate worker. Bound download and time, never forward Authorization off GitHub API origin; delete partial files. `tamper_rejected` asserts `assert!(verify_manifest(&changed, &signature, &key).is_err());`. Fixture rejects same/lower version, wrong platform, missing assets, 401/404, bad length/digest and cross-origin credential forwarding. Run `cargo test --locked --bin netnut-rotator-rust update`.

### A7. Build and publish #42 #43 #44
- [ ] Release owner `.github/workflows/`, `build.rs`, `tauri.conf.json`, `tools/release/`: match Cargo 0.4.0, lock, tag vX.Y.Z, macOS bundle, Windows VERSIONINFO and installed NSIS metadata. Reject inconsistent tag before build. Main gets CI only. Run isolated GUI smoke on installed Windows app and mounted Mac app with C's `--smoke-test` and temporary data. Require post-render signal and clean exit within 30s, not merely exit 0.
- [ ] Protected tag path: temporary signing keychain, Developer ID, timestamp/hardened runtime, notarize/staple and validate app then final DMG and Team ID. Both platforms must pass GUI. Sign A6 manifest over final bytes, attach installers and detached signature to private draft before publication. Minimal write permission only on publish. Test version mismatch, missing key, failed GUI and signature refusal without publishing. Actual signed CI requires provisioned credentials.

## Wave B — integrate contracts

- [ ] B1 parent `src/runtime.rs`, `tests/runtime.rs` #35: fold only refresh requests into one trailing refresh; leave control commands and normal timers intact. `refresh_burst` sends 20 requests with Pause during gated poll; `assert!(trailing_checks <= 1); assert!(!status.config.enabled);`. Verify offline reconnect and subsequent refresh after failure. Assemble policy snapshot, elapsed handoff age, reserve threshold, forecast and event reasons from A1–A4. Preview repeated calls must not change request count or journal.
- [ ] B2 parent `src/panel.rs`, `src/desktop.rs` #24 #30: project A5 fields, tray healthy/active/target/ready and stale markers, update even if active count unchanged. Rust owns one-use confirm nonce scoped to router, account and impact. Recheck in runtime against fresh inventory and pending. `expired_confirmation` verifies `assert_eq!((blocks, puts), (0, 0));` after account moves or router changes. Test pending unknown, cancellation and valid confirmation. Run `cargo test --locked --test runtime --bin netnut-rotator-rust`.
- [ ] B3 parent links A6 worker to native menu for set/remove credentials, check, disable, apply/restart and status. Quit differs from panel dismissal. Request engine stop only when no pending intent, write or confirmation. Helper waits for old process and locks. Refuse unsupported installs or unwritable path. Never pass GitHub credentials to helper.
- [ ] B4 installer owner `src/update/install.rs`, `src/update/recovery.rs` #51: durable external state `Prepared`, `Replaced`, `Committed`; reverify package, exclusive path/data locks, consistent SQLite snapshot and previous bundle/installer. macOS Applications only, NSIS per-user registered path only. On explicit Quit defer health check until next launch. Before enabling writes require successful startup, migration, tray and event loop within 30s. Commit atomically before accepting operations. Inject crash per phase: `assert_eq!(restore_db, replaced && !committed);`. Verify failure restores matching app and DB, no retry loop, later writes survive post-commit crash. Run update tests and isolated two-version native upgrade on each OS.

## Wave C — final acceptance

- [ ] Parent links `--smoke-test` to startup with forced isolated directory, no credential loader, updater or autostart. Confirm DB, tray, initial render and clean shutdown. Inject render error to prove failure. Document update bootstrap, credentials/revocation, safe recovery, features and platform limits in README.
- [ ] Review each diff for cross-router leakage, stale authorization, blocked controls, update authenticity and migration loss. Run `cargo fmt --check`, `cargo test --locked --features desktop --tests`, `node --test tests/panel.test.mjs`, scoped native measurements and packaged smoke. Record actual successes and unverified platform/signing gates separately. Do not publish or update user installation as part of verification.
