# Wry Panel Memory Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Reduce measurable memory overhead while the existing Wry panel is open.

**Architecture:** Keep `Panel` and its WebView lifecycle. Split ordinary display updates from view-specific history, then retain DOM regions whose rendered content has not changed.

**Tech Stack:** Rust, Wry, SQLite, vanilla HTML/CSS/JS, existing browser harness.

**Spec:** `docs/superpowers/specs/2026-12-25-wry-panel-memory-design.md`

## Global Constraints

- Preserve tray, Pocket, pin, views, keyboard focus, scroll, expanded accounts, chart behavior and animations.
- Preserve `--background`, polling, rotation, database, dependencies and packaging.
- Do not pass router identifiers or credentials to the WebView. Weekly, quota history and README stay out of scope.

## Review Focus

- Hidden history can change; entering Pulse must load fresh data for its current range.
- An older history response must not overwrite a newer view/range selection.
- Account removal while focused must return focus to the selected group.
- No-op updates must not replace unrelated controls or leave loading state stale.
- Close/reopen must deliver a new initial snapshot and reset transport caches.

---

### Task 1: Establish memory baseline

**Files:** `tools/measure-windows.ps1` for the existing Windows sampler; `tests/panel.test.mjs` for deterministic fixture shape.

- [ ] Record current release app memory for tray-only, steady panel, fixed update sequence and after close. Use an isolated app data directory and repeatable synthetic state, never live credentials. Keep app and renderer measurements separate; record peak, steady-state and open latency. If a platform is unavailable, report the gap rather than substituting Chromium heap for native renderer RAM.

### Task 2: Reduce history transport and DOM replacement

**Files:** `src/panel.rs`, `src/desktop.rs`, `src/panel/controller.js`, `src/panel/views.js`, `tests/panel.test.mjs`.

- [ ] Extend browser checks to verify that a change in a displayed metric updates its text without replacing an unrelated focused control, that duplicate updates preserve DOM identity, and that Pulse shows new history after changing view or range. Keep existing focus fallback and exact-control assertions.
- [ ] Keep `receive(next, initialCompact, windows, initialPin)` for initial and ordinary state updates. Let `Panel::update(&mut self, status: &Status)` skip unchanged display payloads; send chart data separately by view/range with a validated, bounded IPC request. On transitions, consume the latest available status, reject data for a superseded selection and don't resend unchanged history. Keep Overview's 1h chart and Pulse's 1h/24h chart semantics.
- [ ] On ordinary receive, retain unchanged chrome, body and footer/navigation DOM regions. Restore nested focus, scroll and account expansion only when the affected region is replaced. Keep local navigation and motion behavior through the existing controller.
- [ ] Verify `node --test tests/panel.test.mjs` and `cargo test --locked --lib --features desktop panel::tests`. Exercise native open, view/range, Pocket, focus, scroll, quota refresh and close/reopen using the same scenario as baseline.

### Task 3: Report evidence

- [ ] Repeat baseline with identical inputs and sample windows. Report app/renderer memory separately, unsupported platforms and any unchanged result. Do not claim RAM improvement from reduced payload size alone.
- [ ] Review the changed transport trust boundary, interaction parity and scope. Commit only in-scope changes using the session's selective commit flow if Git identity is available.
