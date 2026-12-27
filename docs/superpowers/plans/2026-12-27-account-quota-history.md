# Account Quota History Implementation Plan

> Use `executing-plans` for inline implementation. Keep existing Wry, rotation and polling behavior.

**Goal:** Plot observed 5h and Weekly remaining quota for a single account, on demand.

**Spec:** `docs/superpowers/specs/2026-12-27-account-quota-history-design.md`.

### 1. Persist quota observations

- [ ] Add SQLite schema and scoped read/write methods in `src/journal.rs` (or a sibling journal module). Key rows by router, account and observation minute; retain latest observation and prune after 30 days. Store nullable percent/reset pairs; router changes cannot mix history.
- [ ] In `src/router.rs` distinguish a quota HTTP 429 from measured zero without changing its rotation semantics. In `src/engine.rs` capture fresh measurements at quota reads, including standby refresh and verification, not cached views. Batch writes and surface history errors without failing rotation.
- [ ] Test isolation, reopen, retention, coalescing, partial windows, zero versus 429, and existing mock-router request counts.

### 2. Request and display one account

- [ ] Add a bounded read path through `src/runtime.rs`, `src/desktop.rs` and `src/panel.rs`. Resolve panel-local account label to router ID on the Rust side. Accept only 1/7/30 day scopes. Return tagged responses; never include raw IDs. Preserve sample extrema and represent unknown intervals or resets as line breaks.
- [ ] In `src/panel/controller.js`, `src/panel/views.js` and `src/panel/style.css`, add an on-demand Quota history control under each expanded Accounts row. Display distinct chart series on a shared 0–100% scale. Default to seven days. Discard responses after account/range/router change and free history on close or navigation.
- [ ] Add browser tests for no prefetch, out-of-order responses, account switching, close, empty and partially available data, real zero, and reset breaks. Verify desktop panel visually with fixture data. Run scoped Rust journal/router/runtime/panel tests, `cargo fmt --check`, and `node --test tests/panel.test.mjs`. Never write to real 9Router.
